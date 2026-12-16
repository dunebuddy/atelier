//! Miniaturas das imagens da bancada: a tela pede a imagem pequena em vez do arquivo inteiro (uma foto de tela aberta
//! ocupa uns 5 MB de memória; uma conversa comprida tem dezenas). Feitas na hora e guardadas só em memória.

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// O lado menor da miniatura, em px (a tela pede o dobro do que mostra, para telas de densidade alta).
pub const LADO: std::ops::RangeInclusive<u32> = 32..=800;
/// Uma imagem muito comprida não passa disto vezes o lado menor.
const COMPRIDA: u32 = 4;
const TETO: usize = 32 * 1024 * 1024;

pub type Pronta = (&'static str, Vec<u8>);
type Chave = (PathBuf, Option<SystemTime>, u64, u32);

#[derive(Default)]
struct Guardadas {
    mapa: HashMap<Chave, (u64, Pronta)>,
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

pub fn guardada(p: &Path, lado: u32) -> Option<Pronta> {
    let c = chave(p, lado)?;
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    g.vez += 1;
    let vez = g.vez;
    let (usada, pronta) = g.mapa.get_mut(&c)?;
    *usada = vez;
    Some(pronta.clone())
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
    let pronta = (tipo, saida.into_inner());
    let mut g = GUARDADAS.lock().unwrap_or_else(|e| e.into_inner());
    g.vez += 1;
    let vez = g.vez;
    g.bytes += pronta.1.len();
    if let Some((_, (_, antes))) = g.mapa.insert(c, (vez, pronta.clone())) {
        g.bytes -= antes.len();
    }
    while g.bytes > TETO {
        // sai a que faz mais tempo que ninguém pede
        let Some(velha) = g.mapa.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| k.clone()) else { break };
        if let Some((_, (_, b))) = g.mapa.remove(&velha) {
            g.bytes -= b.len();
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
}
