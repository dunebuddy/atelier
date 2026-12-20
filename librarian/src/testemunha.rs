//! Testemunha de vigência (§3.2): o Librarian com vigência ativa assina a renovação do
//! atestado de um `par` ou `companion`.
//!
//! Regras (as mesmas de `rede/vigencia.rs`, que faz a verificação final):
//! - nunca testemunha a si mesmo nem outro `librarian`;
//! - nunca testemunha dispositivo revogado, suspenso, aposentado ou ausente do log;
//! - só testemunha o que o próprio alvo já assinou (o pedido traz a assinatura do dispositivo);
//! - só testemunha com a **própria** vigência válida.

use atelier_core::rede::log_dispositivos::EstadoConfianca;
use atelier_core::rede::semente::verificar_assinatura_ed25519;
use atelier_core::rede::vigencia::{assinar_atestado, verificar_atestado};
use atelier_core::rede::{AtestadoVigencia, ErroRede, PapelDispositivo, ResRede};
use ed25519_dalek::SigningKey;

/// Assina a renovação `pedido` (já assinado pelo próprio alvo) e devolve o atestado com duas
/// assinaturas (alvo + Librarian). `solicitante_pub` é a chave do dispositivo autenticado na
/// sessão (uma sessão só pode testemunhar o próprio dispositivo). `agora_secs` é o relógio do
/// Librarian (unix, segundos).
pub fn testemunhar_renovacao(
    estado: &EstadoConfianca,
    dono_id: &str,
    atestado_proprio: &AtestadoVigencia,
    chave_librarian: &SigningKey,
    solicitante_pub: &[u8; 32],
    pedido: &AtestadoVigencia,
    agora_secs: i64,
) -> ResRede<AtestadoVigencia> {
    let librarian_pub = chave_librarian.verifying_key().to_bytes();

    // 0. A sessão só pode pedir testemunha para o próprio dispositivo conectado.
    if pedido.device_pub != *solicitante_pub {
        return Err(ErroRede::NaoAutorizado(
            "sessão só pode testemunhar o próprio dispositivo conectado".into(),
        ));
    }

    // 1. Nunca a si mesmo.
    if pedido.device_pub == librarian_pub {
        return Err(ErroRede::NaoAutorizado("o Librarian não testemunha a própria renovação".into()));
    }
    if pedido.dono_id != dono_id {
        return Err(ErroRede::VigenciaInvalida("pedido de outro dono_id".into()));
    }

    // 2. Nunca outro Librarian (nem papel inventado): o alvo precisa constar no log como par/companion.
    let alvo = estado
        .dispositivos
        .get(&pedido.device_pub)
        .ok_or_else(|| ErroRede::NaoAutorizado("dispositivo do pedido não consta no log assinado".into()))?;
    if alvo.papel == PapelDispositivo::Librarian || pedido.papel == PapelDispositivo::Librarian {
        return Err(ErroRede::NaoAutorizado(
            "Librarian não testemunha Librarian (apenas um admin ou a raiz)".into(),
        ));
    }

    // 3. A vigência do próprio Librarian precisa estar válida agora (e ele é um Librarian ativo).
    if atestado_proprio.device_pub != librarian_pub || atestado_proprio.papel != PapelDispositivo::Librarian {
        return Err(ErroRede::VigenciaInvalida("atestado próprio do Librarian inválido".into()));
    }
    verificar_atestado(atestado_proprio, estado, dono_id, &estado.raiz_pub, agora_secs).map_err(|e| {
        ErroRede::VigenciaInvalida(format!("vigência própria do Librarian não permite testemunhar: {e}"))
    })?;

    // 4. O pedido precisa trazer a assinatura do próprio alvo (nada de renovar à revelia).
    let assinatura_alvo = pedido
        .assinaturas
        .iter()
        .find(|s| s.assinante_pub == pedido.device_pub)
        .ok_or_else(|| ErroRede::AssinaturaInvalida("pedido sem a assinatura do próprio dispositivo".into()))?;
    let sig: [u8; 64] = assinatura_alvo
        .assinatura
        .as_slice()
        .try_into()
        .map_err(|_| ErroRede::AssinaturaInvalida("assinatura do alvo com tamanho inválido".into()))?;
    verificar_assinatura_ed25519(&pedido.device_pub, &pedido.bytes_para_assinar(), &sig)?;

    // 5. Assina e roda a verificação completa (revogado/suspenso/teto/relógio/cabeça do log/testemunha).
    let mut renovado = pedido.clone();
    renovado.assinaturas.retain(|s| s.assinante_pub == pedido.device_pub);
    assinar_atestado(&mut renovado, chave_librarian);
    verificar_atestado(&renovado, estado, dono_id, &estado.raiz_pub, agora_secs)?;
    Ok(renovado)
}
