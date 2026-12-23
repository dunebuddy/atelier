//! Captura de tela do Portal Remoto (#150, Fatia 1A): o motor de tiles WebP sem perdas e os provedores de captura.
//!
//! - [`CodificadorTiles`]: recebe RGBA `largura × altura`, reduz para `largura_max` se pedido, divide em tiles
//!   [`TAMANHO_TILE`]² (os de borda menores), compara o BLAKE3 de cada tile com o do quadro anterior e codifica em
//!   WebP **sem perdas (VP8L)** só os que mudaram. Nada mudou = lista vazia (o servidor não envia nada).
//! - [`ProvedorTela`]: lista monitores e captura RGBA. Backends: [`TelaSimulada`] (determinístico, testes),
//!   Linux (`tela_linux`: Wayland wlroots/Niri via `zwlr_screencopy_v1`, X11 via `get_image`) e Windows
//!   (`tela_windows`: GDI `BitBlt`).
//! - [`FabricaBackendTela`]: cria provedor e injetor de entrada (o injetor só quando a sessão vira `Controlar`).

use std::sync::{Arc, Mutex};

use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbaImage};

use super::tela::{InfoMonitor, TAMANHO_TILE, TileWebp};
use super::tela_entrada::{EntradaSimulada, InjetorEntradaTela};

/// Código de erro quando nenhum protocolo de captura/entrada está disponível nesta sessão gráfica.
pub const ERRO_BACKEND_INDISPONIVEL: &str = "backend_tela_indisponivel";

/// Erro tipado de um backend de tela (código estável + mensagem).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErroBackendTela {
    pub codigo: &'static str,
    pub mensagem: String,
}

impl ErroBackendTela {
    pub fn novo(codigo: &'static str, mensagem: impl Into<String>) -> Self {
        Self { codigo, mensagem: mensagem.into() }
    }

    pub fn indisponivel(mensagem: impl Into<String>) -> Self {
        Self::novo(ERRO_BACKEND_INDISPONIVEL, mensagem)
    }
}

impl std::fmt::Display for ErroBackendTela {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.codigo, self.mensagem)
    }
}

/// Quadro RGBA8 (`pixels.len() == largura * altura * 4`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuadroRgba {
    pub largura: u32,
    pub altura: u32,
    pub pixels: Vec<u8>,
}

impl QuadroRgba {
    pub fn novo(largura: u32, altura: u32, cor: [u8; 4]) -> Self {
        let n = (largura as usize) * (altura as usize);
        let mut pixels = Vec::with_capacity(n * 4);
        for _ in 0..n {
            pixels.extend_from_slice(&cor);
        }
        Self { largura, altura, pixels }
    }

    pub fn validar(&self) -> Result<(), ErroBackendTela> {
        let esperado = (self.largura as usize)
            .checked_mul(self.altura as usize)
            .and_then(|n| n.checked_mul(4));
        if self.largura == 0 || self.altura == 0 || esperado != Some(self.pixels.len()) {
            return Err(ErroBackendTela::novo("quadro_invalido", "buffer RGBA com tamanho incoerente"));
        }
        if super::tela::validar_dimensoes_tela(self.largura, self.altura).is_err() {
            return Err(ErroBackendTela::novo("quadro_invalido", "tela maior que o teto suportado"));
        }
        Ok(())
    }

    /// Pinta um retângulo (recortado aos limites).
    pub fn pintar(&mut self, x: u32, y: u32, w: u32, h: u32, cor: [u8; 4]) {
        let x1 = x.saturating_add(w).min(self.largura);
        let y1 = y.saturating_add(h).min(self.altura);
        for yy in y.min(self.altura)..y1 {
            for xx in x.min(self.largura)..x1 {
                let i = ((yy as usize) * (self.largura as usize) + xx as usize) * 4;
                self.pixels[i..i + 4].copy_from_slice(&cor);
            }
        }
    }
}

/// Fonte de quadros de um hospedeiro.
pub trait ProvedorTela: Send {
    fn listar_monitores(&mut self) -> Result<Vec<InfoMonitor>, ErroBackendTela>;
    fn capturar(&mut self, monitor_id: &str) -> Result<QuadroRgba, ErroBackendTela>;
}

/// Cria provedor e injetor para uma sessão (cada sessão tem os seus).
pub trait FabricaBackendTela: Send + Sync {
    fn provedor(&self) -> Result<Box<dyn ProvedorTela>, ErroBackendTela>;
    fn injetor(&self) -> Result<Box<dyn InjetorEntradaTela>, ErroBackendTela>;
    /// `true` se a tela do hospedeiro está trancada (bloqueio do SO): as sessões caem. Chamada **bloqueante**
    /// (subprocesso/API do SO, com prazo curto), sempre de `spawn_blocking`; sem como saber, `false`.
    fn tela_bloqueada(&self) -> bool {
        false
    }
}

/// Fábrica do sistema: detecta o ambiente gráfico a cada sessão.
#[derive(Default)]
pub struct FabricaBackendNativo;

impl FabricaBackendTela for FabricaBackendNativo {
    fn provedor(&self) -> Result<Box<dyn ProvedorTela>, ErroBackendTela> {
        #[cfg(target_os = "linux")]
        {
            super::tela_linux::provedor_nativo()
        }
        #[cfg(target_os = "windows")]
        {
            super::tela_windows::provedor_nativo()
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            Err(ErroBackendTela::indisponivel("Portal de Tela ainda não suportado neste sistema"))
        }
    }

    fn injetor(&self) -> Result<Box<dyn InjetorEntradaTela>, ErroBackendTela> {
        #[cfg(target_os = "linux")]
        {
            super::tela_linux::injetor_nativo()
        }
        #[cfg(target_os = "windows")]
        {
            super::tela_windows::injetor_nativo()
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            Err(ErroBackendTela::indisponivel("Portal de Tela ainda não suportado neste sistema"))
        }
    }

    fn tela_bloqueada(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            super::tela_linux::sessao_bloqueada()
        }
        #[cfg(target_os = "windows")]
        {
            super::tela_windows::sessao_bloqueada()
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            false
        }
    }
}

// ---------- backend simulado ----------

struct EstadoSimulado {
    monitores: Vec<(InfoMonitor, QuadroRgba)>,
    capturas: u64,
    indisponivel: bool,
    bloqueada: bool,
}

/// Tela em memória, determinística, controlada pelo teste (compartilhada entre fábrica e teste).
#[derive(Clone)]
pub struct TelaSimulada {
    inner: Arc<Mutex<EstadoSimulado>>,
}

impl TelaSimulada {
    /// Monitores `(id, largura, altura)`, o primeiro é o primário; todos começam com `cor`.
    pub fn nova(monitores: &[(&str, u16, u16)], cor: [u8; 4]) -> Self {
        let mut x = 0i32;
        let lista = monitores
            .iter()
            .enumerate()
            .map(|(i, (id, w, h))| {
                let info = InfoMonitor {
                    id: (*id).to_string(),
                    nome: format!("Simulado {}", i + 1),
                    x,
                    y: 0,
                    largura: *w,
                    altura: *h,
                    primario: i == 0,
                };
                x += i32::from(*w);
                (info, QuadroRgba::novo(u32::from(*w), u32::from(*h), cor))
            })
            .collect();
        Self { inner: Arc::new(Mutex::new(EstadoSimulado { monitores: lista, capturas: 0, indisponivel: false, bloqueada: false })) }
    }

    fn com<R>(&self, f: impl FnOnce(&mut EstadoSimulado) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    /// Pinta um retângulo no monitor.
    pub fn pintar(&self, monitor_id: &str, x: u32, y: u32, w: u32, h: u32, cor: [u8; 4]) {
        self.com(|e| {
            if let Some((_, q)) = e.monitores.iter_mut().find(|(m, _)| m.id == monitor_id) {
                q.pintar(x, y, w, h, cor);
            }
        });
    }

    /// Quantas capturas os provedores já fizeram.
    pub fn capturas(&self) -> u64 {
        self.com(|e| e.capturas)
    }

    /// Simula um ambiente sem protocolo de captura.
    pub fn definir_indisponivel(&self, sim: bool) {
        self.com(|e| e.indisponivel = sim);
    }

    /// Simula a tela do hospedeiro trancada (bloqueio do SO).
    pub fn definir_bloqueada(&self, sim: bool) {
        self.com(|e| e.bloqueada = sim);
    }

    /// O quadro atual do monitor (para o teste conferir o que o cliente remontou).
    pub fn quadro(&self, monitor_id: &str) -> Option<QuadroRgba> {
        self.com(|e| e.monitores.iter().find(|(m, _)| m.id == monitor_id).map(|(_, q)| q.clone()))
    }
}

struct ProvedorSimulado(TelaSimulada);

impl ProvedorTela for ProvedorSimulado {
    fn listar_monitores(&mut self) -> Result<Vec<InfoMonitor>, ErroBackendTela> {
        self.0.com(|e| {
            if e.indisponivel {
                return Err(ErroBackendTela::indisponivel("simulado sem protocolo de captura"));
            }
            Ok(e.monitores.iter().map(|(m, _)| m.clone()).collect())
        })
    }

    fn capturar(&mut self, monitor_id: &str) -> Result<QuadroRgba, ErroBackendTela> {
        self.0.com(|e| {
            if e.indisponivel {
                return Err(ErroBackendTela::indisponivel("simulado sem protocolo de captura"));
            }
            e.capturas += 1;
            e.monitores
                .iter()
                .find(|(m, _)| m.id == monitor_id)
                .map(|(_, q)| q.clone())
                .ok_or_else(|| ErroBackendTela::novo("monitor_inexistente", format!("monitor '{monitor_id}' não existe")))
        })
    }
}

/// Fábrica simulada: tela e entrada em memória compartilhadas com o teste.
#[derive(Clone)]
pub struct FabricaSimulada {
    pub tela: TelaSimulada,
    pub entrada: EntradaSimulada,
}

impl FabricaSimulada {
    pub fn nova(tela: TelaSimulada) -> Self {
        Self { tela, entrada: EntradaSimulada::default() }
    }
}

impl FabricaBackendTela for FabricaSimulada {
    fn provedor(&self) -> Result<Box<dyn ProvedorTela>, ErroBackendTela> {
        if self.tela.com(|e| e.indisponivel) {
            return Err(ErroBackendTela::indisponivel("simulado sem protocolo de captura"));
        }
        Ok(Box::new(ProvedorSimulado(self.tela.clone())))
    }

    fn injetor(&self) -> Result<Box<dyn InjetorEntradaTela>, ErroBackendTela> {
        Ok(Box::new(self.entrada.clone()))
    }

    fn tela_bloqueada(&self) -> bool {
        self.tela.com(|e| e.bloqueada)
    }
}

// ---------- codificador de tiles ----------

/// Resultado de uma passada do codificador.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuadroCodificado {
    pub largura: u16,
    pub altura: u16,
    pub completo: bool,
    pub tiles: Vec<TileWebp>,
}

/// Grade de tiles com memória do quadro anterior (um por sessão).
pub struct CodificadorTiles {
    largura_max: u16,
    dims: Option<(u32, u32)>,
    hashes: Vec<[u8; 32]>,
}

/// Codifica um bloco RGB8 contíguo em WebP sem perdas (VP8L).
pub fn codificar_webp_sem_perdas(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>, ErroBackendTela> {
    let mut saida = Vec::with_capacity(rgb.len() / 4 + 64);
    WebPEncoder::new_lossless(&mut saida)
        .write_image(rgb, w, h, ExtendedColorType::Rgb8)
        .map_err(|e| ErroBackendTela::novo("falha_codificacao", format!("WebP sem perdas: {e}")))?;
    Ok(saida)
}

/// `true` se os bytes são um WebP simples sem perdas (`RIFF....WEBPVP8L`).
pub fn eh_webp_vp8l(dados: &[u8]) -> bool {
    dados.len() > 20 && &dados[0..4] == b"RIFF" && &dados[8..12] == b"WEBP" && &dados[12..16] == b"VP8L"
}

impl CodificadorTiles {
    /// `largura_max = 0`: sem redução.
    pub fn novo(largura_max: u16) -> Self {
        Self { largura_max, dims: None, hashes: Vec::new() }
    }

    /// O próximo quadro sai completo (troca de monitor, cliente pediu, reconexão).
    pub fn invalidar(&mut self) {
        self.dims = None;
        self.hashes.clear();
    }

    fn reduzir(&self, q: &QuadroRgba) -> Result<Option<QuadroRgba>, ErroBackendTela> {
        if self.largura_max == 0 || q.largura <= u32::from(self.largura_max) {
            return Ok(None);
        }
        let nova_l = u32::from(self.largura_max);
        let nova_a = ((u64::from(q.altura) * u64::from(nova_l)) / u64::from(q.largura)).max(1) as u32;
        let img = RgbaImage::from_raw(q.largura, q.altura, q.pixels.clone())
            .ok_or_else(|| ErroBackendTela::novo("quadro_invalido", "buffer RGBA incoerente"))?;
        let r = image::imageops::resize(&img, nova_l, nova_a, image::imageops::FilterType::Triangle);
        Ok(Some(QuadroRgba { largura: nova_l, altura: nova_a, pixels: r.into_raw() }))
    }

    /// Codifica só os tiles que mudaram (todos se `forcar_completo` ou se as dimensões mudaram).
    pub fn codificar(&mut self, quadro: &QuadroRgba, forcar_completo: bool) -> Result<QuadroCodificado, ErroBackendTela> {
        quadro.validar()?;
        let reduzido = self.reduzir(quadro)?;
        let q = reduzido.as_ref().unwrap_or(quadro);
        let (l, a) = (q.largura, q.altura);
        let tile = u32::from(TAMANHO_TILE);
        let cols = l.div_ceil(tile);
        let linhas = a.div_ceil(tile);
        let total = (cols * linhas) as usize;
        let completo = forcar_completo || self.dims != Some((l, a)) || self.hashes.len() != total;
        if completo {
            self.hashes = vec![[0u8; 32]; total];
            self.dims = Some((l, a));
        }
        let mut tiles = Vec::new();
        let stride = (l as usize) * 4;
        for ty in 0..linhas {
            for tx in 0..cols {
                let x0 = tx * tile;
                let y0 = ty * tile;
                let w = tile.min(l - x0);
                let h = tile.min(a - y0);
                let mut hasher = blake3::Hasher::new();
                for yy in y0..y0 + h {
                    let ini = (yy as usize) * stride + (x0 as usize) * 4;
                    hasher.update(&q.pixels[ini..ini + (w as usize) * 4]);
                }
                let hash: [u8; 32] = *hasher.finalize().as_bytes();
                let idx = (ty * cols + tx) as usize;
                if !completo && self.hashes[idx] == hash {
                    continue;
                }
                self.hashes[idx] = hash;
                let mut rgb = Vec::with_capacity((w * h * 3) as usize);
                for yy in y0..y0 + h {
                    let ini = (yy as usize) * stride + (x0 as usize) * 4;
                    for px in q.pixels[ini..ini + (w as usize) * 4].chunks_exact(4) {
                        rgb.extend_from_slice(&px[..3]);
                    }
                }
                let dados = codificar_webp_sem_perdas(&rgb, w, h)?;
                tiles.push(TileWebp { x: x0 as u16, y: y0 as u16, w: w as u16, h: h as u16, dados });
            }
        }
        Ok(QuadroCodificado { largura: l as u16, altura: a as u16, completo, tiles })
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn decodificar(t: &TileWebp) -> image::RgbaImage {
        assert!(eh_webp_vp8l(&t.dados), "tile não é VP8L");
        image::load_from_memory_with_format(&t.dados, image::ImageFormat::WebP).unwrap().to_rgba8()
    }

    #[test]
    fn grade_de_tiles_completa_parada_e_parcial() {
        let mut q = QuadroRgba::novo(300, 200, [10, 20, 30, 255]);
        let mut c = CodificadorTiles::novo(0);
        let cheio = c.codificar(&q, false).unwrap();
        assert!(cheio.completo);
        // 300x200 com tiles de 128: 3 colunas (128,128,44) x 2 linhas (128,72)
        assert_eq!(cheio.tiles.len(), 6);
        let borda = cheio.tiles.iter().find(|t| t.x == 256 && t.y == 128).unwrap();
        assert_eq!((borda.w, borda.h), (44, 72));
        let img = decodificar(borda);
        assert_eq!(img.dimensions(), (44, 72));
        assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30, 255]);

        // tela parada: nada
        let parado = c.codificar(&q, false).unwrap();
        assert!(!parado.completo);
        assert!(parado.tiles.is_empty());

        // mudança parcial dentro de um só tile
        q.pintar(130, 5, 10, 10, [255, 0, 0, 255]);
        let parcial = c.codificar(&q, false).unwrap();
        assert_eq!(parcial.tiles.len(), 1);
        assert_eq!((parcial.tiles[0].x, parcial.tiles[0].y), (128, 0));
        let img = decodificar(&parcial.tiles[0]);
        assert_eq!(img.get_pixel(2, 5).0, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(0, 0).0, [10, 20, 30, 255]);

        // forçar completo
        assert_eq!(c.codificar(&q, true).unwrap().tiles.len(), 6);
        c.invalidar();
        assert!(c.codificar(&q, false).unwrap().completo);
    }

    #[test]
    fn reducao_para_largura_max() {
        let q = QuadroRgba::novo(1000, 500, [1, 2, 3, 255]);
        let mut c = CodificadorTiles::novo(400);
        let r = c.codificar(&q, false).unwrap();
        assert_eq!((r.largura, r.altura), (400, 200));
        assert_eq!(r.tiles.len(), 4 * 2);
        // sem redução quando já cabe
        let mut c2 = CodificadorTiles::novo(2000);
        assert_eq!(c2.codificar(&q, false).unwrap().largura, 1000);
    }

    #[test]
    fn quadro_incoerente_e_recusado() {
        let mut c = CodificadorTiles::novo(0);
        let ruim = QuadroRgba { largura: 10, altura: 10, pixels: vec![0; 10] };
        assert_eq!(c.codificar(&ruim, false).unwrap_err().codigo, "quadro_invalido");
    }

    #[test]
    fn simulado_lista_captura_e_fica_indisponivel() {
        let t = TelaSimulada::nova(&[("m1", 64, 32), ("m2", 32, 32)], [0, 0, 0, 255]);
        let f = FabricaSimulada::nova(t.clone());
        let mut p = f.provedor().unwrap();
        let ms = p.listar_monitores().unwrap();
        assert_eq!(ms.len(), 2);
        assert!(ms[0].primario && !ms[1].primario);
        assert_eq!(ms[1].x, 64);
        assert_eq!(p.capturar("m1").unwrap().largura, 64);
        assert_eq!(p.capturar("x").unwrap_err().codigo, "monitor_inexistente");
        assert_eq!(t.capturas(), 2);
        t.definir_indisponivel(true);
        assert_eq!(f.provedor().err().unwrap().codigo, ERRO_BACKEND_INDISPONIVEL);
    }
}
