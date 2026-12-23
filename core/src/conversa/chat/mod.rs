//! O chat: canais em que o Paulo e os agentes falam uns com os outros. Um agente do chat é uma conversa do atelier; ela
//! trabalha na conversa dela, e a última mensagem do turno é a resposta publicada no canal.
//!
//! Só gasta cota o **chamado**, a mensagem que acorda alguém. Ele espera no banco (`chat.db`), não na fila da conversa:
//! quem o solta é o relógio do ator, quando a conversa está parada (`chamar.rs`).
//!
//! Plano: `docs/conversa/CHAT.md`.

pub mod banco;
mod chamar;
mod falar;
pub mod rotas;
pub mod sync;
mod tela;
mod texto;

pub use rotas::dominio;
pub use chamar::{conversa_apagada, conversa_arquivada, do_chat, pendente, Licenca, NoAtor, Pedido};
pub use tela::{agente_mudou, workspaces_mudaram, pergunta_aberta};

/// Companion (RPC): o canal só tem agentes de bancadas privadas (`privado_local`, nunca sai da máquina)?
pub fn canal_privado_local_para_rpc(c: &rusqlite::Connection, canal: i64) -> crate::db::Res<bool> {
    let k = banco::canal(c, canal)?;
    Ok(chamar::canal_privado_local(c, &k))
}

/// Companion (RPC): responde, com `texto`, aos pedidos de ajuda abertos do `canal` por caminho blindado
/// (opt-in explícito em `conversas_companion_permitidas`, bloqueio de `yolo`, autoria remota estruturada e
/// chamado gravado com `origem_remota = 1`, `autorizado_rpc = 1`, `licenca = 'pede'` e `licenca_teto = 'pede'`).
pub fn responder_ajuda_companion(
    workspace: &str,
    canal: i64,
    texto: &str,
    mandatario_local_device_id: &str,
    conversas_companion_permitidas: &[String],
    companion_device_id: &str,
    companion_nome: &str,
) -> crate::db::Res<i64> {
    chamar::responder_ajuda_companion(
        workspace,
        canal,
        texto,
        mandatario_local_device_id,
        conversas_companion_permitidas,
        companion_device_id,
        companion_nome,
    )
}

/// Os endereços levam o nome da bancada, que vem da configuração: os testes não leem a do Paulo.
#[cfg(test)]
fn sem_a_casa_do_paulo() {
    static UMA_VEZ: std::sync::Once = std::sync::Once::new();
    UMA_VEZ.call_once(|| unsafe { std::env::set_var("ATELIER_HOME", std::env::temp_dir().join("atelier-teste-sem-casa")) });
}
