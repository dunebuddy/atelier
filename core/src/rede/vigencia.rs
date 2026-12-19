//! Atestado de vigência operacional autorrenovável, separado do certificado TLS (§3.2).
//!
//! O certificado TLS autentica apenas a chave do dispositivo (sem `notAfter` bloqueando o
//! handshake). A vigência operacional trafega num `AtestadoVigencia` assinado em Ed25519
//! com teto rígido por papel (`180d` para `par`/`librarian`, `90d` para `companion`),
//! renovação silenciosa após 7 dias com testemunha diferente, regra estrita de modo solo
//! e anulação imediata quando o dispositivo ou qualquer testemunha é revogado/suspenso.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use super::log_dispositivos::EstadoConfianca;
use super::tipos::{
    AssinaturaAtestado, AtestadoVigencia, CabecaLog, ErroRede, EstadoDispositivo,
    PapelDispositivo, ResRede,
};
use super::{JANELA_RENOVACAO_SEGS, TOLERANCIA_RELOGIO_SEGS};

/// Cria o atestado inicial de vigência de um dispositivo, respeitando estritamente o teto do
/// papel (`180d` para `par`/`librarian`, `90d` para `companion`), já assinado pelo próprio
/// dispositivo e pelo delegador (`admin` ou `raiz_pub`).
pub fn criar_atestado_inicial(
    dono_id: impl Into<String>,
    papel: PapelDispositivo,
    capacidades: Vec<String>,
    cabeca_log: CabecaLog,
    agora_secs: i64,
    chave_dispositivo: &SigningKey,
    chave_delegador: &SigningKey,
) -> ResRede<AtestadoVigencia> {
    if !papel.pode_ser_admin() && capacidades.iter().any(|c| c == "admin") {
        return Err(ErroRede::NaoAutorizado(format!(
            "papel '{}' não pode deter capacidade 'admin'",
            papel.as_str()
        )));
    }

    let device_pub = chave_dispositivo.verifying_key().to_bytes();
    let expira_em = agora_secs
        .checked_add(papel.teto_vigencia_segs())
        .ok_or_else(|| ErroRede::Invalido("overflow ao calcular expira_em".into()))?;

    let mut atestado = AtestadoVigencia {
        device_pub,
        dono_id: dono_id.into(),
        papel,
        capacidades,
        emitido_em: agora_secs,
        expira_em,
        cabeca_log,
        assinaturas: Vec::new(),
    };

    assinar_atestado(&mut atestado, chave_dispositivo);
    assinar_atestado(&mut atestado, chave_delegador);
    Ok(atestado)
}

/// Cria um atestado de renovação assinado inicialmente apenas pelo próprio dispositivo
/// (pronto para receber a assinatura da testemunha via [`assinar_atestado`], ou para uso
/// direto em modo solo quando permitido pelo [`EstadoConfianca`]).
pub fn criar_atestado_renovacao(
    dono_id: impl Into<String>,
    papel: PapelDispositivo,
    capacidades: Vec<String>,
    cabeca_log: CabecaLog,
    agora_secs: i64,
    chave_dispositivo: &SigningKey,
) -> ResRede<AtestadoVigencia> {
    if !papel.pode_ser_admin() && capacidades.iter().any(|c| c == "admin") {
        return Err(ErroRede::NaoAutorizado(format!(
            "papel '{}' não pode deter capacidade 'admin'",
            papel.as_str()
        )));
    }

    let device_pub = chave_dispositivo.verifying_key().to_bytes();
    let expira_em = agora_secs
        .checked_add(papel.teto_vigencia_segs())
        .ok_or_else(|| ErroRede::Invalido("overflow ao calcular expira_em".into()))?;

    let mut atestado = AtestadoVigencia {
        device_pub,
        dono_id: dono_id.into(),
        papel,
        capacidades,
        emitido_em: agora_secs,
        expira_em,
        cabeca_log,
        assinaturas: Vec::new(),
    };

    assinar_atestado(&mut atestado, chave_dispositivo);
    Ok(atestado)
}

/// Retorna `true` se o atestado atual atingiu ou ultrapassou a janela de autorrenovação
/// silenciosa (`JANELA_RENOVACAO_SEGS` = 7 dias).
pub fn precisa_renovar(atestado: &AtestadoVigencia, agora_secs: i64) -> bool {
    agora_secs.saturating_sub(atestado.emitido_em) >= JANELA_RENOVACAO_SEGS
}

/// Adiciona uma assinatura Ed25519 ao atestado, evitando duplicata do mesmo `assinante_pub`.
pub fn assinar_atestado(atestado: &mut AtestadoVigencia, chave: &SigningKey) {
    let assinante_pub = chave.verifying_key().to_bytes();
    if atestado
        .assinaturas
        .iter()
        .any(|s| s.assinante_pub == assinante_pub)
    {
        return;
    }
    let bytes = atestado.bytes_para_assinar();
    let sig = chave.sign(&bytes);
    atestado.assinaturas.push(AssinaturaAtestado {
        assinante_pub,
        assinatura: sig.to_bytes().to_vec(),
    });
}

/// Verifica integralmente um `AtestadoVigencia` contra o [`EstadoConfianca`] derivado do log (§3.2):
///
/// 1. `dono_id` corresponde ao esperado;
/// 2. Dispositivo existe em `estado`, está `Ativo` e papel/capacidades conferem com o log;
/// 3. `emitido_em <= agora_secs + TOLERANCIA_RELOGIO_SEGS` (+5 min);
/// 4. `expira_em > agora_secs` e duração `<= papel.teto_vigencia_segs()` (`180d`/`90d`);
/// 5. Anti-rollback: `cabeca_log` não contradiz a cadeia conhecida;
/// 6. Todas as assinaturas Ed25519 são válidas e sem duplicatas;
/// 7. Anulação em cascata: qualquer assinatura cujo `assinante_pub` esteja `Revogado` ou
///    `Suspenso` invalida o atestado inteiro;
/// 8. Regra das 2 assinaturas vs. modo solo: exige assinatura do próprio `device_pub` +
///    testemunha diferente (`raiz_pub`, `admin` ativo ou `librarian` ativo; `companion` nunca
///    testemunha, `librarian` nunca testemunha a si mesmo nem outro `librarian`), aceitando
///    1 assinatura (só `device_pub`) exclusivamente se `estado.modo_solo_permitido(&device_pub) == true`.
///
/// Nota: esta função valida o atestado individualmente contra o [`EstadoConfianca`]. Para
/// exigir adicionalmente que a testemunha (não-raiz) possua um atestado vigente e não expirado
/// em `agora_secs` (A6), use [`verificar_atestado_com_testemunhas`].
pub fn verificar_atestado(
    atestado: &AtestadoVigencia,
    estado: &EstadoConfianca,
    dono_id_esperado: &str,
    raiz_pub: &[u8; 32],
    agora_secs: i64,
) -> ResRede<()> {
    // 1. Confere dono_id.
    if atestado.dono_id != dono_id_esperado {
        return Err(ErroRede::VigenciaInvalida(format!(
            "dono_id divergente no atestado: esperado '{dono_id_esperado}', recebido '{}'",
            atestado.dono_id
        )));
    }

    // 2. Dispositivo existe e está Ativo (nem Revogado, Aposentado nem Suspenso).
    if estado.revogados.contains(&atestado.device_pub) {
        return Err(ErroRede::DispositivoRevogado(
            "dispositivo do atestado está revogado".into(),
        ));
    }
    let reg = estado
        .dispositivos
        .get(&atestado.device_pub)
        .ok_or_else(|| {
            ErroRede::NaoAutorizado("dispositivo do atestado não consta no log assinado".into())
        })?;
    match reg.status {
        EstadoDispositivo::Ativo => {}
        EstadoDispositivo::Revogado => {
            return Err(ErroRede::DispositivoRevogado(
                "dispositivo do atestado está revogado".into(),
            ));
        }
        EstadoDispositivo::Aposentado => {
            return Err(ErroRede::VigenciaInvalida(
                "dispositivo do atestado está aposentado".into(),
            ));
        }
        EstadoDispositivo::Suspenso => {
            return Err(ErroRede::VigenciaInvalida(
                "dispositivo do atestado está suspenso por conflito no log".into(),
            ));
        }
    }
    if atestado.papel != reg.papel {
        return Err(ErroRede::VigenciaInvalida(format!(
            "papel no atestado ('{}') diverge do log ('{}')",
            atestado.papel.as_str(),
            reg.papel.as_str()
        )));
    }
    for cap in &atestado.capacidades {
        if !reg.capacidades.iter().any(|c| c == cap) {
            return Err(ErroRede::NaoAutorizado(format!(
                "capacidade '{cap}' no atestado não foi delegada no log"
            )));
        }
    }

    // 3. Tolerância de relógio (+5 min).
    if atestado.emitido_em > agora_secs.saturating_add(TOLERANCIA_RELOGIO_SEGS) {
        return Err(ErroRede::VigenciaInvalida(format!(
            "atestado emitido no futuro além da tolerância de {}s",
            TOLERANCIA_RELOGIO_SEGS
        )));
    }

    // 4. Expiração e teto de validade do papel.
    if atestado.expira_em <= agora_secs {
        return Err(ErroRede::VigenciaInvalida("atestado de vigência expirado".into()));
    }
    let duracao = atestado.expira_em.checked_sub(atestado.emitido_em).ok_or_else(|| {
        ErroRede::VigenciaInvalida("intervalo de validade inválido no atestado".into())
    })?;
    if duracao <= 0 {
        return Err(ErroRede::VigenciaInvalida(
            "expira_em deve ser posterior a emitido_em".into(),
        ));
    }
    let teto = atestado.papel.teto_vigencia_segs();
    if duracao > teto {
        return Err(ErroRede::VigenciaInvalida(format!(
            "validade do atestado ({duracao}s) excede o teto do papel '{}' ({teto}s)",
            atestado.papel.as_str()
        )));
    }

    // 5. Anti-rollback da cabeça do log.
    estado.verificar_cabeca_log(&atestado.cabeca_log)?;

    // 6. Verifica todas as assinaturas Ed25519 (sem lista vazia nem duplicatas).
    if atestado.assinaturas.is_empty() {
        return Err(ErroRede::AssinaturaInvalida(
            "atestado sem assinaturas".into(),
        ));
    }

    let mensagem = atestado.bytes_para_assinar();
    let mut assinantes_vistos: BTreeSet<[u8; 32]> = BTreeSet::new();
    let mut assinado_pelo_proprio = false;
    let mut tem_testemunha_valida = false;

    for sig_item in &atestado.assinaturas {
        if !assinantes_vistos.insert(sig_item.assinante_pub) {
            return Err(ErroRede::AssinaturaInvalida(
                "assinatura duplicada para o mesmo assinante_pub no atestado".into(),
            ));
        }

        verificar_assinatura_bytes(&sig_item.assinante_pub, &sig_item.assinatura, &mensagem)?;

        // 7. Anulação em cascata: testemunha revogada ou suspensa invalida o atestado inteiro.
        if sig_item.assinante_pub != *raiz_pub {
            if estado.revogados.contains(&sig_item.assinante_pub) {
                return Err(ErroRede::DispositivoRevogado(
                    "atestado anulado: assinante/testemunha foi revogado".into(),
                ));
            }
            if let Some(reg_ass) = estado.dispositivos.get(&sig_item.assinante_pub) {
                if reg_ass.status == EstadoDispositivo::Revogado {
                    return Err(ErroRede::DispositivoRevogado(
                        "atestado anulado: assinante/testemunha está revogado".into(),
                    ));
                }
                if reg_ass.status == EstadoDispositivo::Suspenso {
                    return Err(ErroRede::VigenciaInvalida(
                        "atestado anulado: assinante/testemunha está suspenso".into(),
                    ));
                }
            }
        }

        if sig_item.assinante_pub == atestado.device_pub {
            assinado_pelo_proprio = true;
        } else if eh_testemunha_valida(&sig_item.assinante_pub, atestado.papel, estado, raiz_pub) {
            tem_testemunha_valida = true;
        }
    }

    // 8. Regra das 2 assinaturas vs. modo solo.
    if !assinado_pelo_proprio {
        return Err(ErroRede::AssinaturaInvalida(
            "atestado deve conter assinatura do próprio dispositivo".into(),
        ));
    }

    if tem_testemunha_valida {
        return Ok(());
    }

    // Sem testemunha válida: só aceita com 1 assinatura (apenas o próprio dispositivo) em modo solo.
    if atestado.assinaturas.len() == 1 && estado.modo_solo_permitido(&atestado.device_pub) {
        return Ok(());
    }

    Err(ErroRede::VigenciaInvalida(
        "atestado exige assinatura de testemunha válida diferente (admin ativo, librarian ativo ou raiz), pois modo solo não está permitido".into(),
    ))
}

/// Verifica integralmente um `AtestadoVigencia` **e** exige vigência operacional ativa da
/// testemunha em `atestados_ativos` quando a testemunha não for `estado.raiz_pub` (A6).
///
/// Impede que um `admin` (ou `librarian`) roubado e offline há mais de 180 dias continue
/// testemunhando renovações ou delegando dispositivos "fantoche".
pub fn verificar_atestado_com_testemunhas(
    atestado: &AtestadoVigencia,
    estado: &EstadoConfianca,
    atestados_ativos: &HashMap<[u8; 32], AtestadoVigencia>,
    agora_unix: i64,
) -> ResRede<()> {
    if atestado.dono_id.trim().is_empty() {
        return Err(ErroRede::VigenciaInvalida(
            "atestado sem dono_id".into(),
        ));
    }

    // Valida todo o atestado principal contra o estado de confiança.
    verificar_atestado(
        atestado,
        estado,
        &atestado.dono_id,
        &estado.raiz_pub,
        agora_unix,
    )?;

    // Modo solo (apenas assinatura própria) não tem testemunha externa.
    if atestado.assinaturas.len() == 1 && estado.modo_solo_permitido(&atestado.device_pub) {
        return Ok(());
    }

    // Exige ao menos uma testemunha válida que seja a raiz offline OU possua atestado vigente
    // e válido em `agora_unix` em `atestados_ativos`.
    let mut ultimo_erro: Option<ErroRede> = None;
    for sig_item in &atestado.assinaturas {
        if sig_item.assinante_pub == atestado.device_pub {
            continue;
        }
        if !eh_testemunha_valida(
            &sig_item.assinante_pub,
            atestado.papel,
            estado,
            &estado.raiz_pub,
        ) {
            continue;
        }
        if sig_item.assinante_pub == estado.raiz_pub {
            return Ok(());
        }
        match atestados_ativos.get(&sig_item.assinante_pub) {
            Some(at_testemunha) if at_testemunha.device_pub == sig_item.assinante_pub => {
                match verificar_atestado(
                    at_testemunha,
                    estado,
                    &atestado.dono_id,
                    &estado.raiz_pub,
                    agora_unix,
                ) {
                    Ok(()) => return Ok(()),
                    Err(e) => ultimo_erro = Some(e),
                }
            }
            Some(_) => {
                ultimo_erro = Some(ErroRede::VigenciaInvalida(
                    "atestado da testemunha com device_pub divergente".into(),
                ));
            }
            None => {
                ultimo_erro = Some(ErroRede::VigenciaInvalida(
                    "testemunha não possui atestado de vigência ativo".into(),
                ));
            }
        }
    }

    Err(ultimo_erro.unwrap_or_else(|| {
        ErroRede::VigenciaInvalida(
            "nenhuma testemunha com atestado de vigência válido encontrada".into(),
        )
    }))
}

/// Implementa explicitamente a exceção da §3.2:
///
/// Um `admin` ativo aceita um atestado vencido **exclusivamente** para renovar um `librarian`
/// ou `companion` legítimo e não revogado — **nunca** outro `par` (que exige reautorização
/// com 1 clique + conferência SAS ou Chave de Recuperação após 180 dias offline).
pub fn pode_admin_renovar_vencido(
    admin_pub: &[u8; 32],
    atestado_vencido: &AtestadoVigencia,
    estado: &EstadoConfianca,
) -> bool {
    // Quem renova precisa ser um `par` `admin` ativo e diferente do dispositivo renovado.
    if !estado.eh_admin_ativo(admin_pub) || admin_pub == &atestado_vencido.device_pub {
        return false;
    }

    // Dispositivo alvo não pode estar revogado e precisa constar como Ativo no log.
    if estado.revogados.contains(&atestado_vencido.device_pub) {
        return false;
    }
    let Some(reg) = estado.dispositivos.get(&atestado_vencido.device_pub) else {
        return false;
    };
    if reg.status != EstadoDispositivo::Ativo {
        return false;
    }

    // Exceção vale EXCLUSIVAMENTE para `librarian` ou `companion` — NUNCA para `par`.
    let papel_permitido = matches!(
        reg.papel,
        PapelDispositivo::Librarian | PapelDispositivo::Companion
    );
    if !papel_permitido || atestado_vencido.papel != reg.papel {
        return false;
    }

    // Anti-rollback: o atestado vencido não pode contradizer a cadeia conhecida.
    if estado
        .verificar_cabeca_log(&atestado_vencido.cabeca_log)
        .is_err()
    {
        return false;
    }

    // Confirma que o atestado vencido realmente foi assinado pelo próprio dispositivo legítimo.
    let mensagem = atestado_vencido.bytes_para_assinar();
    let Some(sig_propria) = atestado_vencido
        .assinaturas
        .iter()
        .find(|s| s.assinante_pub == atestado_vencido.device_pub)
    else {
        return false;
    };

    verificar_assinatura_bytes(&sig_propria.assinante_pub, &sig_propria.assinatura, &mensagem)
        .is_ok()
}

fn eh_testemunha_valida(
    assinante_pub: &[u8; 32],
    papel_alvo: PapelDispositivo,
    estado: &EstadoConfianca,
    raiz_pub: &[u8; 32],
) -> bool {
    if assinante_pub == raiz_pub {
        return true;
    }
    estado.pode_ser_testemunha_para(assinante_pub, papel_alvo)
}

const CAPACIDADE_CACHE_ASSINATURAS_ATESTADO: usize = 512;

struct CacheAssinaturasAtestado {
    validas: HashSet<[u8; 32]>,
    ordem: VecDeque<[u8; 32]>,
}

fn cache_assinaturas_atestado() -> &'static Mutex<CacheAssinaturasAtestado> {
    static CACHE: OnceLock<Mutex<CacheAssinaturasAtestado>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(CacheAssinaturasAtestado {
            validas: HashSet::new(),
            ordem: VecDeque::new(),
        })
    })
}

fn verificar_assinatura_bytes(
    pub_bytes: &[u8; 32],
    sig_slice: &[u8],
    mensagem: &[u8],
) -> ResRede<()> {
    let sig_arr: [u8; 64] = sig_slice.try_into().map_err(|_| {
        ErroRede::AssinaturaInvalida(format!(
            "assinatura Ed25519 com tamanho inválido ({} bytes) no atestado",
            sig_slice.len()
        ))
    })?;

    let chave_cache = {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"atelier-atestado-ed25519-cache-v1\0");
        hasher.update(pub_bytes);
        hasher.update(&sig_arr);
        hasher.update(blake3::hash(mensagem).as_bytes());
        *hasher.finalize().as_bytes()
    };
    {
        let cache = cache_assinaturas_atestado()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.validas.contains(&chave_cache) {
            return Ok(());
        }
    }

    let vk = VerifyingKey::from_bytes(pub_bytes).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!("chave pública Ed25519 inválida no atestado: {e}"))
    })?;
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify_strict(mensagem, &sig).map_err(|e| {
        ErroRede::AssinaturaInvalida(format!("assinatura Ed25519 inválida no atestado: {e}"))
    })?;

    {
        let mut cache = cache_assinaturas_atestado()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.validas.insert(chave_cache) {
            if cache.ordem.len() >= CAPACIDADE_CACHE_ASSINATURAS_ATESTADO
                && let Some(antiga) = cache.ordem.pop_front()
            {
                cache.validas.remove(&antiga);
            }
            cache.ordem.push_back(chave_cache);
        }
    }

    Ok(())
}

#[cfg(test)]
mod testes {
    use std::collections::BTreeMap;

    use super::*;
    use crate::rede::log_dispositivos::{
        EventoLogDispositivos, PayloadAposentar, PayloadDelegar, PayloadRevogar,
        reconstruir_estado,
    };
    use crate::rede::tipos::EstadoWorker;
    use crate::rede::{TTL_VIGENCIA_COMPANION_SEGS, TTL_VIGENCIA_PAR_SEGS};

    const DONO: &str = "dono-paulo-01";
    const T0: i64 = 1_760_000_000;

    fn chave(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn payload(id: &str, nome: &str, papel: PapelDispositivo, caps: &[&str]) -> PayloadDelegar {
        PayloadDelegar {
            device_id: id.into(),
            x25519_pub: [blake3::hash(id.as_bytes()).as_bytes()[0]; 32],
            nome: nome.into(),
            papel,
            capacidades: caps.iter().map(|s| (*s).into()).collect(),
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: vec![],
            chaves_versao: BTreeMap::new(),
        }
    }

    #[test]
    fn renovacao_silenciosa_7d_duas_assinaturas_e_bloqueio_companion_e_auto_librarian() {
        let raiz = chave(40);
        let par_a = chave(41);
        let par_b = chave(42);
        let lib = chave(43);
        let comp = chave(44);

        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let lib_pub = lib.verifying_key().to_bytes();
        let comp_pub = comp.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload("b", "PC B", PapelDispositivo::Par, &["sync", "admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            lib_pub,
            &payload("lib", "NAS", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            comp_pub,
            &payload("comp", "Celular", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();

        let estado = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4]).unwrap();

        // Atestado inicial de A (assinado por A + raiz)
        let at_inicial = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            estado.cabeca_log,
            T0,
            &par_a,
            &raiz,
        )
        .unwrap();
        verificar_atestado(&at_inicial, &estado, DONO, &raiz_pub, T0 + 100).unwrap();

        // Antes de 7 dias não precisa renovar; aos 7 dias precisa renovar.
        assert!(!precisa_renovar(&at_inicial, T0 + JANELA_RENOVACAO_SEGS - 1));
        assert!(precisa_renovar(&at_inicial, T0 + JANELA_RENOVACAO_SEGS));

        let t_renov = T0 + JANELA_RENOVACAO_SEGS;

        // Renovação de A com testemunha = outro admin (B) -> OK!
        let mut at_par_admin = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            estado.cabeca_log,
            t_renov,
            &par_a,
        )
        .unwrap();
        assinar_atestado(&mut at_par_admin, &par_b);
        verificar_atestado(&at_par_admin, &estado, DONO, &raiz_pub, t_renov).unwrap();

        // Renovação de A com testemunha = librarian -> OK!
        let mut at_par_lib = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            estado.cabeca_log,
            t_renov,
            &par_a,
        )
        .unwrap();
        assinar_atestado(&mut at_par_lib, &lib);
        verificar_atestado(&at_par_lib, &estado, DONO, &raiz_pub, t_renov).unwrap();

        // Renovação de companion com testemunha = librarian -> OK!
        let mut at_comp_lib = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            estado.cabeca_log,
            t_renov,
            &comp,
        )
        .unwrap();
        assinar_atestado(&mut at_comp_lib, &lib);
        verificar_atestado(&at_comp_lib, &estado, DONO, &raiz_pub, t_renov).unwrap();

        // Librarian tentando testemunhar a si mesmo (1 assinatura) -> REJEITADO!
        let at_lib_solo = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Librarian,
            vec!["sync".into()],
            estado.cabeca_log,
            t_renov,
            &lib,
        )
        .unwrap();
        assert!(verificar_atestado(&at_lib_solo, &estado, DONO, &raiz_pub, t_renov).is_err());

        // Companion tentando atuar como testemunha de par A -> REJEITADO!
        let mut at_par_comp = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["sync".into(), "admin".into()],
            estado.cabeca_log,
            t_renov,
            &par_a,
        )
        .unwrap();
        assinar_atestado(&mut at_par_comp, &comp);
        assert!(verificar_atestado(&at_par_comp, &estado, DONO, &raiz_pub, t_renov).is_err());
    }

    #[test]
    fn modo_solo_em_verificacao_de_atestado() {
        let raiz = chave(50);
        let par_a = chave(51);
        let par_b = chave(52);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();

        // 1 admin solo -> renovação com 1 assinatura aceita
        let st1 = reconstruir_estado(&raiz_pub, &[e1.clone()]).unwrap();
        let at_solo = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            st1.cabeca_log,
            T0,
            &par_a,
        )
        .unwrap();
        verificar_atestado(&at_solo, &st1, DONO, &raiz_pub, T0).unwrap();

        // Com 2º admin B -> modo solo negado; se A revogar B (admin->admin), continua negado!
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3_rev_admin = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            b_pub,
            &PayloadRevogar {
                envelopes_hashes: vec![*blake3::hash(b"rot-vig-solo").as_bytes()],
                ..Default::default()
            },
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let st_rev_admin =
            reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3_rev_admin]).unwrap();
        let at_solo_bloqueado = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            st_rev_admin.cabeca_log,
            T0,
            &par_a,
        )
        .unwrap();
        assert!(
            verificar_atestado(&at_solo_bloqueado, &st_rev_admin, DONO, &raiz_pub, T0).is_err()
        );

        // Se B se aposentar voluntariamente -> modo solo permitido para A!
        let e3_apos = EventoLogDispositivos::criar_aposentar(
            3,
            e2.hash,
            &PayloadAposentar::default(),
            "2026-12-18T10:02:00Z",
            &par_b,
        )
        .unwrap();
        let st_apos = reconstruir_estado(&raiz_pub, &[e1, e2, e3_apos]).unwrap();
        let at_solo_apos = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            st_apos.cabeca_log,
            T0,
            &par_a,
        )
        .unwrap();
        verificar_atestado(&at_solo_apos, &st_apos, DONO, &raiz_pub, T0).unwrap();
    }

    #[test]
    fn expiracao_teto_relogio_anti_rollback_e_excecao_admin_renovando_vencido() {
        let raiz = chave(60);
        let par_a = chave(61);
        let par_b = chave(62);
        let lib = chave(63);
        let comp = chave(64);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let lib_pub = lib.verifying_key().to_bytes();
        let comp_pub = comp.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            lib_pub,
            &payload("lib", "NAS", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let e4 = EventoLogDispositivos::criar_delegar(
            4,
            e3.hash,
            comp_pub,
            &payload("comp", "Celular", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:03:00Z",
            &par_a,
        )
        .unwrap();
        let estado = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4]).unwrap();

        // Expiração > 180d para par B
        let at_b = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado.cabeca_log,
            T0,
            &par_b,
            &par_a,
        )
        .unwrap();
        assert!(
            verificar_atestado(
                &at_b,
                &estado,
                DONO,
                &raiz_pub,
                T0 + TTL_VIGENCIA_PAR_SEGS + 1
            )
            .is_err()
        );

        // Expiração > 90d para companion
        let at_comp = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            estado.cabeca_log,
            T0,
            &comp,
            &par_a,
        )
        .unwrap();
        assert!(
            verificar_atestado(
                &at_comp,
                &estado,
                DONO,
                &raiz_pub,
                T0 + TTL_VIGENCIA_COMPANION_SEGS + 1
            )
            .is_err()
        );

        // Validade acima do teto (90d + 1s para companion) -> rejeitado mesmo antes de expirar!
        let mut at_acima_teto = AtestadoVigencia {
            device_pub: comp_pub,
            dono_id: DONO.into(),
            papel: PapelDispositivo::Companion,
            capacidades: vec!["assinar".into()],
            emitido_em: T0,
            expira_em: T0 + TTL_VIGENCIA_COMPANION_SEGS + 1,
            cabeca_log: estado.cabeca_log,
            assinaturas: vec![],
        };
        assinar_atestado(&mut at_acima_teto, &comp);
        assinar_atestado(&mut at_acima_teto, &par_a);
        assert!(verificar_atestado(&at_acima_teto, &estado, DONO, &raiz_pub, T0).is_err());

        // emitido_em > agora + 5 min -> rejeitado!
        let at_futuro = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado.cabeca_log,
            T0 + TOLERANCIA_RELOGIO_SEGS + 1,
            &par_b,
            &par_a,
        )
        .unwrap();
        assert!(verificar_atestado(&at_futuro, &estado, DONO, &raiz_pub, T0).is_err());

        // Anti-rollback: cabeca_log com hash falso no seq=4 -> rejeitado!
        let at_rollback = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 4,
                hash: [0xAA; 32],
            },
            T0,
            &par_b,
            &par_a,
        )
        .unwrap();
        assert!(matches!(
            verificar_atestado(&at_rollback, &estado, DONO, &raiz_pub, T0),
            Err(ErroRede::ConflitoLog(_))
        ));

        // Exceção §3.2: admin A pode renovar librarian e companion vencidos, mas NUNCA par B vencido!
        let at_lib = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Librarian,
            vec!["sync".into()],
            estado.cabeca_log,
            T0,
            &lib,
            &par_a,
        )
        .unwrap();
        assert!(pode_admin_renovar_vencido(&a_pub, &at_lib, &estado));
        assert!(pode_admin_renovar_vencido(&a_pub, &at_comp, &estado));
        assert!(!pode_admin_renovar_vencido(&a_pub, &at_b, &estado));
    }

    #[test]
    fn anulacao_de_atestado_quando_testemunha_e_revogada() {
        let raiz = chave(70);
        let par_a = chave(71);
        let par_b = chave(72);
        let comp = chave(73);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();
        let comp_pub = comp.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        // Companion delegado por A (não depende de B na delegação!)
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            comp_pub,
            &payload("comp", "Celular", PapelDispositivo::Companion, &["assinar"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();

        let st_antes = reconstruir_estado(&raiz_pub, &[e1.clone(), e2.clone(), e3.clone()]).unwrap();

        // Companion renova usando B como testemunha -> válido antes da revogação de B.
        let mut at_comp = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            st_antes.cabeca_log,
            T0,
            &comp,
        )
        .unwrap();
        assinar_atestado(&mut at_comp, &par_b);
        verificar_atestado(&at_comp, &st_antes, DONO, &raiz_pub, T0 + 60).unwrap();

        // Agora A revoga B! Companion continua Ativo no log, mas o atestado testemunhado por B
        // é imediatamente anulado (mesmo muito antes de expira_em)!
        let e4 = EventoLogDispositivos::criar_revogar(
            4,
            e3.hash,
            b_pub,
            &PayloadRevogar {
                envelopes_hashes: vec![*blake3::hash(b"rot-vig-rev").as_bytes()],
                ..Default::default()
            },
            "2026-12-18T10:05:00Z",
            &par_a,
        )
        .unwrap();
        let st_depois = reconstruir_estado(&raiz_pub, &[e1, e2, e3, e4]).unwrap();

        assert_eq!(st_depois.dispositivos[&comp_pub].status, EstadoDispositivo::Ativo);
        assert!(matches!(
            verificar_atestado(&at_comp, &st_depois, DONO, &raiz_pub, T0 + 120),
            Err(ErroRede::DispositivoRevogado(_))
        ));
        assert!(st_depois.sinal_atencao_atestado(&at_comp).is_some());
    }

    #[test]
    fn librarian_nao_testemunha_outro_librarian_mas_admin_pode() {
        let raiz = chave(90);
        let par_a = chave(91);
        let lib1 = chave(92);
        let lib2 = chave(93);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let lib1_pub = lib1.verifying_key().to_bytes();
        let lib2_pub = lib2.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            lib1_pub,
            &payload("lib1", "NAS 1", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            lib2_pub,
            &payload("lib2", "NAS 2", PapelDispositivo::Librarian, &["sync"]),
            "2026-12-18T10:02:00Z",
            &par_a,
        )
        .unwrap();
        let estado = reconstruir_estado(&raiz_pub, &[e1, e2, e3]).unwrap();

        // Lib1 testemunhando Lib2 -> REJEITADO!
        let mut at_lib2_por_lib1 = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Librarian,
            vec!["sync".into()],
            estado.cabeca_log,
            T0,
            &lib2,
        )
        .unwrap();
        assinar_atestado(&mut at_lib2_por_lib1, &lib1);
        assert!(matches!(
            verificar_atestado(&at_lib2_por_lib1, &estado, DONO, &raiz_pub, T0 + 10),
            Err(ErroRede::VigenciaInvalida(_))
        ));

        // Admin A testemunhando Lib2 -> ACEITO!
        let mut at_lib2_por_admin = criar_atestado_renovacao(
            DONO,
            PapelDispositivo::Librarian,
            vec!["sync".into()],
            estado.cabeca_log,
            T0,
            &lib2,
        )
        .unwrap();
        assinar_atestado(&mut at_lib2_por_admin, &par_a);
        verificar_atestado(&at_lib2_por_admin, &estado, DONO, &raiz_pub, T0 + 10).unwrap();
    }

    #[test]
    fn a6_verificar_atestado_com_testemunhas_exige_vigencia_ativa_da_testemunha() {
        let raiz = chave(95);
        let par_a = chave(96);
        let par_b = chave(97);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let a_pub = par_a.verifying_key().to_bytes();
        let b_pub = par_b.verifying_key().to_bytes();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload("a", "PC A", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload("b", "PC B", PapelDispositivo::Par, &["admin"]),
            "2026-12-18T10:01:00Z",
            &par_a,
        )
        .unwrap();
        let estado = reconstruir_estado(&raiz_pub, &[e1, e2]).unwrap();

        // Atestado de A emitido em T0 (expira em T0 + 180d)
        let at_a = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado.cabeca_log,
            T0,
            &par_a,
            &raiz,
        )
        .unwrap();

        // Atestado de B testemunhado por A, emitido 10 dias depois de T0
        let t_b = T0 + 10 * 86_400;
        let at_b = criar_atestado_inicial(
            DONO,
            PapelDispositivo::Par,
            vec!["admin".into()],
            estado.cabeca_log,
            t_b,
            &par_b,
            &par_a,
        )
        .unwrap();

        // (a) Testemunha A ausente em `atestados_ativos` -> REJEITADO!
        let vazio: HashMap<[u8; 32], AtestadoVigencia> = HashMap::new();
        assert!(matches!(
            verificar_atestado_com_testemunhas(&at_b, &estado, &vazio, t_b + 60),
            Err(ErroRede::VigenciaInvalida(_))
        ));

        // Raiz como testemunha (at_a) dispensa entrada em `atestados_ativos` -> ACEITO!
        verificar_atestado_com_testemunhas(&at_a, &estado, &vazio, T0 + 60).unwrap();

        // (c) Testemunha A com atestado válido em `t_b + 60` -> ACEITO!
        let mut ativos = HashMap::new();
        ativos.insert(a_pub, at_a);
        verificar_atestado_com_testemunhas(&at_b, &estado, &ativos, t_b + 60).unwrap();

        // (a) Quando o atestado de A já expirou (> T0 + 180d), mas o de B ainda não (T0 + 180d + 1 < t_b + 180d):
        // rejeitado porque a testemunha A não está mais vigente!
        let t_a_expirado = T0 + TTL_VIGENCIA_PAR_SEGS + 1;
        assert!(at_b.expira_em > t_a_expirado);
        assert!(matches!(
            verificar_atestado_com_testemunhas(&at_b, &estado, &ativos, t_a_expirado),
            Err(ErroRede::VigenciaInvalida(_))
        ));
    }
}
