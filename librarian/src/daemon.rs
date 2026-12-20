//! Supervisor do Librarian: descobre os donos pareados (`membro.json`), abre um listener por
//! dono, escreve o pulso de saúde e encerra limpo (fecha o WAL) em `SIGTERM`/`SIGINT`.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use atelier_core::rede::{ErroRede, ResRede};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::armazenamento::{ArmazenamentoLibrarian, TTL_PARCIAL_SEGS};
use crate::config::ConfigLibrarian;
use crate::escalonador::EscalonadorIo;
use crate::identidade::{IdentidadeLibrarian, Membro, gravar_privado};
use crate::registrar;
use crate::servidor::{ListenerAtivo, ServidorLibrarian};

/// Arquivo de pulso dentro do volume.
pub const ARQUIVO_PULSO: &str = ".pulso";
const INTERVALO_DESCOBERTA: Duration = Duration::from_secs(5);
const INTERVALO_LIMPEZA_PARCIAIS: Duration = Duration::from_secs(600);
const PULSO_MAXIMO_SEGS: i64 = 60;

#[derive(Serialize, Deserialize, Debug)]
struct Pulso {
    em: i64,
    pid: u32,
    enderecos: Vec<String>,
}

fn agora_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn escrever_pulso(dados: &Path, enderecos: &[SocketAddr]) {
    let pulso = Pulso {
        em: agora_unix(),
        pid: std::process::id(),
        enderecos: enderecos.iter().map(ToString::to_string).collect(),
    };
    if let Ok(json) = serde_json::to_vec(&pulso) {
        let _ = gravar_privado(&dados.join(ARQUIVO_PULSO), &json);
    }
}

/// Healthcheck leve: o pulso é recente e cada listener aceita conexão TCP.
/// (Sem mTLS: não precisa de chave nem deixa rastro no log do dono.)
pub fn saude(dados: &Path) -> ResRede<()> {
    let texto = std::fs::read_to_string(dados.join(ARQUIVO_PULSO))
        .map_err(|e| ErroRede::Io(format!("sem pulso em '{}': {e}", dados.display())))?;
    let pulso: Pulso = serde_json::from_str(&texto)
        .map_err(|e| ErroRede::FormatoInvalido(format!("pulso corrompido: {e}")))?;
    let idade = agora_unix() - pulso.em;
    if idade > PULSO_MAXIMO_SEGS {
        return Err(ErroRede::Timeout(format!("pulso parado há {idade}s")));
    }
    for endereco in &pulso.enderecos {
        let mut addr: SocketAddr = endereco
            .parse()
            .map_err(|_| ErroRede::FormatoInvalido(format!("endereço de pulso inválido: {endereco}")))?;
        if addr.ip().is_unspecified() {
            addr.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
        TcpStream::connect_timeout(&addr, Duration::from_secs(2))
            .map_err(|e| ErroRede::Transporte(format!("listener {addr} não responde: {e}")))?;
    }
    Ok(())
}

/// Executa o daemon até receber `SIGTERM`/`SIGINT`.
pub async fn executar(config: ConfigLibrarian) -> ResRede<()> {
    let (tx, rx) = watch::channel(false);
    let sinal = tokio::spawn(async move {
        aguardar_sinal().await;
        registrar("info", "sinal de encerramento recebido; desligando");
        let _ = tx.send(true);
    });
    let resultado = executar_ate(config, rx).await;
    sinal.abort();
    resultado
}

#[cfg(unix)]
async fn aguardar_sinal() {
    use tokio::signal::unix::{SignalKind, signal};
    let term = signal(SignalKind::terminate());
    let int = signal(SignalKind::interrupt());
    match (term, int) {
        (Ok(mut t), Ok(mut i)) => {
            tokio::select! {
                _ = t.recv() => {}
                _ = i.recv() => {}
            }
        }
        (Ok(mut t), Err(e)) => {
            registrar(
                "erro",
                &format!("falha ao registrar SIGINT ({e}); seguindo com SIGTERM e ctrl_c"),
            );
            tokio::select! {
                _ = t.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        (Err(e), Ok(mut i)) => {
            registrar(
                "erro",
                &format!("falha ao registrar SIGTERM ({e}); seguindo com SIGINT"),
            );
            let _ = i.recv().await;
        }
        (Err(e1), Err(e2)) => {
            registrar(
                "erro",
                &format!("falha ao registrar SIGTERM ({e1}) e SIGINT ({e2}); tentando ctrl_c"),
            );
            if let Err(e3) = tokio::signal::ctrl_c().await {
                registrar("erro", &format!("falha ao aguardar ctrl_c ({e3}); encerrando daemon"));
            }
        }
    }
}

#[cfg(not(unix))]
async fn aguardar_sinal() {
    if let Err(e) = tokio::signal::ctrl_c().await {
        registrar("erro", &format!("falha ao aguardar ctrl_c ({e}); encerrando daemon"));
    }
}

/// Núcleo do daemon (testável): roda até `desligar` virar `true`.
pub async fn executar_ate(config: ConfigLibrarian, mut desligar: watch::Receiver<bool>) -> ResRede<()> {
    config.validar_valores()?;
    config.preparar_dados()?;
    let identidade = Arc::new(IdentidadeLibrarian::carregar_ou_criar(&config.dados, &config.nome)?);
    let permitidos = config
        .multiusuario
        .then(|| config.donos.iter().map(|d| d.id.clone()).collect());
    let armazenamento = Arc::new(ArmazenamentoLibrarian::abrir_com_cota(
        &config.dados,
        permitidos,
        config.cota_bytes_por_dono,
    )?);
    let escalonador = EscalonadorIo::novo(config.total_slots);
    registrar(
        "info",
        &format!(
            "librarian {} iniciado: dispositivo {} · {} slots ({} reservados ao Servir)",
            crate::VERSAO,
            identidade.device_id(),
            escalonador.total_slots(),
            escalonador.slots_reservados_servir()
        ),
    );
    let servidor = ServidorLibrarian::novo(Arc::clone(&armazenamento), escalonador, identidade);

    let mut ativos: HashMap<String, ListenerAtivo> = HashMap::new();
    let mut avisou_espera = false;
    let mut ultima_limpeza = Instant::now();
    loop {
        if ultima_limpeza.elapsed() >= INTERVALO_LIMPEZA_PARCIAIS {
            let removidos = armazenamento.limpar_parciais_expirados_todos(Duration::from_secs(TTL_PARCIAL_SEGS));
            if removidos > 0 {
                registrar("info", &format!("limpeza periódica removeu {removidos} upload(s) .parcial expirado(s)"));
            }
            ultima_limpeza = Instant::now();
        }
        // Listener que morreu sai do mapa e é reaberto na próxima volta.
        ativos.retain(|dono, l| {
            let vivo = !l.terminou();
            if !vivo {
                registrar("erro", &format!("listener do dono {dono} terminou; será reaberto"));
            }
            vivo
        });
        for dono_id in Membro::listar(&config.dados) {
            if ativos.contains_key(&dono_id) {
                continue;
            }
            if !config.dono_permitido(&dono_id) {
                continue;
            }
            if !config.multiusuario && !ativos.is_empty() {
                registrar("erro", &format!("modo de um dono só: ignorando dono extra {dono_id} (ative o multiusuário)"));
                continue;
            }
            let porta = if config.multiusuario {
                config.donos.iter().find(|d| d.id == dono_id).map(|d| d.porta).unwrap_or(config.porta)
            } else {
                config.porta
            };
            let membro = match Membro::carregar(&config.dados, &dono_id) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(e) => {
                    registrar("erro", &format!("membro do dono {dono_id} ilegível: {e}"));
                    continue;
                }
            };
            match servidor
                .iniciar_locatario(membro, SocketAddr::new(config.bind, porta), desligar.clone())
                .await
            {
                Ok(listener) => {
                    registrar("info", &format!("dono {dono_id} servido em {}", listener.endereco));
                    ativos.insert(dono_id, listener);
                }
                Err(e) => registrar("erro", &format!("não foi possível abrir o dono {dono_id} na porta {porta}: {e}")),
            }
        }
        if ativos.is_empty() && !avisou_espera {
            registrar(
                "info",
                "aguardando pareamento: rode `atelier-librarian parear --endereco <ip:porta> --codigo <código>`",
            );
            avisou_espera = true;
        }
        let enderecos: Vec<SocketAddr> = ativos.values().map(|l| l.endereco).collect();
        escrever_pulso(&config.dados, &enderecos);

        tokio::select! {
            _ = desligar.changed() => {
                if *desligar.borrow() { break; }
            }
            _ = tokio::time::sleep(INTERVALO_DESCOBERTA) => {}
        }
    }

    // Encerramento limpo: espera as sessões, depois fecha o WAL de cada dono.
    for (_, listener) in ativos.drain() {
        listener.aguardar().await;
    }
    armazenamento.fechar();
    let _ = std::fs::remove_file(config.dados.join(ARQUIVO_PULSO));
    registrar("info", "librarian encerrado (WAL fechado)");
    Ok(())
}
