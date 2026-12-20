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
pub use tela::{agente_mudou, bancadas_mudaram, pergunta_aberta};

/// Companion (RPC): o canal só tem agentes de bancadas privadas (`privado_local`, nunca sai da máquina)?
pub fn canal_privado_local_para_rpc(c: &rusqlite::Connection, canal: i64) -> crate::db::Res<bool> {
    let k = banco::canal(c, canal)?;
    Ok(chamar::canal_privado_local(c, &k))
}

/// Companion (RPC): responde, com `texto`, aos pedidos de ajuda abertos do `canal`, como o Paulo na tela. Sem `para`:
/// a resposta só acorda quem pediu a ajuda, nunca chama ninguém por @, e a licença de ninguém muda (nada de `yolo`).
pub fn responder_ajudas_para_rpc(bancada: &str, canal: i64, texto: &str) -> crate::db::Res<i64> {
    chamar::falar(bancada, canal, texto, &[], false, None)
}

/// Os endereços levam o nome da bancada, que vem da configuração: os testes não leem a do Paulo.
#[cfg(test)]
fn sem_a_casa_do_paulo() {
    static UMA_VEZ: std::sync::Once = std::sync::Once::new();
    UMA_VEZ.call_once(|| unsafe { std::env::set_var("ATELIER_HOME", std::env::temp_dir().join("atelier-teste-sem-casa")) });
}
