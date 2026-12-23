//! Telemetria local: quanto demora cada etapa do app e quanta memória e CPU ele usa, para achar gargalos.
//! Nada sai do computador, e nenhum evento leva conteúdo (texto, título, caminho): só nome de etapa, rota sem
//! identificadores, resumo de SQL sem valores e números.
//!
//! Os eventos esperam num buffer pequeno na memória (`buffer.rs`) e uma linha de execução própria os grava em um
//! SQLite por dia (`arquivos.rs`) em `<pasta do atelier>/telemetria/`. A leitura abre só os dias necessários
//! (`consulta.rs`) e fecha logo depois.

mod api;
mod arquivos;
mod banco;
mod buffer;
mod consulta;
mod evento;
mod recursos;
mod sql;

pub use api::{caso, etapa, eventos, geral, medir_rota};
pub use arquivos::Dia;
pub use consulta::Filtro;
pub use evento::Evento;

use crate::workspace::Telemetria as Config;
use buffer::Buffer;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Quantos eventos cabem esperando a gravação. Cheio, o mais velho sai (e é contado).
const CABEM: usize = 10_000;
/// De quanto em quanto tempo o buffer vai para o disco (antes, se chegar à metade).
const GRAVA_CADA: Duration = Duration::from_secs(30);
/// De quanto em quanto tempo se mede memória e CPU.
const AMOSTRA_CADA: Duration = Duration::from_secs(30);
/// Consulta SQLite a partir daqui é anotada como lenta.
pub const SQL_LENTA: Duration = Duration::from_millis(50);

/// Um coletor: a pasta onde grava, o buffer e as preferências. O app tem um só ([`ligar`]); os testes criam os seus.
pub struct Coletor {
    pasta: PathBuf,
    versao: String,
    maquina: String,
    buffer: Mutex<Buffer>,
    /// uma gravação, limpeza ou consulta por vez (no Windows não se troca um arquivo que está aberto)
    disco: Mutex<()>,
    ativa: AtomicBool,
    dias: AtomicU32,
    max_mb: AtomicU32,
    /// eventos perdidos desde que o app abriu
    perdidos: AtomicU64,
}

fn travar<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn agora_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl Coletor {
    pub fn novo(pasta: PathBuf, versao: &str, maquina: &str, config: &Config) -> Self {
        let c = Coletor {
            pasta,
            versao: versao.into(),
            maquina: maquina.into(),
            buffer: Mutex::new(Buffer::novo(CABEM)),
            disco: Mutex::new(()),
            ativa: AtomicBool::new(true),
            dias: AtomicU32::new(30),
            max_mb: AtomicU32::new(200),
            perdidos: AtomicU64::new(0),
        };
        c.ajustar(config);
        c
    }

    fn ajustar(&self, config: &Config) {
        self.ativa.store(config.ativa, Relaxed);
        self.dias.store(config.dias.max(1), Relaxed);
        self.max_mb.store(config.max_mb.max(1), Relaxed);
    }

    /// Muda as preferências e já aplica a retenção.
    pub fn configurar(&self, config: &Config) {
        self.ajustar(config);
        self.limpar();
    }

    /// Põe o evento no buffer (nada de disco aqui). Desligada a coleta, não faz nada.
    pub fn registrar(&self, evento: Evento) {
        if self.ativa.load(Relaxed) {
            travar(&self.buffer).por(evento);
        }
    }

    /// Uma etapa que acabou agora e levou `durou`.
    pub fn etapa(&self, etapa: &str, durou: Duration, detalhe: Option<String>) {
        self.registrar(Evento::duracao(agora_ms(), etapa, durou.as_secs_f64() * 1000.0, detalhe));
    }

    /// Grava o que está no buffer. O que não der para gravar volta para ele (até o limite).
    pub fn despejar(&self) -> Result<(), String> {
        let _disco = travar(&self.disco);
        self.despejar_ja()
    }

    fn despejar_ja(&self) -> Result<(), String> {
        let (mut lote, perdidos) = travar(&self.buffer).tirar();
        if perdidos > 0 {
            self.perdidos.fetch_add(perdidos, Relaxed);
            lote.push(Evento::valor(agora_ms(), "telemetria.descartados", perdidos as f64));
        }
        if lote.is_empty() {
            return Ok(());
        }
        arquivos::gravar(&self.pasta, &self.versao, &self.maquina, lote).map_err(|(resto, erro)| {
            travar(&self.buffer).devolver(resto);
            erro
        })
    }

    /// Apaga os dias além do prazo (ou do tamanho). Vale mesmo com a coleta desligada.
    pub fn limpar(&self) {
        let _disco = travar(&self.disco);
        arquivos::limpar(&self.pasta, chrono::Local::now().date_naive(), self.dias.load(Relaxed), u64::from(self.max_mb.load(Relaxed)) * 1024 * 1024);
    }

    /// Grava o que falta e roda `f` sobre os arquivos, com o disco parado para os outros.
    fn ler<T>(&self, f: impl FnOnce(&std::path::Path) -> Result<T, String>) -> Result<T, String> {
        let _disco = travar(&self.disco);
        if let Err(e) = self.despejar_ja() {
            eprintln!("atelier: telemetria: {e}");
        }
        let r = f(&self.pasta);
        // devolve ao sistema o espaço alocado durante a consulta
        crate::sistema::devolver_memoria();
        r
    }

    pub fn geral(&self, filtro: &Filtro) -> Result<serde_json::Value, String> {
        let mut v = self.ler(|p| consulta::geral(p, filtro))?;
        let dias = arquivos::listar(&self.pasta);
        v["ativa"] = self.ativa.load(Relaxed).into();
        v["retencao_dias"] = self.dias.load(Relaxed).into();
        v["max_mb"] = self.max_mb.load(Relaxed).into();
        v["pasta"] = self.pasta.to_string_lossy().into_owned().into();
        v["bytes"] = dias.iter().map(|d| d.bytes).sum::<u64>().into();
        v["dias_gravados"] = dias.len().into();
        v["perdidos"] = self.perdidos.load(Relaxed).into();
        v["esta_maquina"] = self.maquina.clone().into();
        Ok(v)
    }

    pub fn serie(&self, filtro: &Filtro, etapa: &str, grao: &str) -> Result<serde_json::Value, String> {
        self.ler(|p| consulta::etapa(p, filtro, etapa, grao))
    }

    pub fn em_volta(&self, inicio: i64, duracao_ms: f64) -> Result<serde_json::Value, String> {
        self.ler(|p| consulta::caso(p, inicio, duracao_ms))
    }

    /// O laço da linha de execução própria: grava, mede memória e CPU, e uma vez por dia aplica a retenção.
    fn rodar(&self) {
        let mut amostrador = recursos::Amostrador::novo();
        let (mut gravou, mut amostrou) = (Instant::now(), None::<Instant>);
        let mut limpou = chrono::Local::now().date_naive();
        self.limpar();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if self.ativa.load(Relaxed) && amostrou.is_none_or(|t| t.elapsed() >= AMOSTRA_CADA) {
                amostrou = Some(Instant::now());
                for e in amostrador.amostra() {
                    self.registrar(e);
                }
            }
            let enchendo = travar(&self.buffer).len() >= CABEM / 2;
            if enchendo || gravou.elapsed() >= GRAVA_CADA {
                gravou = Instant::now();
                if let Err(e) = self.despejar() {
                    eprintln!("atelier: telemetria: {e}");
                }
                let hoje = chrono::Local::now().date_naive();
                if hoje != limpou {
                    limpou = hoje;
                    self.limpar();
                }
            }
        }
    }
}

// ---------- o coletor do app ----------

static COLETOR: OnceLock<Arc<Coletor>> = OnceLock::new();
static ABRIU: OnceLock<Instant> = OnceLock::new();

/// Liga a coleta deste processo (o app e o servidor sem janela; o MCP não liga). Chamar no começo: a hora da primeira
/// chamada é a partida do "abrir o app até pronto".
pub fn ligar(versao: &str) {
    ABRIU.get_or_init(Instant::now);
    let config = crate::workspace::carregar().preferencias.telemetria;
    let maquina = sysinfo::System::host_name().unwrap_or_else(|_| "?".into());
    let novo = Arc::new(Coletor::novo(crate::workspace::pasta_atelier().join("telemetria"), versao, &maquina, &config));
    if COLETOR.set(novo.clone()).is_ok() {
        if let Err(e) = std::thread::Builder::new().name("telemetria".into()).spawn(move || novo.rodar()) {
            eprintln!("atelier: telemetria: {e}");
        }
    }
}

pub(crate) fn coletor() -> Option<&'static Arc<Coletor>> {
    COLETOR.get()
}

/// Há quanto tempo o processo ligou a telemetria.
pub(crate) fn desde_a_abertura() -> Option<Duration> {
    ABRIU.get().map(Instant::elapsed)
}

/// Uma etapa que acabou agora (nada, se a telemetria não foi ligada neste processo).
pub fn registrar(etapa: &str, durou: Duration, detalhe: Option<String>) {
    if let Some(c) = coletor() {
        c.etapa(etapa, durou, detalhe);
    }
}

pub fn configurar(config: &Config) {
    if let Some(c) = coletor() {
        c.configurar(config);
    }
}

/// Grava o que está no buffer (ao sair do app).
pub fn despejar() {
    if let Some(c) = coletor() {
        if let Err(e) = c.despejar() {
            eprintln!("atelier: telemetria: {e}");
        }
    }
}

/// Anotador de consulta lenta do SQLite (ligado em `db::abrir`). O texto da consulta só entra resumido, sem valores.
pub fn consulta_sqlite(consulta: &str, durou: Duration) {
    if durou >= SQL_LENTA && coletor().is_some() {
        registrar("sqlite.lenta", durou, Some(sql::esqueleto(consulta)));
    }
}

#[cfg(test)]
mod testes;
