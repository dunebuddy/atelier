//! Protocolo do Portal Remoto de Tela/Janela (#150, Fatia 1A) sobre o canal mTLS dedicado
//! [`CANAL_TELA`](super::CANAL_TELA) (`0x03`).
//!
//! Compartilhado pelo desktop (`core`, hospedeiro e cliente) e, depois, pelo `companion-ffi`.
//!
//! ## Framing
//!
//! Depois da prova mútua pós-TLS, cada mensagem é um frame `u32 BE || payload` (o mesmo de
//! [`escrever_frame`]/[`ler_frame`]) com teto rígido [`MAX_QUADRO_TELA_BYTES`]. O payload é um
//! [`QuadroTela`] em binário compacto: 1 byte de tag + campos big-endian. Textos levam prefixo
//! `u16` de tamanho e teto por campo; blobs (tiles WebP, DER) levam prefixo `u32`/`u16`.
//! A decodificação nunca entra em pânico: qualquer byte faltando, sobrando, fora de faixa ou
//! texto que não é UTF-8 vira [`ErroRede::FormatoInvalido`].
//!
//! ## Backpressure
//!
//! O hospedeiro nunca acumula fila: envia o próximo [`QuadroTela::Quadro`] só quando o número de
//! quadros sem [`QuadroTela::Ack`] é menor que [`JANELA_QUADROS_EM_VOO`].

use tokio::io::{AsyncRead, AsyncWrite};

use super::contratos_v1::DOMINIO_ASSINATURA_TELA_CONTROLAR;
use super::tipos::{ErroRede, ResRede};
use super::transporte::{escrever_frame, ler_frame};

/// Lado dos tiles quadrados da grade (os de borda podem ser menores).
pub const TAMANHO_TILE: u16 = 128;

/// Teto rígido de um quadro do canal de tela (anti-OOM): 4 MiB.
pub const MAX_QUADRO_TELA_BYTES: usize = 4 * 1024 * 1024;

/// Sem entrada por este tempo, uma sessão em `Controlar` volta sozinha para `SomenteVer`.
pub const TIMEOUT_DECAIMENTO_CONTROLE_SEGS: u64 = 120;

/// Sem nenhuma atividade do cliente (ACK, entrada, comando) por este tempo, a sessão é encerrada.
pub const TIMEOUT_OCIOSIDADE_TELA_SEGS: u64 = 600;

/// Validade máxima de um pedido de elevação assinado pelo Companion (`expira_em - agora`).
pub const TTL_MAX_ELEVACAO_SEGS: i64 = 120;

/// Quantos quadros o hospedeiro pode ter em voo sem ACK antes de parar de capturar.
pub const JANELA_QUADROS_EM_VOO: u64 = 2;

/// Teto de quadros por segundo aceito em [`QuadroTela::Abrir`].
pub const FPS_MAX_TELA: u8 = 30;

/// Teto de cada texto curto (ids, motivos, códigos de tecla).
pub const MAX_TEXTO_CURTO: usize = 512;

/// Teto do texto de [`EventoEntradaTela::ColarTexto`].
pub const MAX_COLAR_TEXTO_BYTES: usize = 32 * 1024;

/// Teto de monitores anunciados em [`QuadroTela::Aberta`].
pub const MAX_MONITORES: usize = 16;

/// Teto da assinatura DER ECDSA P-256 (na prática 70–72 bytes).
pub const MAX_ASSINATURA_DER: usize = 80;

/// Teto da chave pública P-256 opcional (SPKI DER de 91 bytes ou ponto cru de 65).
pub const MAX_CHAVE_PUB_P256: usize = 128;

/// Largura máxima aceita de uma tela capturada/transmitida (anti-OOM no hospedeiro e no visor).
pub const MAX_LARGURA_TELA: u16 = 8192;

/// Altura máxima aceita de uma tela capturada/transmitida.
pub const MAX_ALTURA_TELA: u16 = 8192;

/// Teto de pixels de um quadro (`largura * altura`): 8K "full" (8192 × 4320).
pub const MAX_PIXELS_TELA: u64 = 8192 * 4320;

/// Teto de tiles num quadro: a grade inteira da maior tela aceita.
pub const MAX_TILES_POR_QUADRO: usize =
    ((MAX_LARGURA_TELA as usize).div_ceil(TAMANHO_TILE as usize)) * ((MAX_ALTURA_TELA as usize).div_ceil(TAMANHO_TILE as usize));

/// Teto de um frame no sentido cliente → hospedeiro: o maior é `ColarTexto` (32 KiB + cabeçalho). Quadros de tela
/// nunca vão nesse sentido, então o hospedeiro nunca aceita frame de 4 MiB do cliente.
pub const MAX_QUADRO_CLIENTE_BYTES: usize = MAX_COLAR_TEXTO_BYTES + 1024;

/// Sentido de uma mensagem do canal de tela (cada lado só aceita as tags do sentido oposto).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirecaoTela {
    /// Cliente (visor) → hospedeiro: `Abrir`, `Ack`, `TrocarMonitor`, `ElevarControle`, `RebaixarVer`, `Entrada`,
    /// `Encerrar`.
    ClienteParaHospedeiro,
    /// Hospedeiro → cliente: `Aberta`, `Quadro`, `Estado`, `Encerrar`, `Erro`.
    HospedeiroParaCliente,
}

impl DirecaoTela {
    /// Teto do frame neste sentido.
    pub fn teto_bytes(&self) -> usize {
        match self {
            DirecaoTela::ClienteParaHospedeiro => MAX_QUADRO_CLIENTE_BYTES,
            DirecaoTela::HospedeiroParaCliente => MAX_QUADRO_TELA_BYTES,
        }
    }

    fn aceita_tag(&self, tag: u8) -> bool {
        match self {
            DirecaoTela::ClienteParaHospedeiro => matches!(
                tag,
                TAG_ABRIR | TAG_ACK | TAG_TROCAR_MONITOR | TAG_ELEVAR_CONTROLE | TAG_REBAIXAR_VER | TAG_ENTRADA | TAG_ENCERRAR
            ),
            DirecaoTela::HospedeiroParaCliente => {
                matches!(tag, TAG_ABERTA | TAG_QUADRO | TAG_ESTADO | TAG_ENCERRAR | TAG_ERRO)
            }
        }
    }
}

/// Confere as dimensões de uma tela/quadro contra os tetos ([`MAX_LARGURA_TELA`], [`MAX_ALTURA_TELA`],
/// [`MAX_PIXELS_TELA`]). Zero é inválido.
pub fn validar_dimensoes_tela(largura: u32, altura: u32) -> ResRede<()> {
    if largura == 0
        || altura == 0
        || largura > u32::from(MAX_LARGURA_TELA)
        || altura > u32::from(MAX_ALTURA_TELA)
        || u64::from(largura) * u64::from(altura) > MAX_PIXELS_TELA
    {
        return Err(invalido(format!(
            "dimensões de tela {largura}x{altura} fora dos tetos ({MAX_LARGURA_TELA}x{MAX_ALTURA_TELA}, {MAX_PIXELS_TELA} pixels)"
        )));
    }
    Ok(())
}

/// Quantos tiles tem a grade de um quadro `largura × altura`.
pub fn tiles_na_grade(largura: u16, altura: u16) -> usize {
    (largura as usize).div_ceil(TAMANHO_TILE as usize) * (altura as usize).div_ceil(TAMANHO_TILE as usize)
}

/// Dimensões intrínsecas `(largura, altura)` de um WebP (`RIFF....WEBP` + `VP8L` ou `VP8X`), conferindo o tamanho
/// do contêiner RIFF. `None` = não é um WebP aceito (inclusive `VP8 ` com perdas, que o hospedeiro nunca gera).
pub fn dimensoes_webp(dados: &[u8]) -> Option<(u32, u32)> {
    if dados.len() < 25 || &dados[0..4] != b"RIFF" || &dados[8..12] != b"WEBP" {
        return None;
    }
    let riff = u32::from_le_bytes([dados[4], dados[5], dados[6], dados[7]]) as usize;
    if riff.checked_add(8) != Some(dados.len()) {
        return None;
    }
    let chunk = u32::from_le_bytes([dados[16], dados[17], dados[18], dados[19]]) as usize;
    if chunk.checked_add(20).is_none_or(|fim| fim > dados.len()) {
        return None;
    }
    match &dados[12..16] {
        b"VP8L" => {
            if dados[20] != 0x2f {
                return None;
            }
            let bits = u32::from_le_bytes([dados[21], dados[22], dados[23], dados[24]]);
            let w = (bits & 0x3fff) + 1;
            let h = ((bits >> 14) & 0x3fff) + 1;
            // versão (3 bits do topo) tem de ser 0
            if bits >> 29 != 0 {
                return None;
            }
            Some((w, h))
        }
        b"VP8X" if dados.len() >= 30 => {
            let w = u32::from_le_bytes([dados[24], dados[25], dados[26], 0]) + 1;
            let h = u32::from_le_bytes([dados[27], dados[28], dados[29], 0]) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

const TAG_ABRIR: u8 = 0x01;
const TAG_ABERTA: u8 = 0x02;
const TAG_QUADRO: u8 = 0x03;
const TAG_ACK: u8 = 0x04;
const TAG_TROCAR_MONITOR: u8 = 0x05;
const TAG_ELEVAR_CONTROLE: u8 = 0x06;
const TAG_REBAIXAR_VER: u8 = 0x07;
const TAG_ESTADO: u8 = 0x08;
const TAG_ENTRADA: u8 = 0x09;
const TAG_ENCERRAR: u8 = 0x0A;
const TAG_ERRO: u8 = 0x0B;

const SUB_MOUSE_MOVE: u8 = 0x01;
const SUB_MOUSE_BOTAO: u8 = 0x02;
const SUB_RODA: u8 = 0x03;
const SUB_TECLA: u8 = 0x04;
const SUB_COLAR_TEXTO: u8 = 0x05;

/// Bits de modificadores em [`EventoEntradaTela::Tecla`].
pub const MOD_SHIFT: u8 = 0x01;
pub const MOD_CTRL: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_META: u8 = 0x08;

/// Botões em [`EventoEntradaTela::MouseBotao`].
pub const BOTAO_ESQUERDO: u8 = 0;
pub const BOTAO_MEIO: u8 = 1;
pub const BOTAO_DIREITO: u8 = 2;

/// Modo de uma sessão de tela.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModoTela {
    SomenteVer,
    Controlar,
}

impl ModoTela {
    pub fn como_str(&self) -> &'static str {
        match self {
            ModoTela::SomenteVer => "somente_ver",
            ModoTela::Controlar => "controlar",
        }
    }

    fn byte(&self) -> u8 {
        match self {
            ModoTela::SomenteVer => 0,
            ModoTela::Controlar => 1,
        }
    }

    fn de_byte(b: u8) -> ResRede<Self> {
        match b {
            0 => Ok(ModoTela::SomenteVer),
            1 => Ok(ModoTela::Controlar),
            outro => Err(invalido(format!("modo de tela desconhecido: {outro}"))),
        }
    }
}

/// Um monitor do hospedeiro.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InfoMonitor {
    pub id: String,
    pub nome: String,
    pub x: i32,
    pub y: i32,
    pub largura: u16,
    pub altura: u16,
    pub primario: bool,
}

/// Um tile WebP sem perdas (VP8L) na posição `(x, y)` do quadro, com `w × h` pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileWebp {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub dados: Vec<u8>,
}

/// Assinatura ECDSA P-256/SHA-256 (DER) do Companion sobre [`bytes_para_assinar_elevacao_tela`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssinaturaTelaP256 {
    pub assinatura_der: Vec<u8>,
    /// Chave pública (SPKI DER ou ponto cru). O hospedeiro **sempre** usa a chave já fixada para o
    /// dispositivo; se esta vier e divergir, recusa.
    pub chave_pub: Option<Vec<u8>>,
}

/// Evento de entrada remoto (coordenadas normalizadas `0.0..=1.0` no monitor ativo).
#[derive(Clone, Debug, PartialEq)]
pub enum EventoEntradaTela {
    MouseMove { x_norm: f32, y_norm: f32 },
    MouseBotao { botao: u8, pressionado: bool, x_norm: f32, y_norm: f32 },
    Roda { dx: i16, dy: i16 },
    /// `codigo` segue `KeyboardEvent.code` do navegador (`"KeyA"`, `"Enter"`, `"ArrowLeft"`...).
    Tecla { codigo: String, pressionado: bool, mods: u8 },
    ColarTexto { texto: String },
}

impl EventoEntradaTela {
    /// Posição normalizada do evento, se houver (para conferir a área protegida da pílula).
    pub fn posicao(&self) -> Option<(f32, f32)> {
        match self {
            EventoEntradaTela::MouseMove { x_norm, y_norm }
            | EventoEntradaTela::MouseBotao { x_norm, y_norm, .. } => Some((*x_norm, *y_norm)),
            _ => None,
        }
    }

    pub fn nome(&self) -> &'static str {
        match self {
            EventoEntradaTela::MouseMove { .. } => "mouse_move",
            EventoEntradaTela::MouseBotao { .. } => "mouse_botao",
            EventoEntradaTela::Roda { .. } => "roda",
            EventoEntradaTela::Tecla { .. } => "tecla",
            EventoEntradaTela::ColarTexto { .. } => "colar_texto",
        }
    }
}

/// Mensagens do canal de tela (nos dois sentidos).
#[derive(Clone, Debug, PartialEq)]
pub enum QuadroTela {
    /// Cliente → hospedeiro: primeira mensagem da sessão. `largura_max = 0` = sem redução.
    Abrir { monitor_id: Option<String>, largura_max: u16, fps_max: u8 },
    /// Hospedeiro → cliente: sessão aceita (sempre nasce em `SomenteVer`).
    Aberta {
        sessao_id: String,
        monitores: Vec<InfoMonitor>,
        monitor_ativo: String,
        largura: u16,
        altura: u16,
        modo: ModoTela,
    },
    /// Hospedeiro → cliente: tiles que mudaram desde o quadro anterior (`completo` = todos).
    Quadro { geracao: u64, largura: u16, altura: u16, completo: bool, tiles: Vec<TileWebp> },
    /// Cliente → hospedeiro: quadro `geracao` exibido (libera a janela de backpressure).
    Ack { geracao: u64 },
    TrocarMonitor { monitor_id: String },
    ElevarControle { nonce_cliente: String, expira_em: i64, assinatura_p256_v2: Option<AssinaturaTelaP256> },
    RebaixarVer,
    /// Hospedeiro → cliente: modo atual (e motivo, ao rebaixar ou recusar).
    Estado { modo: ModoTela, motivo: Option<String>, monitor_ativo: String },
    Entrada(EventoEntradaTela),
    Encerrar { motivo: String },
    Erro { codigo: String, mensagem: String },
}

fn invalido(m: impl Into<String>) -> ErroRede {
    ErroRede::FormatoInvalido(m.into())
}

// ---------- escrita ----------

fn escrever_texto(buf: &mut Vec<u8>, s: &str, teto: usize, campo: &str) -> ResRede<()> {
    if s.len() > teto || s.len() > u16::MAX as usize {
        return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
    }
    buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn escrever_texto_longo(buf: &mut Vec<u8>, s: &str, teto: usize, campo: &str) -> ResRede<()> {
    if s.len() > teto {
        return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
    }
    let len = u32::try_from(s.len()).map_err(|_| invalido("texto longo demais"))?;
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn escrever_blob16(buf: &mut Vec<u8>, b: &[u8], teto: usize, campo: &str) -> ResRede<()> {
    if b.len() > teto || b.len() > u16::MAX as usize {
        return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
    }
    buf.extend_from_slice(&(b.len() as u16).to_be_bytes());
    buf.extend_from_slice(b);
    Ok(())
}

fn escrever_opt_texto(buf: &mut Vec<u8>, s: Option<&str>, teto: usize, campo: &str) -> ResRede<()> {
    match s {
        Some(t) => {
            buf.push(1);
            escrever_texto(buf, t, teto, campo)
        }
        None => {
            buf.push(0);
            Ok(())
        }
    }
}

fn validar_norm(v: f32, campo: &str) -> ResRede<()> {
    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
        return Err(invalido(format!("coordenada normalizada '{campo}' fora de 0..=1")));
    }
    Ok(())
}

// ---------- leitura ----------

struct Leitor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Leitor<'a> {
    fn novo(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn pegar(&mut self, n: usize) -> ResRede<&'a [u8]> {
        let fim = self
            .pos
            .checked_add(n)
            .filter(|f| *f <= self.bytes.len())
            .ok_or_else(|| invalido("quadro de tela truncado"))?;
        let s = &self.bytes[self.pos..fim];
        self.pos = fim;
        Ok(s)
    }

    fn u8(&mut self) -> ResRede<u8> {
        Ok(self.pegar(1)?[0])
    }

    fn bool(&mut self) -> ResRede<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            outro => Err(invalido(format!("booleano inválido: {outro}"))),
        }
    }

    fn u16(&mut self) -> ResRede<u16> {
        let b = self.pegar(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> ResRede<i16> {
        let b = self.pegar(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> ResRede<u32> {
        let b = self.pegar(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&mut self) -> ResRede<i32> {
        let b = self.pegar(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> ResRede<u64> {
        let b = self.pegar(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }

    fn i64(&mut self) -> ResRede<i64> {
        Ok(self.u64()? as i64)
    }

    fn f32_norm(&mut self, campo: &str) -> ResRede<f32> {
        let v = f32::from_bits(self.u32()?);
        validar_norm(v, campo)?;
        Ok(v)
    }

    fn texto(&mut self, teto: usize, campo: &str) -> ResRede<String> {
        let n = self.u16()? as usize;
        if n > teto {
            return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
        }
        let b = self.pegar(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| invalido(format!("campo '{campo}' não é UTF-8")))
    }

    fn texto_longo(&mut self, teto: usize, campo: &str) -> ResRede<String> {
        let n = self.u32()? as usize;
        if n > teto {
            return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
        }
        let b = self.pegar(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| invalido(format!("campo '{campo}' não é UTF-8")))
    }

    fn opt_texto(&mut self, teto: usize, campo: &str) -> ResRede<Option<String>> {
        if self.bool()? { Ok(Some(self.texto(teto, campo)?)) } else { Ok(None) }
    }

    fn blob16(&mut self, teto: usize, campo: &str) -> ResRede<Vec<u8>> {
        let n = self.u16()? as usize;
        if n > teto {
            return Err(invalido(format!("campo '{campo}' excede {teto} bytes")));
        }
        Ok(self.pegar(n)?.to_vec())
    }

    fn fim(&self) -> ResRede<()> {
        if self.pos != self.bytes.len() {
            return Err(invalido(format!(
                "quadro de tela com {} byte(s) sobrando",
                self.bytes.len() - self.pos
            )));
        }
        Ok(())
    }
}

fn validar_tiles(largura: u16, altura: u16, tiles: &[TileWebp]) -> ResRede<()> {
    validar_dimensoes_tela(u32::from(largura), u32::from(altura))
        .map_err(|_| invalido("dimensões do quadro de tela inválidas"))?;
    let grade = tiles_na_grade(largura, altura);
    if tiles.len() > grade || tiles.len() > MAX_TILES_POR_QUADRO {
        return Err(invalido("tiles demais para a grade do quadro"));
    }
    let colunas = (largura as usize).div_ceil(TAMANHO_TILE as usize);
    let mut vistos = vec![false; grade];
    for t in tiles {
        if t.w == 0 || t.h == 0 || t.w > TAMANHO_TILE || t.h > TAMANHO_TILE {
            return Err(invalido("tile com dimensões inválidas"));
        }
        if u32::from(t.x) + u32::from(t.w) > u32::from(largura)
            || u32::from(t.y) + u32::from(t.h) > u32::from(altura)
        {
            return Err(invalido("tile fora dos limites do quadro"));
        }
        // a grade é fixa: tile alinhado a 128 e com o tamanho exato da célula (os de borda menores)
        if t.x % TAMANHO_TILE != 0
            || t.y % TAMANHO_TILE != 0
            || t.w != TAMANHO_TILE.min(largura - t.x)
            || t.h != TAMANHO_TILE.min(altura - t.y)
        {
            return Err(invalido("tile fora da grade de 128 px"));
        }
        let idx = (t.y / TAMANHO_TILE) as usize * colunas + (t.x / TAMANHO_TILE) as usize;
        if std::mem::replace(&mut vistos[idx], true) {
            return Err(invalido("tile duplicado/sobreposto no quadro"));
        }
        if t.dados.is_empty() {
            return Err(invalido("tile sem dados"));
        }
        match dimensoes_webp(&t.dados) {
            Some((w, h)) if w <= u32::from(t.w) && h <= u32::from(t.h) => {}
            Some(_) => return Err(invalido("WebP do tile maior que o tile")),
            None => return Err(invalido("tile não é um WebP válido (RIFF/WEBP VP8L/VP8X)")),
        }
    }
    Ok(())
}

impl EventoEntradaTela {
    fn codificar_em(&self, buf: &mut Vec<u8>) -> ResRede<()> {
        match self {
            EventoEntradaTela::MouseMove { x_norm, y_norm } => {
                validar_norm(*x_norm, "x_norm")?;
                validar_norm(*y_norm, "y_norm")?;
                buf.push(SUB_MOUSE_MOVE);
                buf.extend_from_slice(&x_norm.to_bits().to_be_bytes());
                buf.extend_from_slice(&y_norm.to_bits().to_be_bytes());
            }
            EventoEntradaTela::MouseBotao { botao, pressionado, x_norm, y_norm } => {
                validar_norm(*x_norm, "x_norm")?;
                validar_norm(*y_norm, "y_norm")?;
                if *botao > BOTAO_DIREITO {
                    return Err(invalido("botão de mouse desconhecido"));
                }
                buf.push(SUB_MOUSE_BOTAO);
                buf.push(*botao);
                buf.push(u8::from(*pressionado));
                buf.extend_from_slice(&x_norm.to_bits().to_be_bytes());
                buf.extend_from_slice(&y_norm.to_bits().to_be_bytes());
            }
            EventoEntradaTela::Roda { dx, dy } => {
                buf.push(SUB_RODA);
                buf.extend_from_slice(&dx.to_be_bytes());
                buf.extend_from_slice(&dy.to_be_bytes());
            }
            EventoEntradaTela::Tecla { codigo, pressionado, mods } => {
                if codigo.is_empty() {
                    return Err(invalido("tecla sem código"));
                }
                buf.push(SUB_TECLA);
                escrever_texto(buf, codigo, 64, "codigo")?;
                buf.push(u8::from(*pressionado));
                buf.push(*mods);
            }
            EventoEntradaTela::ColarTexto { texto } => {
                buf.push(SUB_COLAR_TEXTO);
                escrever_texto_longo(buf, texto, MAX_COLAR_TEXTO_BYTES, "texto")?;
            }
        }
        Ok(())
    }

    fn decodificar_de(l: &mut Leitor<'_>) -> ResRede<Self> {
        match l.u8()? {
            SUB_MOUSE_MOVE => Ok(EventoEntradaTela::MouseMove {
                x_norm: l.f32_norm("x_norm")?,
                y_norm: l.f32_norm("y_norm")?,
            }),
            SUB_MOUSE_BOTAO => {
                let botao = l.u8()?;
                if botao > BOTAO_DIREITO {
                    return Err(invalido("botão de mouse desconhecido"));
                }
                Ok(EventoEntradaTela::MouseBotao {
                    botao,
                    pressionado: l.bool()?,
                    x_norm: l.f32_norm("x_norm")?,
                    y_norm: l.f32_norm("y_norm")?,
                })
            }
            SUB_RODA => Ok(EventoEntradaTela::Roda { dx: l.i16()?, dy: l.i16()? }),
            SUB_TECLA => {
                let codigo = l.texto(64, "codigo")?;
                if codigo.is_empty() {
                    return Err(invalido("tecla sem código"));
                }
                Ok(EventoEntradaTela::Tecla { codigo, pressionado: l.bool()?, mods: l.u8()? })
            }
            SUB_COLAR_TEXTO => Ok(EventoEntradaTela::ColarTexto {
                texto: l.texto_longo(MAX_COLAR_TEXTO_BYTES, "texto")?,
            }),
            outro => Err(invalido(format!("evento de entrada desconhecido: 0x{outro:02x}"))),
        }
    }
}

impl QuadroTela {
    /// Nome curto da variante (diagnóstico e auditoria).
    pub fn nome(&self) -> &'static str {
        match self {
            QuadroTela::Abrir { .. } => "abrir",
            QuadroTela::Aberta { .. } => "aberta",
            QuadroTela::Quadro { .. } => "quadro",
            QuadroTela::Ack { .. } => "ack",
            QuadroTela::TrocarMonitor { .. } => "trocar_monitor",
            QuadroTela::ElevarControle { .. } => "elevar_controle",
            QuadroTela::RebaixarVer => "rebaixar_ver",
            QuadroTela::Estado { .. } => "estado",
            QuadroTela::Entrada(_) => "entrada",
            QuadroTela::Encerrar { .. } => "encerrar",
            QuadroTela::Erro { .. } => "erro",
        }
    }

    /// Codifica em binário compacto, validando tetos e faixas (nunca gera algo que o outro lado recusaria).
    pub fn codificar(&self) -> ResRede<Vec<u8>> {
        let mut b = Vec::with_capacity(64);
        match self {
            QuadroTela::Abrir { monitor_id, largura_max, fps_max } => {
                if *fps_max == 0 || *fps_max > FPS_MAX_TELA {
                    return Err(invalido("fps_max fora de 1..=30"));
                }
                b.push(TAG_ABRIR);
                escrever_opt_texto(&mut b, monitor_id.as_deref(), MAX_TEXTO_CURTO, "monitor_id")?;
                b.extend_from_slice(&largura_max.to_be_bytes());
                b.push(*fps_max);
            }
            QuadroTela::Aberta { sessao_id, monitores, monitor_ativo, largura, altura, modo } => {
                if monitores.len() > MAX_MONITORES {
                    return Err(invalido("monitores demais"));
                }
                validar_dimensoes_tela(u32::from(*largura), u32::from(*altura))?;
                b.push(TAG_ABERTA);
                escrever_texto(&mut b, sessao_id, MAX_TEXTO_CURTO, "sessao_id")?;
                b.extend_from_slice(&(monitores.len() as u16).to_be_bytes());
                for m in monitores {
                    escrever_texto(&mut b, &m.id, MAX_TEXTO_CURTO, "monitor.id")?;
                    escrever_texto(&mut b, &m.nome, MAX_TEXTO_CURTO, "monitor.nome")?;
                    b.extend_from_slice(&m.x.to_be_bytes());
                    b.extend_from_slice(&m.y.to_be_bytes());
                    b.extend_from_slice(&m.largura.to_be_bytes());
                    b.extend_from_slice(&m.altura.to_be_bytes());
                    b.push(u8::from(m.primario));
                }
                escrever_texto(&mut b, monitor_ativo, MAX_TEXTO_CURTO, "monitor_ativo")?;
                b.extend_from_slice(&largura.to_be_bytes());
                b.extend_from_slice(&altura.to_be_bytes());
                b.push(modo.byte());
            }
            QuadroTela::Quadro { geracao, largura, altura, completo, tiles } => {
                validar_tiles(*largura, *altura, tiles)?;
                b.reserve(tiles.iter().map(|t| t.dados.len() + 12).sum::<usize>() + 24);
                b.push(TAG_QUADRO);
                b.extend_from_slice(&geracao.to_be_bytes());
                b.extend_from_slice(&largura.to_be_bytes());
                b.extend_from_slice(&altura.to_be_bytes());
                b.push(u8::from(*completo));
                let n = u32::try_from(tiles.len()).map_err(|_| invalido("tiles demais"))?;
                b.extend_from_slice(&n.to_be_bytes());
                for t in tiles {
                    b.extend_from_slice(&t.x.to_be_bytes());
                    b.extend_from_slice(&t.y.to_be_bytes());
                    b.extend_from_slice(&t.w.to_be_bytes());
                    b.extend_from_slice(&t.h.to_be_bytes());
                    let len = u32::try_from(t.dados.len()).map_err(|_| invalido("tile grande demais"))?;
                    b.extend_from_slice(&len.to_be_bytes());
                    b.extend_from_slice(&t.dados);
                }
            }
            QuadroTela::Ack { geracao } => {
                b.push(TAG_ACK);
                b.extend_from_slice(&geracao.to_be_bytes());
            }
            QuadroTela::TrocarMonitor { monitor_id } => {
                b.push(TAG_TROCAR_MONITOR);
                escrever_texto(&mut b, monitor_id, MAX_TEXTO_CURTO, "monitor_id")?;
            }
            QuadroTela::ElevarControle { nonce_cliente, expira_em, assinatura_p256_v2 } => {
                b.push(TAG_ELEVAR_CONTROLE);
                escrever_texto(&mut b, nonce_cliente, MAX_TEXTO_CURTO, "nonce_cliente")?;
                b.extend_from_slice(&expira_em.to_be_bytes());
                match assinatura_p256_v2 {
                    Some(a) => {
                        b.push(1);
                        escrever_blob16(&mut b, &a.assinatura_der, MAX_ASSINATURA_DER, "assinatura_der")?;
                        match &a.chave_pub {
                            Some(k) => {
                                b.push(1);
                                escrever_blob16(&mut b, k, MAX_CHAVE_PUB_P256, "chave_pub")?;
                            }
                            None => b.push(0),
                        }
                    }
                    None => b.push(0),
                }
            }
            QuadroTela::RebaixarVer => b.push(TAG_REBAIXAR_VER),
            QuadroTela::Estado { modo, motivo, monitor_ativo } => {
                b.push(TAG_ESTADO);
                b.push(modo.byte());
                escrever_opt_texto(&mut b, motivo.as_deref(), MAX_TEXTO_CURTO, "motivo")?;
                escrever_texto(&mut b, monitor_ativo, MAX_TEXTO_CURTO, "monitor_ativo")?;
            }
            QuadroTela::Entrada(ev) => {
                b.push(TAG_ENTRADA);
                ev.codificar_em(&mut b)?;
            }
            QuadroTela::Encerrar { motivo } => {
                b.push(TAG_ENCERRAR);
                escrever_texto(&mut b, motivo, MAX_TEXTO_CURTO, "motivo")?;
            }
            QuadroTela::Erro { codigo, mensagem } => {
                b.push(TAG_ERRO);
                escrever_texto(&mut b, codigo, MAX_TEXTO_CURTO, "codigo")?;
                escrever_texto(&mut b, mensagem, MAX_TEXTO_CURTO * 2, "mensagem")?;
            }
        }
        if b.len() > MAX_QUADRO_TELA_BYTES {
            return Err(invalido(format!(
                "quadro de tela excede {MAX_QUADRO_TELA_BYTES} bytes ({})",
                b.len()
            )));
        }
        Ok(b)
    }

    /// Decodifica conferindo **antes de alocar** que a tag pertence ao sentido esperado e que o frame cabe no teto
    /// daquele sentido (o hospedeiro nunca aceita `Quadro`/`Aberta` do cliente nem frame de 4 MiB).
    pub fn decodificar_na_direcao(bytes: &[u8], direcao: DirecaoTela) -> ResRede<Self> {
        if bytes.len() > direcao.teto_bytes() {
            return Err(invalido("quadro de tela acima do teto deste sentido"));
        }
        let Some(&tag) = bytes.first() else {
            return Err(invalido("quadro de tela vazio"));
        };
        if !direcao.aceita_tag(tag) {
            return Err(invalido(format!("tag 0x{tag:02x} não é aceita no sentido {direcao:?}")));
        }
        Self::decodificar(bytes)
    }

    /// Decodifica e valida estritamente (tamanho, faixas, UTF-8, bytes sobrando).
    pub fn decodificar(bytes: &[u8]) -> ResRede<Self> {
        if bytes.len() > MAX_QUADRO_TELA_BYTES {
            return Err(invalido("quadro de tela acima do teto"));
        }
        let mut l = Leitor::novo(bytes);
        let q = match l.u8()? {
            TAG_ABRIR => {
                let monitor_id = l.opt_texto(MAX_TEXTO_CURTO, "monitor_id")?;
                let largura_max = l.u16()?;
                let fps_max = l.u8()?;
                if fps_max == 0 || fps_max > FPS_MAX_TELA {
                    return Err(invalido("fps_max fora de 1..=30"));
                }
                QuadroTela::Abrir { monitor_id, largura_max, fps_max }
            }
            TAG_ABERTA => {
                let sessao_id = l.texto(MAX_TEXTO_CURTO, "sessao_id")?;
                let n = l.u16()? as usize;
                if n > MAX_MONITORES {
                    return Err(invalido("monitores demais"));
                }
                let mut monitores = Vec::with_capacity(n);
                for _ in 0..n {
                    monitores.push(InfoMonitor {
                        id: l.texto(MAX_TEXTO_CURTO, "monitor.id")?,
                        nome: l.texto(MAX_TEXTO_CURTO, "monitor.nome")?,
                        x: l.i32()?,
                        y: l.i32()?,
                        largura: l.u16()?,
                        altura: l.u16()?,
                        primario: l.bool()?,
                    });
                }
                let monitor_ativo = l.texto(MAX_TEXTO_CURTO, "monitor_ativo")?;
                let largura = l.u16()?;
                let altura = l.u16()?;
                validar_dimensoes_tela(u32::from(largura), u32::from(altura))?;
                QuadroTela::Aberta { sessao_id, monitores, monitor_ativo, largura, altura, modo: ModoTela::de_byte(l.u8()?)? }
            }
            TAG_QUADRO => {
                let geracao = l.u64()?;
                let largura = l.u16()?;
                let altura = l.u16()?;
                let completo = l.bool()?;
                // dimensões e grade conferidas ANTES de alocar qualquer tile
                validar_dimensoes_tela(u32::from(largura), u32::from(altura))
                    .map_err(|_| invalido("dimensões do quadro de tela inválidas"))?;
                let n = l.u32()? as usize;
                if n > tiles_na_grade(largura, altura) || n > MAX_TILES_POR_QUADRO {
                    return Err(invalido("tiles demais para a grade do quadro"));
                }
                // cada tile ocupa ao menos 12 bytes de cabeçalho + 25 de WebP: limita a alocação ao que cabe
                if n > (bytes.len().saturating_sub(l.pos)) / 37 {
                    return Err(invalido("contagem de tiles incoerente com o tamanho do quadro"));
                }
                let mut tiles = Vec::with_capacity(n);
                for _ in 0..n {
                    let x = l.u16()?;
                    let y = l.u16()?;
                    let w = l.u16()?;
                    let h = l.u16()?;
                    let len = l.u32()? as usize;
                    if len > MAX_QUADRO_TELA_BYTES {
                        return Err(invalido("tile grande demais"));
                    }
                    let dados = l.pegar(len)?.to_vec();
                    tiles.push(TileWebp { x, y, w, h, dados });
                }
                validar_tiles(largura, altura, &tiles)?;
                QuadroTela::Quadro { geracao, largura, altura, completo, tiles }
            }
            TAG_ACK => QuadroTela::Ack { geracao: l.u64()? },
            TAG_TROCAR_MONITOR => QuadroTela::TrocarMonitor {
                monitor_id: l.texto(MAX_TEXTO_CURTO, "monitor_id")?,
            },
            TAG_ELEVAR_CONTROLE => {
                let nonce_cliente = l.texto(MAX_TEXTO_CURTO, "nonce_cliente")?;
                let expira_em = l.i64()?;
                let assinatura_p256_v2 = if l.bool()? {
                    let assinatura_der = l.blob16(MAX_ASSINATURA_DER, "assinatura_der")?;
                    let chave_pub =
                        if l.bool()? { Some(l.blob16(MAX_CHAVE_PUB_P256, "chave_pub")?) } else { None };
                    Some(AssinaturaTelaP256 { assinatura_der, chave_pub })
                } else {
                    None
                };
                QuadroTela::ElevarControle { nonce_cliente, expira_em, assinatura_p256_v2 }
            }
            TAG_REBAIXAR_VER => QuadroTela::RebaixarVer,
            TAG_ESTADO => QuadroTela::Estado {
                modo: ModoTela::de_byte(l.u8()?)?,
                motivo: l.opt_texto(MAX_TEXTO_CURTO, "motivo")?,
                monitor_ativo: l.texto(MAX_TEXTO_CURTO, "monitor_ativo")?,
            },
            TAG_ENTRADA => QuadroTela::Entrada(EventoEntradaTela::decodificar_de(&mut l)?),
            TAG_ENCERRAR => QuadroTela::Encerrar { motivo: l.texto(MAX_TEXTO_CURTO, "motivo")? },
            TAG_ERRO => QuadroTela::Erro {
                codigo: l.texto(MAX_TEXTO_CURTO, "codigo")?,
                mensagem: l.texto(MAX_TEXTO_CURTO * 2, "mensagem")?,
            },
            outro => return Err(invalido(format!("tag de quadro de tela desconhecida: 0x{outro:02x}"))),
        };
        l.fim()?;
        Ok(q)
    }
}

/// Envia um [`QuadroTela`] como frame delimitado (teto [`MAX_QUADRO_TELA_BYTES`]).
pub async fn escrever_quadro_tela<W: AsyncWrite + Unpin>(w: &mut W, q: &QuadroTela) -> ResRede<()> {
    let bytes = q.codificar()?;
    escrever_frame(w, &bytes, MAX_QUADRO_TELA_BYTES).await
}

/// Lê o próximo [`QuadroTela`] (recusa frame acima de [`MAX_QUADRO_TELA_BYTES`] antes de alocar).
pub async fn ler_quadro_tela<R: AsyncRead + Unpin>(r: &mut R) -> ResRede<QuadroTela> {
    let bytes = ler_frame(r, MAX_QUADRO_TELA_BYTES).await?;
    QuadroTela::decodificar(&bytes)
}

/// Lê o próximo [`QuadroTela`] de um sentido: o teto do frame ([`DirecaoTela::teto_bytes`]) é conferido no prefixo
/// de tamanho, antes de alocar, e a tag tem de ser do sentido.
pub async fn ler_quadro_tela_na_direcao<R: AsyncRead + Unpin>(r: &mut R, direcao: DirecaoTela) -> ResRede<QuadroTela> {
    let bytes = ler_frame(r, direcao.teto_bytes()).await?;
    QuadroTela::decodificar_na_direcao(&bytes, direcao)
}

fn escrever_texto_assinado(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u32).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

/// Bytes canônicos que o Companion assina (ECDSA P-256/SHA-256, chave biométrica do Keystore) para
/// elevar uma sessão para `Controlar`: [`DOMINIO_ASSINATURA_TELA_CONTROLAR`] + `sessao_id` +
/// `hospedeiro_device_id` + `companion_device_id` + `nonce_cliente` (textos com prefixo `u32` BE) +
/// `expira_em` (`i64` BE).
pub fn bytes_para_assinar_elevacao_tela(
    sessao_id: &str,
    hospedeiro_device_id: &str,
    companion_device_id: &str,
    nonce_cliente: &str,
    expira_em: i64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(
        DOMINIO_ASSINATURA_TELA_CONTROLAR.len()
            + 24
            + sessao_id.len()
            + hospedeiro_device_id.len()
            + companion_device_id.len()
            + nonce_cliente.len(),
    );
    buf.extend_from_slice(DOMINIO_ASSINATURA_TELA_CONTROLAR);
    escrever_texto_assinado(&mut buf, sessao_id);
    escrever_texto_assinado(&mut buf, hospedeiro_device_id);
    escrever_texto_assinado(&mut buf, companion_device_id);
    escrever_texto_assinado(&mut buf, nonce_cliente);
    buf.extend_from_slice(&expira_em.to_be_bytes());
    buf
}

/// Confere a janela de validade de um pedido de elevação: `agora < expira_em <= agora + 120 s`.
pub fn validar_janela_elevacao(expira_em: i64, agora_unix: i64) -> Result<(), &'static str> {
    if expira_em <= agora_unix {
        return Err("pedido de elevação expirado");
    }
    if expira_em > agora_unix.saturating_add(TTL_MAX_ELEVACAO_SEGS) {
        return Err("validade do pedido de elevação excede 120 s");
    }
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Cabeçalho mínimo de um WebP sem perdas `w × h` (o protocolo só confere o contêiner e as dimensões).
    fn webp_minimo(w: u32, h: u32) -> Vec<u8> {
        let mut corpo = vec![0x2f];
        let bits = (w - 1) | ((h - 1) << 14);
        corpo.extend_from_slice(&bits.to_le_bytes());
        corpo.extend_from_slice(&[0, 0, 0]);
        let mut b = b"RIFF".to_vec();
        b.extend_from_slice(&((4 + 8 + corpo.len()) as u32).to_le_bytes());
        b.extend_from_slice(b"WEBPVP8L");
        b.extend_from_slice(&(corpo.len() as u32).to_le_bytes());
        b.extend_from_slice(&corpo);
        b
    }

    fn tile(x: u16, y: u16, w: u16, h: u16) -> TileWebp {
        TileWebp { x, y, w, h, dados: webp_minimo(u32::from(w), u32::from(h)) }
    }

    fn ida_e_volta(q: QuadroTela) {
        let b = q.codificar().unwrap();
        assert_eq!(QuadroTela::decodificar(&b).unwrap(), q, "ida e volta de {}", q.nome());
    }

    #[test]
    fn todas_as_variantes_fazem_ida_e_volta() {
        ida_e_volta(QuadroTela::Abrir { monitor_id: None, largura_max: 0, fps_max: 10 });
        ida_e_volta(QuadroTela::Abrir { monitor_id: Some("m1".into()), largura_max: 720, fps_max: 30 });
        ida_e_volta(QuadroTela::Aberta {
            sessao_id: "s".into(),
            monitores: vec![InfoMonitor {
                id: "m1".into(),
                nome: "Tela 1".into(),
                x: -1920,
                y: 0,
                largura: 1920,
                altura: 1080,
                primario: true,
            }],
            monitor_ativo: "m1".into(),
            largura: 1920,
            altura: 1080,
            modo: ModoTela::SomenteVer,
        });
        ida_e_volta(QuadroTela::Quadro {
            geracao: 7,
            largura: 300,
            altura: 200,
            completo: false,
            tiles: vec![tile(256, 128, 44, 72), tile(0, 0, 128, 128)],
        });
        ida_e_volta(QuadroTela::Quadro { geracao: 8, largura: 10, altura: 10, completo: false, tiles: vec![] });
        ida_e_volta(QuadroTela::Ack { geracao: u64::MAX });
        ida_e_volta(QuadroTela::TrocarMonitor { monitor_id: "m2".into() });
        ida_e_volta(QuadroTela::ElevarControle { nonce_cliente: "n".into(), expira_em: 5, assinatura_p256_v2: None });
        ida_e_volta(QuadroTela::ElevarControle {
            nonce_cliente: "n".into(),
            expira_em: -1,
            assinatura_p256_v2: Some(AssinaturaTelaP256 { assinatura_der: vec![0x30; 70], chave_pub: Some(vec![4; 65]) }),
        });
        ida_e_volta(QuadroTela::RebaixarVer);
        ida_e_volta(QuadroTela::Estado { modo: ModoTela::Controlar, motivo: Some("x".into()), monitor_ativo: "m".into() });
        ida_e_volta(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: 0.5, y_norm: 1.0 }));
        ida_e_volta(QuadroTela::Entrada(EventoEntradaTela::MouseBotao {
            botao: BOTAO_DIREITO,
            pressionado: true,
            x_norm: 0.0,
            y_norm: 0.25,
        }));
        ida_e_volta(QuadroTela::Entrada(EventoEntradaTela::Roda { dx: -3, dy: 120 }));
        ida_e_volta(QuadroTela::Entrada(EventoEntradaTela::Tecla { codigo: "KeyA".into(), pressionado: false, mods: MOD_CTRL }));
        ida_e_volta(QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: "olá, ção 🎉".into() }));
        ida_e_volta(QuadroTela::Encerrar { motivo: "fim".into() });
        ida_e_volta(QuadroTela::Erro { codigo: "c".into(), mensagem: "m".into() });
    }

    #[test]
    fn decodificacao_recusa_lixo_sem_panico() {
        assert!(QuadroTela::decodificar(&[]).is_err());
        assert!(QuadroTela::decodificar(&[0xFF]).is_err());
        // truncado
        let b = QuadroTela::Ack { geracao: 1 }.codificar().unwrap();
        assert!(QuadroTela::decodificar(&b[..b.len() - 1]).is_err());
        // sobrando
        let mut c = b.clone();
        c.push(0);
        assert!(QuadroTela::decodificar(&c).is_err());
        // coordenada fora da faixa, NaN
        for v in [1.5f32, -0.1, f32::NAN, f32::INFINITY] {
            let mut q = vec![TAG_ENTRADA, SUB_MOUSE_MOVE];
            q.extend_from_slice(&v.to_bits().to_be_bytes());
            q.extend_from_slice(&0.5f32.to_bits().to_be_bytes());
            assert!(QuadroTela::decodificar(&q).is_err());
            assert!(QuadroTela::Entrada(EventoEntradaTela::MouseMove { x_norm: v, y_norm: 0.5 }).codificar().is_err());
        }
        // tile fora dos limites
        let ruim = QuadroTela::Quadro {
            geracao: 1,
            largura: 100,
            altura: 100,
            completo: true,
            tiles: vec![TileWebp { x: 64, y: 0, w: 64, h: 64, dados: webp_minimo(64, 64) }],
        };
        assert!(ruim.codificar().is_err());
        // contagem de tiles absurda não aloca
        let mut q = vec![TAG_QUADRO];
        q.extend_from_slice(&1u64.to_be_bytes());
        q.extend_from_slice(&10u16.to_be_bytes());
        q.extend_from_slice(&10u16.to_be_bytes());
        q.push(1);
        q.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(QuadroTela::decodificar(&q).is_err());
        // texto não UTF-8
        let mut t = vec![TAG_ENCERRAR];
        t.extend_from_slice(&2u16.to_be_bytes());
        t.extend_from_slice(&[0xC3, 0x28]);
        assert!(QuadroTela::decodificar(&t).is_err());
        // fps fora da faixa
        assert!(QuadroTela::Abrir { monitor_id: None, largura_max: 0, fps_max: 0 }.codificar().is_err());
        assert!(QuadroTela::decodificar(&[TAG_ABRIR, 0, 0, 0, 99]).is_err());
        // colar texto acima do teto
        let grande = "a".repeat(MAX_COLAR_TEXTO_BYTES + 1);
        assert!(QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: grande }).codificar().is_err());
    }

    /// Codifica um `Quadro` cru, sem a validação do codificador (o que um hospedeiro malicioso mandaria).
    fn quadro_cru(largura: u16, altura: u16, tiles: &[TileWebp]) -> Vec<u8> {
        let mut q = vec![TAG_QUADRO];
        q.extend_from_slice(&1u64.to_be_bytes());
        q.extend_from_slice(&largura.to_be_bytes());
        q.extend_from_slice(&altura.to_be_bytes());
        q.push(1);
        q.extend_from_slice(&(tiles.len() as u32).to_be_bytes());
        for t in tiles {
            for v in [t.x, t.y, t.w, t.h] {
                q.extend_from_slice(&v.to_be_bytes());
            }
            q.extend_from_slice(&(t.dados.len() as u32).to_be_bytes());
            q.extend_from_slice(&t.dados);
        }
        q
    }

    #[test]
    fn quadro_respeita_tetos_de_dimensao_e_grade() {
        assert_eq!(MAX_TILES_POR_QUADRO, 64 * 64);
        assert!(validar_dimensoes_tela(8192, 4320).is_ok());
        assert!(validar_dimensoes_tela(8192, 4321).is_err(), "acima de MAX_PIXELS_TELA");
        assert!(validar_dimensoes_tela(8193, 10).is_err());
        assert!(validar_dimensoes_tela(10, 8193).is_err());
        assert!(validar_dimensoes_tela(0, 10).is_err());
        // a mesma recusa nos dois lados (codificar e decodificar)
        for (l, a) in [(8193u16, 10u16), (8192, 8192), (0, 5)] {
            let q = QuadroTela::Quadro { geracao: 1, largura: l, altura: a, completo: true, tiles: vec![] };
            assert!(q.codificar().is_err(), "{l}x{a}");
            assert!(QuadroTela::decodificar(&quadro_cru(l, a, &[])).is_err(), "{l}x{a}");
        }
        // `Aberta` com tela acima do teto: recusada antes do visor redimensionar o canvas
        let aberta = |l: u16, a: u16| QuadroTela::Aberta {
            sessao_id: "s".into(),
            monitores: vec![],
            monitor_ativo: "m".into(),
            largura: l,
            altura: a,
            modo: ModoTela::SomenteVer,
        };
        assert!(aberta(8192, 8192).codificar().is_err());
        let mut b = aberta(100, 100).codificar().unwrap();
        let n = b.len();
        b[n - 5..n - 3].copy_from_slice(&9000u16.to_be_bytes());
        assert!(QuadroTela::decodificar(&b).is_err());
        // mais tiles que a grade (300x200 = 3x2 = 6): recusado antes de alocar
        let mut q = quadro_cru(300, 200, &[]);
        q[14..18].copy_from_slice(&7u32.to_be_bytes());
        q.extend(std::iter::repeat_n(0u8, 7 * 60));
        assert!(QuadroTela::decodificar(&q).is_err());
        // tile duplicado / sobreposto / fora da grade
        let dup = [tile(0, 0, 128, 128), tile(0, 0, 128, 128)];
        assert!(QuadroTela::decodificar(&quadro_cru(300, 200, &dup)).is_err());
        assert!(QuadroTela::Quadro { geracao: 1, largura: 300, altura: 200, completo: true, tiles: dup.to_vec() }.codificar().is_err());
        let sobreposto = [tile(0, 0, 128, 128), tile(64, 0, 128, 128)];
        assert!(QuadroTela::decodificar(&quadro_cru(300, 200, &sobreposto)).is_err());
        let fora = [tile(256, 128, 128, 128)];
        assert!(QuadroTela::decodificar(&quadro_cru(300, 200, &fora)).is_err());
        let borda_errada = [tile(256, 128, 40, 72)];
        assert!(QuadroTela::decodificar(&quadro_cru(300, 200, &borda_errada)).is_err());
        // a grade inteira, cada tile uma vez: aceita
        let mut todos = Vec::new();
        for y in [0u16, 128] {
            for x in [0u16, 128, 256] {
                todos.push(tile(x, y, if x == 256 { 44 } else { 128 }, if y == 128 { 72 } else { 128 }));
            }
        }
        assert!(QuadroTela::decodificar(&quadro_cru(300, 200, &todos)).is_ok());
    }

    #[test]
    fn tile_precisa_de_cabecalho_webp_coerente() {
        assert_eq!(dimensoes_webp(&webp_minimo(44, 72)), Some((44, 72)));
        let lixo = TileWebp { x: 0, y: 0, w: 10, h: 10, dados: vec![1, 2, 3] };
        assert!(QuadroTela::decodificar(&quadro_cru(10, 10, &[lixo])).is_err());
        // WebP intrínseco maior que o tile (decodificaria um bitmap enorme no visor)
        let grande = TileWebp { x: 0, y: 0, w: 10, h: 10, dados: webp_minimo(5000, 5000) };
        assert!(QuadroTela::decodificar(&quadro_cru(10, 10, &[grande])).is_err());
        // tamanho do RIFF incoerente
        let mut riff = webp_minimo(10, 10);
        riff.push(0);
        assert!(QuadroTela::decodificar(&quadro_cru(10, 10, &[TileWebp { x: 0, y: 0, w: 10, h: 10, dados: riff }])).is_err());
        // VP8 com perdas não é aceito
        let mut perdas = webp_minimo(10, 10);
        perdas[12..16].copy_from_slice(b"VP8 ");
        assert_eq!(dimensoes_webp(&perdas), None);
        // VP8X com canvas dentro do tile
        let mut x = b"RIFF".to_vec();
        x.extend_from_slice(&22u32.to_le_bytes());
        x.extend_from_slice(b"WEBPVP8X");
        x.extend_from_slice(&10u32.to_le_bytes());
        x.extend_from_slice(&[0, 0, 0, 0]);
        x.extend_from_slice(&[9, 0, 0, 19, 0, 0]);
        assert_eq!(dimensoes_webp(&x), Some((10, 20)));
    }

    #[test]
    fn cada_sentido_so_aceita_as_suas_tags() {
        let cli = DirecaoTela::ClienteParaHospedeiro;
        let hos = DirecaoTela::HospedeiroParaCliente;
        let quadro = QuadroTela::Quadro { geracao: 1, largura: 10, altura: 10, completo: false, tiles: vec![] }.codificar().unwrap();
        assert!(QuadroTela::decodificar_na_direcao(&quadro, cli).is_err(), "o cliente não manda quadros");
        assert!(QuadroTela::decodificar_na_direcao(&quadro, hos).is_ok());
        let ack = QuadroTela::Ack { geracao: 1 }.codificar().unwrap();
        assert!(QuadroTela::decodificar_na_direcao(&ack, cli).is_ok());
        assert!(QuadroTela::decodificar_na_direcao(&ack, hos).is_err());
        let fim = QuadroTela::Encerrar { motivo: "x".into() }.codificar().unwrap();
        assert!(QuadroTela::decodificar_na_direcao(&fim, cli).is_ok() && QuadroTela::decodificar_na_direcao(&fim, hos).is_ok());
        assert!(QuadroTela::decodificar_na_direcao(&[], cli).is_err());
        // o maior frame legítimo do cliente (colar 32 KiB) cabe; mais que isso, não
        let colar = QuadroTela::Entrada(EventoEntradaTela::ColarTexto { texto: "a".repeat(MAX_COLAR_TEXTO_BYTES) }).codificar().unwrap();
        assert!(colar.len() <= MAX_QUADRO_CLIENTE_BYTES);
        assert!(QuadroTela::decodificar_na_direcao(&colar, cli).is_ok());
        assert!(QuadroTela::decodificar_na_direcao(&vec![TAG_ACK; MAX_QUADRO_CLIENTE_BYTES + 1], cli).is_err());
    }

    #[tokio::test]
    async fn leitura_por_sentido_recusa_frame_grande_do_cliente_antes_de_alocar() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let h = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = a.write_all(&((MAX_QUADRO_CLIENTE_BYTES as u32) + 1).to_be_bytes()).await;
        });
        assert!(ler_quadro_tela_na_direcao(&mut b, DirecaoTela::ClienteParaHospedeiro).await.is_err());
        let _ = h.await;
    }

    #[test]
    fn mensagem_canonica_de_elevacao_e_estavel() {
        let m = bytes_para_assinar_elevacao_tela("s1", "host", "comp", "n1", 0x0102030405060708);
        let mut esperado = b"atelier-tela-controlar-v1\0".to_vec();
        for t in ["s1", "host", "comp", "n1"] {
            esperado.extend_from_slice(&(t.len() as u32).to_be_bytes());
            esperado.extend_from_slice(t.as_bytes());
        }
        esperado.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(m, esperado);
        // campos diferentes nunca colidem (prefixo de tamanho)
        assert_ne!(
            bytes_para_assinar_elevacao_tela("ab", "c", "d", "e", 1),
            bytes_para_assinar_elevacao_tela("a", "bc", "d", "e", 1)
        );
    }

    #[test]
    fn janela_de_elevacao_curta() {
        assert!(validar_janela_elevacao(100, 100).is_err());
        assert!(validar_janela_elevacao(99, 100).is_err());
        assert!(validar_janela_elevacao(101, 100).is_ok());
        assert!(validar_janela_elevacao(220, 100).is_ok());
        assert!(validar_janela_elevacao(221, 100).is_err());
        assert!(validar_janela_elevacao(i64::MAX, 0).is_err());
        assert!(validar_janela_elevacao(i64::MAX, i64::MAX - 1).is_ok());
    }

    #[tokio::test]
    async fn frame_acima_do_teto_e_recusado_antes_de_alocar() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let h = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = a.write_all(&((MAX_QUADRO_TELA_BYTES as u32) + 1).to_be_bytes()).await;
        });
        assert!(ler_quadro_tela(&mut b).await.is_err());
        let _ = h.await;
        let (mut c, mut d) = tokio::io::duplex(1024);
        escrever_quadro_tela(&mut c, &QuadroTela::RebaixarVer).await.unwrap();
        assert_eq!(ler_quadro_tela(&mut d).await.unwrap(), QuadroTela::RebaixarVer);
    }
}
