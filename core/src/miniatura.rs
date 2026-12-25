//! Miniaturas das imagens da bancada: a tela pede a imagem pequena em vez do arquivo inteiro (uma foto de tela aberta
//! ocupa uns 5 MB de memória; uma conversa comprida tem dezenas). Feitas na hora e guardadas só em memória.

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// O lado menor da miniatura, em px (a tela pede o dobro do que mostra, para telas de densidade alta).
pub const LADO: std::ops::RangeInclusive<u32> = 32..=800;
/// Uma imagem muito comprida não passa disto vezes o lado menor.
const COMPRIDA: u32 = 4;
const TETO: usize = 32 * 1024 * 1024;
/// Miniatura sem acesso por este tempo sai da memória.
const OCIOSA: Duration = Duration::from_secs(10 * 60);
/// A partir desta área (pixels), a decodificação aloca buffers grandes: devolve páginas soltas ao sistema.
const AREA_GRANDE: u64 = 1_000_000;

pub type Pronta = (&'static str, Vec<u8>);
type Chave = (PathBuf, Option<SystemTime>, u64, u32);

struct Entrada {
    vez: u64,
    acesso: Instant,
    pronta: Pronta,
}

#[derive(Default)]
struct Guardadas {
    mapa: HashMap<Chave, Entrada>,
    bytes: usize,
    vez: u64,
}
static GUARDADAS: LazyLock<Mutex<Guardadas>> = LazyLock::new(Default::default);
/// Abrir a imagem grande é o caro: duas por vez, para uma lista cheia não tomar a memória nem o processador.
pub static VAGAS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn chave(p: &Path, lado: u32) -> Option<Chave> {
    let m = std::fs::metadata(p).ok()?;
    Some((p.to_path_buf(), m.modified().ok(), m.len(), lado))
}

fn podar_ociosas_em(g: &mut Guardadas, limite: Duration) -> usize {
    let mut removidas = 0usize;
    let mut liberados = 0usize;
    g.mapa.retain(|_, e| {
        if e.acesso.elapsed() >= limite {
            removidas += 1;
            liberados += e.pronta.1.len();
            false
        } else {
            true
        }
    });
    g.bytes = g.bytes.saturating_sub(liberados);
    removidas
}

/// Remove do cache as miniaturas sem acesso há mais de 10 minutos e devolve a memória liberada ao sistema.
pub fn limpar_ociosas() -> usize {
    let removidas = {
        let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
        podar_ociosas_em(&mut g, OCIOSA)
    };
    if removidas > 0 {
        crate::sistema::devolver_memoria();
    }
    removidas
}

pub fn guardada(p: &Path, lado: u32) -> Option<Pronta> {
    let c = chave(p, lado)?;
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    if g.mapa.get(&c).is_some_and(|e| e.acesso.elapsed() >= OCIOSA) {
        if let Some(velha) = g.mapa.remove(&c) {
            g.bytes = g.bytes.saturating_sub(velha.pronta.1.len());
        }
        return None;
    }
    g.vez += 1;
    let vez = g.vez;
    let entrada = g.mapa.get_mut(&c)?;
    entrada.vez = vez;
    entrada.acesso = Instant::now();
    Some(entrada.pronta.clone())
}

/// A miniatura (bloqueia: rodar fora do laço do servidor). `None`: formato que não sabemos abrir (SVG, AVIF) ou imagem
/// grande demais; quem chamou manda o arquivo como é.
pub fn fazer(p: &Path, lado: u32) -> Option<Pronta> {
    if let Some(x) = guardada(p, lado) {
        return Some(x);
    }
    let c = chave(p, lado)?;
    let mut leitor = ImageReader::open(p).ok()?.with_guessed_format().ok()?;
    let mut limites = Limits::default();
    limites.max_alloc = Some(256 * 1024 * 1024);
    leitor.limits(limites);
    let mut dec = leitor.into_decoder().ok()?;
    // foto de celular: a posição vem anotada no arquivo
    let giro = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec).ok()?;
    if let Some(g) = giro {
        img.apply_orientation(g);
    }
    let (l, a) = (img.width().max(1), img.height().max(1));
    let grande = u64::from(l) * u64::from(a) >= AREA_GRANDE;
    let escala = (lado as f64 / l.min(a) as f64).min((lado * COMPRIDA) as f64 / l.max(a) as f64);
    if escala < 1.0 {
        img = img.thumbnail_exact(((l as f64 * escala) as u32).max(1), ((a as f64 * escala) as u32).max(1));
    }
    let mut saida = Cursor::new(vec![]);
    let transparente = img.color().has_alpha() && img.to_rgba8().pixels().any(|p| p[3] < 255);
    let tipo = if transparente {
        img.to_rgba8().write_to(&mut saida, image::ImageFormat::Png).ok()?;
        "image/png"
    } else {
        let q = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut saida, 82);
        img.to_rgb8().write_with_encoder(q).ok()?;
        "image/jpeg"
    };
    drop(img);
    if grande {
        crate::sistema::devolver_memoria();
    }
    let pronta = (tipo, saida.into_inner());
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    podar_ociosas_em(&mut g, OCIOSA);
    g.vez += 1;
    let vez = g.vez;
    g.bytes += pronta.1.len();
    if let Some(antes) = g.mapa.insert(c, Entrada { vez, acesso: Instant::now(), pronta: pronta.clone() }) {
        g.bytes = g.bytes.saturating_sub(antes.pronta.1.len());
    }
    while g.bytes > TETO {
        // sai a que faz mais tempo que ninguém pede
        let Some(velha) = g.mapa.iter().min_by_key(|(_, v)| v.vez).map(|(k, _)| k.clone()) else { break };
        if let Some(removida) = g.mapa.remove(&velha) {
            g.bytes = g.bytes.saturating_sub(removida.pronta.1.len());
        }
    }
    Some(pronta)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn reduz_guarda_e_refaz_quando_muda() {
        let dir = std::env::temp_dir().join(format!("atelier-mini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        image::RgbImage::from_pixel(1400, 700, image::Rgb([200, 30, 30])).save(&p).unwrap();
        let (tipo, b) = fazer(&p, 120).unwrap();
        let m = image::load_from_memory(&b).unwrap();
        assert_eq!((tipo, m.width(), m.height()), ("image/jpeg", 240, 120));
        assert!(guardada(&p, 120).is_some() && guardada(&p, 121).is_none());
        // a mesma imagem trocada no lugar não pode mostrar a antiga
        image::RgbaImage::from_pixel(50, 90, image::Rgba([0, 0, 0, 0])).save(&p).unwrap();
        assert!(guardada(&p, 120).is_none());
        let (tipo, b) = fazer(&p, 120).unwrap();
        let m = image::load_from_memory(&b).unwrap();
        assert_eq!((tipo, m.width(), m.height()), ("image/png", 50, 90)); // pequena não cresce; transparência fica
        // tira comprida: o lado maior tem teto
        image::RgbImage::new(4000, 100).save(&p).unwrap();
        assert_eq!(image::load_from_memory(&fazer(&p, 100).unwrap().1).unwrap().width(), 400);
        std::fs::write(&p, "<svg/>").unwrap();
        assert!(fazer(&p, 120).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poda_entradas_ociosas_e_atualiza_bytes() {
        let mut g = Guardadas::default();
        let agora = Instant::now();
        let antiga = agora.checked_sub(Duration::from_secs(700)).unwrap();
        let k_velha = (PathBuf::from("velha.png"), None, 10, 120);
        let k_nova = (PathBuf::from("nova.png"), None, 20, 120);
        g.mapa.insert(k_velha.clone(), Entrada { vez: 1, acesso: antiga, pronta: ("image/jpeg", vec![1u8; 400]) });
        g.mapa.insert(k_nova.clone(), Entrada { vez: 2, acesso: agora, pronta: ("image/jpeg", vec![2u8; 250]) });
        g.bytes = 650;

        let removidas = podar_ociosas_em(&mut g, OCIOSA);
        assert_eq!(removidas, 1);
        assert!(!g.mapa.contains_key(&k_velha));
        assert!(g.mapa.contains_key(&k_nova));
        assert_eq!(g.bytes, 250);
    }
}
