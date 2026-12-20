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

/// Os endereços levam o nome da bancada, que vem da configuração: os testes não leem a do Paulo.
#[cfg(test)]
fn sem_a_casa_do_paulo() {
    static UMA_VEZ: std::sync::Once = std::sync::Once::new();
    UMA_VEZ.call_once(|| unsafe { std::env::set_var("ATELIER_HOME", std::env::temp_dir().join("atelier-teste-sem-casa")) });
}
