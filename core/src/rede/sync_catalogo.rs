//! Sincronização P1 completa de `catalogo_dono` (v0.5.0, §§3.2, 5.1 e 5.5):
//!
//! - Carência de `K_catalogo` na rotação de chaves (`escolher_chave_catalogo_envio`), evitando a
//!   armadilha de bootstrap quando um par reconecta após revogação usando `K_rede` em carência;
//! - Montagem filtrada de [`PayloadCatalogoSync`] com delta vs. cadeia completa, atestados válidos
//!   não anulados, envelopes restritos ao destinatário e isolamento estrito de papel (`Companion`
//!   e `Librarian` **nunca** recebem `TipoChave::CofreSync`);
//! - Aplicação segura de [`PayloadCatalogoSync`] com `mesclar_cadeias` + `reaplicar_log_completo`,
//!   validação de atestados com testemunhas em ponto fixo (A6), envelopes verificados contra
//!   `hashes_envelopes_vigentes` (anti-rollback §3.2), LWW de `@nick` e merge LWW de bancadas;
//! - Conciliação determinística de bancadas da rede com `config.toml` sem jamais fazer merge cego
//!   com bancadas locais pré-existentes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::workspace::{self, Config};
use crate::sync::identidade::DeviceLocal;

use super::catalogo::{CatalogoDono, ConflitoWorkspaceRegistro, PreferenciaGlobalSync};
use super::chaveiro::AnelChavesRede;
use super::cripto::{ChaveSimetrica, abrir_envelope_chave};
use super::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PREFIXO_ESCOPO_CANAL, PayloadArbitrarRaiz,
    ResultadoMescla, TipoEventoLog, mesclar_cadeias, reconstruir_estado,
};
use super::protocolo_p1::{WorkspaceCatalogoSync, CanalCatalogoSync, PayloadCatalogoSync};
use super::tipos::{
    AtestadoVigencia, EnvelopeChave, ErroRede, EstadoDispositivo, PapelDispositivo, ResRede,
    TipoChave,
};
use super::vigencia::verificar_atestado_com_testemunhas;

/// Resultado detalhado da aplicação de um [`PayloadCatalogoSync`] recebido da rede.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoSyncCatalogo {
    pub log_avancou: bool,
    pub fork_detectado: bool,
    pub motivo_fork: Option<String>,
    pub dispositivos_derrubar: Vec<[u8; 32]>,
    pub nick_mudou: bool,
    pub anel_atualizado: bool,
    pub novas_workspaces: Vec<WorkspaceCatalogoSync>,
    pub workspaces_renomeados: Vec<WorkspaceCatalogoSync>,
    pub atestados_atualizados: usize,
    pub envelopes_abertos: usize,
    /// A1: Eventos locais (`Rotacionar` disjunto) que perderam o desempate e devem ser
    /// reassinados pelo nó local no topo da cadeia vencedora já aplicada.
    pub eventos_reaplicar_locais: Vec<EventoLogDispositivos>,
    /// A1: O nó local venceu um `RebaseDisjunto` contra o ramo remoto; deve reenviar
    /// sua cadeia vencedora ao par para que ele faça o rebase e convirja.
    pub rebase_disjunto_vencedor_local: bool,
    /// A1: Dispositivos revogados no ramo vencedor de um `RebaseDisjunto` (diretamente por
    /// `Revogar`/`ArbitrarRaiz` ou em cascata), exigindo rotação CSPRNG das chaves locais
    /// ao reassinar `eventos_reaplicar_locais`.
    pub revogados_no_ramo_vencedor: BTreeSet<[u8; 32]>,
    /// Preferências globais da allowlist que venceram o LWW e alteraram o estado local.
    pub preferencias_atualizadas: Vec<PreferenciaGlobalSync>,
}

/// Metadados de uma bancada criada localmente durante a conciliação com `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCriadoSync {
    pub workspace_id: String,
    pub nome: String,
    pub caminho: String,
}

/// Metadados de uma bancada local renomeada durante a conciliação com `config.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRenomeadoSync {
    pub workspace_id: String,
    pub nome_anterior: String,
    pub nome_novo: String,
    pub caminho: String,
}

/// Resultado da conciliação de `catalogo_bancadas` com o `config.toml` local.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResultadoConciliacaoWorkspaces {
    pub config_mudou: bool,
    pub workspaces_criados: Vec<WorkspaceCriadoSync>,
    pub workspaces_renomeados: Vec<WorkspaceRenomeadoSync>,
    pub conflitos_detectados: Vec<ConflitoWorkspaceRegistro>,
}

/// Escolhe a versão de `K_catalogo` usada para cifrar `CatalogoSyncResposta` com suporte
/// a recuperação de pares offline por múltiplas rotações e proteção anti-downgrade:
///
/// - Se `min_k_catalogo_confirmada > 0` e `versao_remota > 0 && versao_remota < min_k_catalogo_confirmada`,
///   rejeita com `ErroRede::NaoAutorizado` (anti-downgrade);
/// - Se `versao_remota` existir em `anel.k_catalogo` (e respeitar o piso confirmado), utiliza
///   `versao_remota` para que um par offline consiga decifrar a resposta e abrir os envelopes
///   X25519 da versão vigente;
/// - Caso contrário, utiliza sempre a versão vigente mais recente de `K_catalogo`.
pub fn escolher_chave_catalogo_envio_com_piso(
    anel: &AnelChavesRede,
    versao_remota: u32,
    min_k_catalogo_confirmada: u32,
) -> ResRede<(u32, ChaveSimetrica)> {
    if anel.k_catalogo.is_empty() {
        return Err(ErroRede::Cripto(
            "K_catalogo ausente no anel de chaves local".into(),
        ));
    }

    if min_k_catalogo_confirmada > 0
        && versao_remota > 0
        && versao_remota < min_k_catalogo_confirmada
    {
        return Err(ErroRede::NaoAutorizado(format!(
            "downgrade de K_catalogo recusado: solicitada v{versao_remota}, piso confirmado é v{min_k_catalogo_confirmada}"
        )));
    }

    if let Some(&k) = anel.k_catalogo.get(&versao_remota) {
        return Ok((versao_remota, ChaveSimetrica::de_bytes(k)));
    }

    let (&v_vig, &k_vig) = anel
        .k_catalogo
        .iter()
        .next_back()
        .ok_or_else(|| ErroRede::Cripto("K_catalogo ausente no anel de chaves local".into()))?;
    Ok((v_vig, ChaveSimetrica::de_bytes(k_vig)))
}

/// Variante sem piso confirmado (`min_k_catalogo_confirmada = 0`) de
/// [`escolher_chave_catalogo_envio_com_piso`].
pub fn escolher_chave_catalogo_envio(
    anel: &AnelChavesRede,
    versao_remota: u32,
) -> ResRede<(u32, ChaveSimetrica)> {
    escolher_chave_catalogo_envio_com_piso(anel, versao_remota, 0)
}

/// Monta um [`PayloadCatalogoSync`] filtrado para um destinatário específico, devolvendo também
/// o `seq_max_log` local para selagem em [`super::protocolo_p1::selar_catalogo_sync`].
///
/// Regras aplicadas:
/// - **Delta vs. cadeia completa:** se `ultimo_seq_log > 0` e `hash_cabeca_remota` coincidir com
///   o hash gravado naquele `seq` local, envia apenas o delta (`seq > ultimo_seq_log`); caso
///   contrário envia a cadeia completa para que `mesclar_cadeias` detecte eventuais forks;
/// - **Atestados:** inclui apenas atestados não anulados sem sinal de atenção;
/// - **Envelopes:** filtra estritamente para `destino_x25519_pub` e dentro dos hashes vigentes no
///   log assinado; **NUNCA** envia `TipoChave::CofreSync` para `Companion` ou `Librarian`, e para
///   `Companion` envia apenas `TipoChave::Bancada` cujo `escopo_id` esteja em `bancadas_autorizadas`;
/// - **Bancadas:** inclui `catalogo_bancadas` (filtrando para `Companion` apenas bancadas autorizadas);
/// - **Canais (`K_canal`):** `suporta_sync_chat = true` sempre; `canais` (versão do log assinado)
///   e envelopes `TipoChave::Canal` (validados contra o log) **somente** para `Par`.
pub fn montar_payload_catalogo_sync(
    catalogo: &CatalogoDono,
    ultimo_seq_log: i64,
    hash_cabeca_remota: Option<[u8; 32]>,
    papel_destinatario: PapelDispositivo,
    destino_x25519_pub: &[u8; 32],
    workspaces_autorizados: &[String],
) -> ResRede<(PayloadCatalogoSync, i64)> {
    let identidade = catalogo.obter_identidade()?.ok_or_else(|| {
        ErroRede::Invalido("identidade_rede não inicializada ao montar payload de catálogo".into())
    })?;
    let estado_atual = catalogo.reconstruir_estado_atual()?;
    let todos_eventos = catalogo.listar_log_dispositivos()?;
    let seq_max_log = todos_eventos.last().map(|e| e.seq).unwrap_or(0);

    let hash_bate = ultimo_seq_log > 0
        && hash_cabeca_remota.is_some_and(|h_rem| {
            todos_eventos
                .iter()
                .find(|e| e.seq == ultimo_seq_log)
                .is_some_and(|e| e.hash == h_rem)
        });

    let eventos_log: Vec<EventoLogDispositivos> = if hash_bate {
        todos_eventos
            .into_iter()
            .filter(|e| e.seq > ultimo_seq_log)
            .collect()
    } else {
        todos_eventos
    };

    let atestados: Vec<AtestadoVigencia> = catalogo
        .listar_atestados()?
        .into_iter()
        .filter(|r| {
            r.anulado_em.is_none() && estado_atual.sinal_atencao_atestado(&r.atestado).is_none()
        })
        .map(|r| r.atestado)
        .collect();

    // Multi-PC: um `Par` também recebe os envelopes vigentes selados para os demais dispositivos
    // ativos (cifrados para a X25519 de cada destinatário — só o destinatário consegue abri-los),
    // permitindo que qualquer `Par` resgate pares/companions offline caso o fundador esteja desligado
    // e que liberações de workspaces para Companions propaguem entre todos os PCs.
    let mut alvos_envelopes: Vec<[u8; 32]> = vec![*destino_x25519_pub];
    let destino_eh_par_ativo = papel_destinatario == PapelDispositivo::Par
        && estado_atual.dispositivos.values().any(|r| {
            r.x25519_pub == *destino_x25519_pub
                && r.papel == PapelDispositivo::Par
                && r.status == EstadoDispositivo::Ativo
                && !estado_atual.revogados.contains(&r.device_pub)
        });
    if destino_eh_par_ativo {
        for reg in estado_atual.dispositivos.values() {
            if reg.status == EstadoDispositivo::Ativo
                && !estado_atual.revogados.contains(&reg.device_pub)
                && reg.x25519_pub != *destino_x25519_pub
                && !alvos_envelopes.contains(&reg.x25519_pub)
            {
                alvos_envelopes.push(reg.x25519_pub);
            }
        }
    }
    let mut envelopes_brutos: Vec<EnvelopeChave> = Vec::new();
    for alvo in &alvos_envelopes {
        envelopes_brutos.extend(catalogo.listar_envelopes_para_destinatario(alvo)?);
    }
    let envelopes: Vec<EnvelopeChave> = envelopes_brutos
        .into_iter()
        .filter(|env| {
            if !estado_atual
                .hashes_envelopes_vigentes
                .contains(&env.hash_blake3)
            {
                return false;
            }
            if !envelope_permitido_para_papel(env, papel_destinatario, workspaces_autorizados) {
                return false;
            }
            // `K_canal`: só envelopes estritamente válidos contra o log assinado.
            !eh_envelope_de_canal(env)
                || validar_envelope_canal(env, &estado_atual, &identidade.r_pub).is_ok()
        })
        .collect();

    // Canais (`K_canal_vN`) vão EXCLUSIVAMENTE para `Par`. A versão vem sempre do log assinado;
    // `catalogo_canais` só contribui com `atualizado_em`.
    let canais: Vec<CanalCatalogoSync> = if papel_destinatario == PapelDispositivo::Par {
        let linhas: BTreeMap<String, i64> = catalogo
            .listar_canais_catalogo()?
            .into_iter()
            .map(|c| (c.canal_uuid, c.atualizado_em))
            .collect();
        estado_atual
            .chave_versao_vigente
            .iter()
            .filter_map(|(escopo, &versao)| {
                let uuid = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL)?;
                (!uuid.is_empty() && versao > 0).then(|| CanalCatalogoSync {
                    canal_uuid: uuid.to_string(),
                    chave_versao_vigente: versao,
                    atualizado_em: linhas.get(uuid).copied().unwrap_or(0),
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    let workspaces: Vec<WorkspaceCatalogoSync> = catalogo
        .obter_ou_listar_workspaces_sync()?
        .into_iter()
        .filter(|b| match papel_destinatario {
            PapelDispositivo::Companion => workspace_autorizado(&b.workspace_id, workspaces_autorizados),
            PapelDispositivo::Par | PapelDispositivo::Librarian => true,
        })
        .collect();

    let preferencias: Vec<PreferenciaGlobalSync> = if papel_destinatario == PapelDispositivo::Par {
        catalogo.listar_preferencias_globais()?
    } else {
        Vec::new()
    };

    let payload = PayloadCatalogoSync {
        dono_id: identidade.dono_id,
        raiz_pub: identidade.raiz_pub,
        r_pub: identidade.r_pub,
        nick: identidade.nick,
        nick_atualizado_em: identidade.nick_atualizado_em,
        tag: identidade.tag,
        eventos_log,
        atestados,
        envelopes,
        workspaces,
        preferencias,
        meus_enderecos: Vec::new(),
        meus_workspaces_ativos: Vec::new(),
        suporta_sync_chat: true,
        canais,
    };

    Ok((payload, seq_max_log))
}

/// Valida em memória (sem gravar nada no catálogo nem no chaveiro) se o log de dispositivos e os
/// atestados trazidos por um [`PayloadCatalogoSync`] revalidam `par_atestado` de `par_pub` numa
/// sessão `bootstrap_catalogo`, antes de aplicar preferências, workspaces, endereços ou envelopes.
pub fn validar_bootstrap_atestado_em_payload(
    catalogo: &CatalogoDono,
    payload: &PayloadCatalogoSync,
    par_pub: &[u8; 32],
    par_atestado: &AtestadoVigencia,
    agora_unix: i64,
) -> ResRede<()> {
    let identidade = catalogo.obter_identidade()?.ok_or_else(|| {
        ErroRede::NaoAutorizado("identidade ausente na revalidação pós-bootstrap".into())
    })?;
    if payload.dono_id != identidade.dono_id {
        return Err(ErroRede::ConflitoLog(format!(
            "dono_id imutável divergente no catálogo sync: esperado '{}', recebido '{}'",
            identidade.dono_id, payload.dono_id
        )));
    }
    if payload.raiz_pub != identidade.raiz_pub {
        return Err(ErroRede::ConflitoLog(
            "raiz_pub imutável divergente no catálogo sync".into(),
        ));
    }
    if payload.r_pub != identidade.r_pub {
        return Err(ErroRede::ConflitoLog(
            "r_pub imutável divergente no catálogo sync".into(),
        ));
    }
    if par_atestado.device_pub != *par_pub || par_atestado.dono_id != identidade.dono_id {
        return Err(ErroRede::DonoDivergente(
            "atestado do par diverge na revalidação pós-bootstrap".into(),
        ));
    }
    if catalogo.esta_suspenso(par_pub)? {
        return Err(ErroRede::DispositivoRevogado(
            "par suspenso detectado na revalidação pós-bootstrap".into(),
        ));
    }

    let estado_candidato = if !payload.eventos_log.is_empty() {
        let eventos_locais = catalogo.listar_log_dispositivos()?;
        let cadeia_remota = reconstruir_cadeia_remota(&eventos_locais, &payload.eventos_log)?;
        match mesclar_cadeias(&identidade.raiz_pub, &eventos_locais, &cadeia_remota)? {
            ResultadoMescla::Convergiu { estado, .. } => estado,
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora, ..
            } => reconstruir_estado(&identidade.raiz_pub, &cadeia_vencedora)?,
            ResultadoMescla::Conflito { motivo, .. } => {
                return Err(ErroRede::ConflitoLog(motivo));
            }
        }
    } else {
        catalogo.reconstruir_estado_atual()?
    };

    if estado_candidato.revogados.contains(par_pub)
        || estado_candidato
            .dispositivos
            .get(par_pub)
            .is_none_or(|r| r.status != EstadoDispositivo::Ativo)
    {
        return Err(ErroRede::DispositivoRevogado(
            "par revogado ou inativo detectado na revalidação pós-bootstrap".into(),
        ));
    }

    let persistidos = catalogo.listar_atestados()?;
    let mut atestados_ativos: HashMap<[u8; 32], AtestadoVigencia> = persistidos
        .iter()
        .filter(|r| r.anulado_em.is_none())
        .map(|r| (r.device_pub, r.atestado.clone()))
        .collect();
    let mut salvos_nao_anulados = atestados_ativos.clone();

    let mut pendentes: Vec<usize> = (0..payload.atestados.len()).collect();
    loop {
        let mut progresso = false;
        let mut proximos_pendentes = Vec::new();
        for idx in pendentes {
            let at = &payload.atestados[idx];
            if at.dono_id != identidade.dono_id {
                continue;
            }
            if let Some(salvo) = salvos_nao_anulados.get(&at.device_pub)
                && (salvo == at || at.emitido_em < salvo.emitido_em)
            {
                continue;
            }
            if verificar_atestado_com_testemunhas(
                at,
                &estado_candidato,
                &atestados_ativos,
                agora_unix,
            )
            .is_ok()
            {
                atestados_ativos.insert(at.device_pub, at.clone());
                salvos_nao_anulados.insert(at.device_pub, at.clone());
                progresso = true;
            } else {
                proximos_pendentes.push(idx);
            }
        }
        pendentes = proximos_pendentes;
        if !progresso || pendentes.is_empty() {
            break;
        }
    }

    verificar_atestado_com_testemunhas(
        par_atestado,
        &estado_candidato,
        &atestados_ativos,
        agora_unix,
    )
}

/// Pré-valida o log e os envelopes de um [`PayloadCatalogoSync`] **em memória** (sem mutar o
/// `catalogo`) e abre eventuais chaves novas em `anel`, permitindo ao chamador persistir o
/// chaveiro **antes** de comitar o catálogo no SQLite (Menor #6 — ordem chaveiro → catálogo).
///
/// Retorna `true` se o `anel` recebeu ao menos uma chave/versão nova.
pub fn preparar_chaves_payload_catalogo_sync(
    catalogo: &CatalogoDono,
    anel: &mut AnelChavesRede,
    payload: &PayloadCatalogoSync,
) -> ResRede<bool> {
    let identidade = catalogo.obter_identidade()?.ok_or_else(|| {
        ErroRede::Invalido("identidade_rede não inicializada ao preparar chaves de catálogo".into())
    })?;
    if payload.dono_id != identidade.dono_id {
        return Err(ErroRede::ConflitoLog(format!(
            "dono_id imutável divergente no catálogo sync: esperado '{}', recebido '{}'",
            identidade.dono_id, payload.dono_id
        )));
    }
    if payload.raiz_pub != identidade.raiz_pub {
        return Err(ErroRede::ConflitoLog(
            "raiz_pub imutável divergente no catálogo sync".into(),
        ));
    }
    if payload.r_pub != identidade.r_pub {
        return Err(ErroRede::ConflitoLog(
            "r_pub imutável divergente no catálogo sync".into(),
        ));
    }

    if payload.envelopes.is_empty() {
        return Ok(false);
    }

    let estado_futuro = if !payload.eventos_log.is_empty() {
        let eventos_locais = catalogo.listar_log_dispositivos()?;
        let cadeia_remota = reconstruir_cadeia_remota(&eventos_locais, &payload.eventos_log)?;
        match mesclar_cadeias(&identidade.raiz_pub, &eventos_locais, &cadeia_remota)? {
            ResultadoMescla::Convergiu { estado, .. } => estado,
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => {
                if eventos_reaplicar_locais.is_empty() {
                    // Nós vencemos o desempate: os envelopes do ramo perdedor ainda serão
                    // re-selados pelo par após ele fazer rebase.
                    return Ok(false);
                }
                reconstruir_estado(&identidade.raiz_pub, &cadeia_vencedora)?
            }
            ResultadoMescla::Conflito { .. } => return Ok(false),
        }
    } else {
        catalogo.reconstruir_estado_atual()?
    };

    let proprio_ed25519 = anel.device_ed25519_pub();
    let proprio_x25519 = anel.device_x25519_pub();
    let papel_local = estado_futuro
        .dispositivos
        .get(&proprio_ed25519)
        .map(|r| r.papel);

    for env in &payload.envelopes {
        let hash_calc = *blake3::hash(&env.ciphertext).as_bytes();
        if hash_calc != env.hash_blake3 {
            return Err(ErroRede::Cripto(format!(
                "hash BLAKE3 divergente no envelope '{}' v{}",
                env.escopo_id, env.chave_versao
            )));
        }
        if !estado_futuro
            .hashes_envelopes_vigentes
            .contains(&env.hash_blake3)
        {
            return Err(ErroRede::AssinaturaInvalida(format!(
                "envelope '{}' v{} rejeitado: hash não consta nos envelopes assinados do log",
                env.escopo_id, env.chave_versao
            )));
        }
        if eh_envelope_de_canal(env) {
            validar_envelope_canal(env, &estado_futuro, &identidade.r_pub)?;
        }
    }

    let mut abertos_para_nos: Vec<(&EnvelopeChave, [u8; 32])> = Vec::new();
    for env in &payload.envelopes {
        if env.destinatario_pub != proprio_x25519 {
            continue;
        }
        if env.tipo_chave == TipoChave::CofreSync && papel_local != Some(PapelDispositivo::Par) {
            return Err(ErroRede::NaoAutorizado(
                "envelope CofreSync rejeitado: dispositivo local não está autorizado como 'par'"
                    .into(),
            ));
        }
        if env.tipo_chave == TipoChave::Canal && papel_local != Some(PapelDispositivo::Par) {
            return Err(ErroRede::NaoAutorizado(
                "envelope Canal rejeitado: dispositivo local não está autorizado como 'par'".into(),
            ));
        }
        let chave = abrir_envelope_chave(&anel.device_x25519_priv, env)?;
        abertos_para_nos.push((env, *chave.as_bytes()));
    }

    let mut atualizou = false;
    for (env, bytes_chave) in abertos_para_nos {
        if inserir_chave_no_anel_preservando(anel, env, bytes_chave) {
            atualizou = true;
        }
    }
    Ok(atualizou)
}

/// Aplica um [`PayloadCatalogoSync`] recebido da rede sobre `catalogo` e `anel`.
///
/// **Atenção:** caso `resultado.anel_atualizado == true`, o chamador **DEVE** persistir o `anel`
/// atualizado no chaveiro nativo antes de prosseguir com novas conexões ou operações!
/// Para garantir estritamente a ordem chaveiro → catálogo, prefira chamar
/// [`preparar_chaves_payload_catalogo_sync`] e gravar no chaveiro antes desta função.
pub fn aplicar_payload_catalogo_sync(
    catalogo: &mut CatalogoDono,
    anel: &mut AnelChavesRede,
    payload: &PayloadCatalogoSync,
    papel_remetente: PapelDispositivo,
    agora_unix: i64,
) -> ResRede<ResultadoSyncCatalogo> {
    let identidade = catalogo.obter_identidade()?.ok_or_else(|| {
        ErroRede::Invalido("identidade_rede não inicializada ao aplicar payload de catálogo".into())
    })?;

    // 1. Valida imutabilidade de dono_id, raiz_pub e r_pub.
    if payload.dono_id != identidade.dono_id {
        return Err(ErroRede::ConflitoLog(format!(
            "dono_id imutável divergente no catálogo sync: esperado '{}', recebido '{}'",
            identidade.dono_id, payload.dono_id
        )));
    }
    if payload.raiz_pub != identidade.raiz_pub {
        return Err(ErroRede::ConflitoLog(
            "raiz_pub imutável divergente no catálogo sync".into(),
        ));
    }
    if payload.r_pub != identidade.r_pub {
        return Err(ErroRede::ConflitoLog(
            "r_pub imutável divergente no catálogo sync".into(),
        ));
    }

    let mut res = ResultadoSyncCatalogo::default();
    let estado_antes = catalogo.reconstruir_estado_atual()?;

    // 2. Mescla eventos do log via `mesclar_cadeias` + `reaplicar_log_completo`.
    if !payload.eventos_log.is_empty() {
        let eventos_locais = catalogo.listar_log_dispositivos()?;
        let cadeia_remota = reconstruir_cadeia_remota(&eventos_locais, &payload.eventos_log)?;

        match mesclar_cadeias(&identidade.raiz_pub, &eventos_locais, &cadeia_remota)? {
            ResultadoMescla::Convergiu { eventos, .. } => {
                let prefixo_comum = eventos_locais
                    .iter()
                    .zip(eventos.iter())
                    .take_while(|(a, b)| a.seq == b.seq && a.hash == b.hash)
                    .count();
                if eventos.len() != eventos_locais.len() || prefixo_comum < eventos_locais.len() {
                    catalogo.reaplicar_log_completo(&eventos, &[], agora_unix)?;
                    res.log_avancou = true;
                }
            }
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => {
                if eventos_reaplicar_locais.is_empty() {
                    // Ramo local venceu o desempate simétrico: mantemos nossa cadeia intacta
                    // e sinalizamos ao chamador para reenviar nossa cadeia vencedora ao par,
                    // que fará o rebase de seus `Rotacionar` disjuntos e reenviará de volta.
                    res.rebase_disjunto_vencedor_local = true;
                    return Ok(res);
                }
                let prefixo_comum = eventos_locais
                    .iter()
                    .zip(cadeia_vencedora.iter())
                    .take_while(|(a, b)| a.seq == b.seq && a.hash == b.hash)
                    .count();
                let mut revogados_vencedor = BTreeSet::new();
                for ev in &cadeia_vencedora[prefixo_comum..] {
                    match ev.tipo {
                        TipoEventoLog::Revogar => {
                            if let Some(alvo) = ev.alvo_pub {
                                revogados_vencedor.insert(alvo);
                            }
                        }
                        TipoEventoLog::ArbitrarRaiz => {
                            if let Ok(p) = serde_json::from_str::<PayloadArbitrarRaiz>(&ev.payload_json)
                            {
                                revogados_vencedor.extend(p.revogar_dispositivos);
                            }
                        }
                        _ => {}
                    }
                }
                if let Ok(estado_vencedor) =
                    reconstruir_estado(&identidade.raiz_pub, &cadeia_vencedora)
                {
                    for pub_rev in &estado_vencedor.revogados {
                        if !estado_antes.revogados.contains(pub_rev) {
                            revogados_vencedor.insert(*pub_rev);
                        }
                    }
                }
                res.revogados_no_ramo_vencedor = revogados_vencedor;
                catalogo.reaplicar_log_completo(&cadeia_vencedora, &[], agora_unix)?;
                res.log_avancou = true;
                res.eventos_reaplicar_locais = eventos_reaplicar_locais;
            }
            ResultadoMescla::Conflito {
                dispositivos_suspensos,
                motivo,
                ..
            } => {
                let novas_suspensoes: Vec<([u8; 32], String, i64)> = dispositivos_suspensos
                    .iter()
                    .map(|pk| (*pk, motivo.clone(), agora_unix))
                    .collect();
                catalogo.reaplicar_log_completo(&eventos_locais, &novas_suspensoes, agora_unix)?;

                let estado_depois = catalogo.reconstruir_estado_atual()?;
                res.fork_detectado = true;
                res.motivo_fork = Some(motivo);
                res.dispositivos_derrubar =
                    coletar_dispositivos_derrubar(&estado_antes, &estado_depois);
                return Ok(res);
            }
        }
    }

    let estado_depois = catalogo.reconstruir_estado_atual()?;
    res.dispositivos_derrubar = coletar_dispositivos_derrubar(&estado_antes, &estado_depois);

    // 3. Atestados com validação de testemunha em ponto fixo (A6).
    let persistidos = catalogo.listar_atestados()?;
    let mut atestados_ativos: HashMap<[u8; 32], AtestadoVigencia> = persistidos
        .iter()
        .filter(|r| r.anulado_em.is_none())
        .map(|r| (r.device_pub, r.atestado.clone()))
        .collect();
    let mut salvos_nao_anulados = atestados_ativos.clone();

    let mut pendentes: Vec<usize> = (0..payload.atestados.len()).collect();
    loop {
        let mut progresso = false;
        let mut proximos_pendentes = Vec::new();

        for idx in pendentes {
            let at = &payload.atestados[idx];
            if at.dono_id != identidade.dono_id {
                continue;
            }
            if let Some(salvo) = salvos_nao_anulados.get(&at.device_pub) {
                if salvo == at || at.emitido_em < salvo.emitido_em {
                    continue;
                }
            }
            if verificar_atestado_com_testemunhas(at, &estado_depois, &atestados_ativos, agora_unix)
                .is_ok()
            {
                catalogo.salvar_atestado(at)?;
                atestados_ativos.insert(at.device_pub, at.clone());
                salvos_nao_anulados.insert(at.device_pub, at.clone());
                res.atestados_atualizados += 1;
                progresso = true;
            } else {
                proximos_pendentes.push(idx);
            }
        }

        pendentes = proximos_pendentes;
        if !progresso || pendentes.is_empty() {
            break;
        }
    }

    // 4. Envelopes anti-rollback (§3.2): exige presença nos `hashes_envelopes_vigentes` do log
    //    assinado antes de abrir ou persistir qualquer envelope.
    let proprio_ed25519 = anel.device_ed25519_pub();
    let proprio_x25519 = anel.device_x25519_pub();
    let papel_local = estado_depois
        .dispositivos
        .get(&proprio_ed25519)
        .map(|r| r.papel);

    for env in &payload.envelopes {
        let hash_calc = *blake3::hash(&env.ciphertext).as_bytes();
        if hash_calc != env.hash_blake3 {
            return Err(ErroRede::Cripto(format!(
                "hash BLAKE3 divergente no envelope '{}' v{}",
                env.escopo_id, env.chave_versao
            )));
        }
        if !estado_depois
            .hashes_envelopes_vigentes
            .contains(&env.hash_blake3)
        {
            return Err(ErroRede::AssinaturaInvalida(format!(
                "envelope '{}' v{} rejeitado: hash não consta nos envelopes assinados do log",
                env.escopo_id, env.chave_versao
            )));
        }
        if eh_envelope_de_canal(env) {
            validar_envelope_canal(env, &estado_depois, &identidade.r_pub)?;
        }
    }

    // Abre primeiro em memória para não deixar o `anel` em estado parcial em caso de erro.
    let mut abertos_para_nos: Vec<(&EnvelopeChave, [u8; 32])> = Vec::new();
    for env in &payload.envelopes {
        if env.destinatario_pub != proprio_x25519 {
            continue;
        }
        if env.tipo_chave == TipoChave::CofreSync && papel_local != Some(PapelDispositivo::Par) {
            return Err(ErroRede::NaoAutorizado(
                "envelope CofreSync rejeitado: dispositivo local não está autorizado como 'par'"
                    .into(),
            ));
        }
        if env.tipo_chave == TipoChave::Canal && papel_local != Some(PapelDispositivo::Par) {
            return Err(ErroRede::NaoAutorizado(
                "envelope Canal rejeitado: dispositivo local não está autorizado como 'par'".into(),
            ));
        }
        let chave = abrir_envelope_chave(&anel.device_x25519_priv, env)?;
        abertos_para_nos.push((env, *chave.as_bytes()));
    }

    for (env, bytes_chave) in abertos_para_nos {
        let inseriu_nova = inserir_chave_no_anel_preservando(anel, env, bytes_chave);
        if inseriu_nova {
            res.anel_atualizado = true;
        }
        res.envelopes_abertos += 1;
    }

    if !payload.envelopes.is_empty() {
        catalogo.salvar_envelopes_verificados(
            &payload.envelopes,
            &estado_depois.hashes_envelopes_vigentes,
        )?;
    }

    // 4b. `catalogo_canais` (somente em `Par`): a versão vigente vem do log assinado; do payload
    //     aproveita-se apenas `atualizado_em` de canais que o log já autoriza.
    if papel_local == Some(PapelDispositivo::Par) {
        for c in &payload.canais {
            let escopo = format!("{PREFIXO_ESCOPO_CANAL}{}", c.canal_uuid);
            if let Some(&versao) = estado_depois.chave_versao_vigente.get(&escopo)
                && !c.canal_uuid.trim().is_empty()
            {
                catalogo.salvar_canal_catalogo(&CanalCatalogoSync {
                    canal_uuid: c.canal_uuid.clone(),
                    chave_versao_vigente: versao,
                    atualizado_em: c.atualizado_em,
                })?;
            }
        }
        catalogo.sincronizar_canais_com_estado(&estado_depois, agora_unix)?;
    }

    // 5. Atualiza `@nick` via LWW determinístico.
    res.nick_mudou = catalogo.atualizar_nick_lww(&payload.nick, payload.nick_atualizado_em)?;

    // 6. Mescla `catalogo_bancadas` via LWW determinístico e classifica novas vs. renomeadas.
    let workspaces_antes: BTreeMap<String, WorkspaceCatalogoSync> = catalogo
        .obter_ou_listar_workspaces_sync()?
        .into_iter()
        .map(|b| (b.workspace_id.clone(), b))
        .collect();
    let workspaces_depois = catalogo.mesclar_workspaces_sync(&payload.workspaces)?;

    for b in workspaces_depois {
        match workspaces_antes.get(&b.workspace_id) {
            None => res.novas_workspaces.push(b),
            Some(ant) if ant.nome != b.nome => res.workspaces_renomeados.push(b),
            Some(_) => {}
        }
    }

    // 7. Preferências globais (allowlist anti-RCE): aceitas SOMENTE de remetente `Par`.
    if papel_remetente == PapelDispositivo::Par
        && !payload.preferencias.is_empty()
        && papel_local != Some(PapelDispositivo::Librarian)
    {
        let agora_ms = (agora_unix.max(0) as u64).saturating_mul(1000);
        res.preferencias_atualizadas =
            catalogo.mesclar_preferencias_globais(&payload.preferencias, agora_ms)?;
    }

    Ok(res)
}

/// Concilia a lista de bancadas sincronizadas da rede com o `config.toml` local:
///
/// 1. Se já existe bancada local cujo `atelier.db` possui `sync_meta.bancada_id == b.bancada_id`:
///    se `b.nome` mudou e não colide com outra bancada local, renomeia em `cfg.bancadas`;
/// 2. Se não existe localmente com esse `bancada_id`:
///    - Se houver bancada local pré-existente com o mesmo nome (case-insensitive) e `bancada_id`
///      diferente: **NUNCA faz merge cego!** Grava em `conflitos_bancadas` (`catalogo.salvar_conflito_bancada`)
///      e reporta em `conflitos_detectados`;
///    - Sem colisão de nome: cria `<pasta_atelier>/workspaces/<slug>` (slug único nas duas raízes e no config),
///      inicializa `atelier.db` com o `bancada_id` exato da rede e acrescenta em `cfg.bancadas`;
/// 3. Salva `config.toml` atomicamente via [`bancada::salvar_em`] se `config_mudou`.
pub fn conciliar_workspaces_com_config(
    pasta_atelier: &Path,
    cfg: &mut Config,
    catalogo: &CatalogoDono,
    workspaces_rede: &[WorkspaceCatalogoSync],
    device: &DeviceLocal,
) -> ResRede<ResultadoConciliacaoWorkspaces> {
    let mut res = ResultadoConciliacaoWorkspaces::default();
    let agora_secs = agora_unix_secs();

    // Mapeia índice em `cfg.bancadas` -> `bancada_id` lido do `atelier.db` (se existir).
    let mut ids_locais: Vec<Option<String>> = cfg
        .workspaces
        .iter()
        .map(|b| ler_workspace_id_existente(&b.caminho))
        .collect();

    for b in workspaces_rede {
        let bid = b.workspace_id.trim();
        let nome_remoto = b.nome.trim();
        if bid.is_empty() || nome_remoto.is_empty() {
            continue;
        }
        // Selective Sync por máquina: ignora bancadas ocultas ou desabilitadas nesta máquina!
        if cfg
            .preferencias
            .rede
            .workspaces_ocultos
            .iter()
            .any(|o| o == bid)
        {
            continue;
        }
        if let Some(ref sincronizadas) = cfg.preferencias.rede.workspaces_sincronizados
            && !sincronizadas.iter().any(|id| id == bid)
        {
            continue;
        }

        // 1. Já existe localmente com o mesmo `bancada_id`?
        if let Some(idx) = ids_locais
            .iter()
            .position(|id_opt| id_opt.as_deref() == Some(bid))
        {
            if cfg.workspaces[idx].nome != nome_remoto {
                let colide_outra = cfg
                    .workspaces
                    .iter()
                    .enumerate()
                    .any(|(j, outra)| j != idx && outra.nome.eq_ignore_ascii_case(nome_remoto));
                if !colide_outra {
                    let nome_anterior =
                        std::mem::replace(&mut cfg.workspaces[idx].nome, nome_remoto.to_string());
                    res.config_mudou = true;
                    res.workspaces_renomeados.push(WorkspaceRenomeadoSync {
                        workspace_id: bid.to_string(),
                        nome_anterior,
                        nome_novo: nome_remoto.to_string(),
                        caminho: cfg.workspaces[idx].caminho.clone(),
                    });
                }
            }
            continue;
        }

        // 2a. Não existe com esse `bancada_id`, mas colide por nome (case-insensitive) com local!
        if let Some(local_conflito) = cfg
            .workspaces
            .iter()
            .find(|bl| bl.nome.eq_ignore_ascii_case(nome_remoto))
        {
            let conflito = ConflitoWorkspaceRegistro {
                workspace_id: bid.to_string(),
                nome_remoto: nome_remoto.to_string(),
                caminho_local: local_conflito.caminho.clone(),
                nome_local: local_conflito.nome.clone(),
                detectado_em: agora_secs,
            };
            catalogo.salvar_conflito_workspace(&conflito)?;
            res.conflitos_detectados.push(conflito);
            continue;
        }

        // 2b. Sem colisão: cria pasta única, inicializa `atelier.db` com o `bancada_id` exato e registra em `cfg`.
        let slug = workspace::slug_pasta(nome_remoto);
        let pasta_nova = workspace::proximo_caminho_livre_em(pasta_atelier, &slug, cfg);
        let caminho_str = pasta_nova.to_string_lossy().to_string();

        workspace::preparar(&caminho_str).map_err(|e| ErroRede::Io(e.to_string()))?;
        inicializar_banco_com_workspace_id(&caminho_str, bid, device)?;
        cfg.acrescentar(nome_remoto, &caminho_str)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        ids_locais.push(Some(bid.to_string()));

        res.config_mudou = true;
        res.workspaces_criados.push(WorkspaceCriadoSync {
            workspace_id: bid.to_string(),
            nome: nome_remoto.to_string(),
            caminho: caminho_str,
        });
    }

    if res.config_mudou {
        workspace::salvar_em(&pasta_atelier.join("config.toml"), cfg)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
    }

    Ok(res)
}

// ---------- Helpers internos ----------

fn workspace_autorizado(workspace_id: &str, workspaces_autorizados: &[String]) -> bool {
    let bid = workspace_id.strip_prefix("bancada:").unwrap_or(workspace_id);
    workspaces_autorizados
        .iter()
        .any(|a| a.strip_prefix("bancada:").unwrap_or(a) == bid)
}

fn envelope_permitido_para_papel(
    env: &EnvelopeChave,
    papel: PapelDispositivo,
    workspaces_autorizados: &[String],
) -> bool {
    match env.tipo_chave {
        TipoChave::Rede => true,
        TipoChave::Catalogo => matches!(papel, PapelDispositivo::Par | PapelDispositivo::Companion),
        TipoChave::Workspace => match papel {
            PapelDispositivo::Par => true,
            PapelDispositivo::Companion => workspace_autorizado(&env.escopo_id, workspaces_autorizados),
            PapelDispositivo::Librarian => false,
        },
        // REGRA DURA (§3.1): `K_cofre_sync` NUNCA vai para Companion nem Librarian!
        TipoChave::CofreSync => papel == PapelDispositivo::Par,
        TipoChave::Canal => papel == PapelDispositivo::Par,
    }
}

fn eh_envelope_de_canal(env: &EnvelopeChave) -> bool {
    env.tipo_chave == TipoChave::Canal || env.escopo_id.starts_with(PREFIXO_ESCOPO_CANAL)
}

/// Validação estrita de um envelope `K_canal` contra o log assinado: tipo `Canal` ⇔ escopo
/// `"canal:<uuid>"`, versão entre `1` e a vigente do log, destinatário `R_pub` ou `Par`.
pub fn validar_envelope_canal(
    env: &EnvelopeChave,
    estado: &EstadoConfianca,
    r_pub: &[u8; 32],
) -> ResRede<()> {
    let rotulo = || format!("envelope '{}' v{}", env.escopo_id, env.chave_versao);
    if env.tipo_chave != TipoChave::Canal {
        return Err(ErroRede::NaoAutorizado(format!(
            "{} rejeitado: escopo de canal exige tipo de chave 'canal'",
            rotulo()
        )));
    }
    let uuid = env
        .escopo_id
        .strip_prefix(PREFIXO_ESCOPO_CANAL)
        .ok_or_else(|| {
            ErroRede::FormatoInvalido(format!(
                "{} rejeitado: escopo de canal deve ser 'canal:<uuid>'",
                rotulo()
            ))
        })?;
    if uuid.trim().is_empty() || uuid.contains(':') {
        return Err(ErroRede::FormatoInvalido(format!(
            "{} rejeitado: identificador de canal inválido",
            rotulo()
        )));
    }
    let vigente = estado
        .chave_versao_vigente
        .get(&env.escopo_id)
        .copied()
        .unwrap_or(0);
    if env.chave_versao == 0 || env.chave_versao > vigente {
        return Err(ErroRede::AssinaturaInvalida(format!(
            "{} rejeitado: versão fora da autoridade do log (vigente = {vigente})",
            rotulo()
        )));
    }
    let destino_ok = env.destinatario_pub == *r_pub
        || estado.dispositivos.values().any(|r| {
            r.papel == PapelDispositivo::Par && r.x25519_pub == env.destinatario_pub
        });
    if !destino_ok {
        return Err(ErroRede::NaoAutorizado(format!(
            "{} rejeitado: destinatário não é R_pub nem 'par'",
            rotulo()
        )));
    }
    Ok(())
}

fn reconstruir_cadeia_remota(
    locais: &[EventoLogDispositivos],
    recebidos: &[EventoLogDispositivos],
) -> ResRede<Vec<EventoLogDispositivos>> {
    let primeiro = &recebidos[0];
    if primeiro.seq == 1 {
        return Ok(recebidos.to_vec());
    }
    if primeiro.seq <= 0 {
        return Err(ErroRede::ConflitoLog(format!(
            "seq inválido no log recebido: {}",
            primeiro.seq
        )));
    }
    let prefixo_len = usize::try_from(primeiro.seq - 1).map_err(|_| {
        ErroRede::FormatoInvalido("estouro de índice ao reconstruir delta do log".into())
    })?;
    if prefixo_len > locais.len() {
        return Err(ErroRede::ConflitoLog(format!(
            "delta do log desconexo: inicia em seq={}, mas log local termina em seq={}",
            primeiro.seq,
            locais.last().map(|e| e.seq).unwrap_or(0)
        )));
    }
    let ancora = &locais[prefixo_len - 1];
    if ancora.seq != primeiro.seq - 1 || ancora.hash != primeiro.hash_anterior {
        return Err(ErroRede::ConflitoLog(format!(
            "delta do log não encadeia com o hash local no seq={}",
            ancora.seq
        )));
    }
    let mut completa = Vec::with_capacity(prefixo_len + recebidos.len());
    completa.extend_from_slice(&locais[..prefixo_len]);
    completa.extend_from_slice(recebidos);
    Ok(completa)
}

fn coletar_dispositivos_derrubar(
    antes: &super::log_dispositivos::EstadoConfianca,
    depois: &super::log_dispositivos::EstadoConfianca,
) -> Vec<[u8; 32]> {
    let mut derrubar = BTreeSet::new();
    for (pk, reg_depois) in &depois.dispositivos {
        if matches!(
            reg_depois.status,
            EstadoDispositivo::Revogado | EstadoDispositivo::Suspenso
        ) {
            let status_antes = antes.dispositivos.get(pk).map(|r| r.status);
            if status_antes != Some(reg_depois.status) {
                derrubar.insert(*pk);
            }
        }
    }
    for pk in &depois.revogados {
        if !antes.revogados.contains(pk) {
            derrubar.insert(*pk);
        }
    }
    derrubar.into_iter().collect()
}

/// Insere uma chave aberta no `AnelChavesRede` preservando versões antigas em carência.
/// Retorna `true` se adicionou versão nova ou atualizou valor existente.
fn inserir_chave_no_anel_preservando(
    anel: &mut AnelChavesRede,
    env: &EnvelopeChave,
    chave: [u8; 32],
) -> bool {
    match env.tipo_chave {
        TipoChave::Rede => anel.k_rede.insert(env.chave_versao, chave) != Some(chave),
        TipoChave::Catalogo => anel.k_catalogo.insert(env.chave_versao, chave) != Some(chave),
        TipoChave::Workspace => {
            let bid = env
                .escopo_id
                .strip_prefix("bancada:")
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_workspace
                .entry(bid)
                .or_default()
                .insert(env.chave_versao, chave)
                != Some(chave)
        }
        TipoChave::CofreSync => {
            let bid = env
                .escopo_id
                .strip_prefix("cofre:")
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_cofre_sync
                .entry(bid)
                .or_default()
                .insert(env.chave_versao, chave)
                != Some(chave)
        }
        TipoChave::Canal => {
            let cid = env
                .escopo_id
                .strip_prefix("canal:")
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_canal
                .entry(cid)
                .or_default()
                .insert(env.chave_versao, chave)
                != Some(chave)
        }
    }
}

fn ler_workspace_id_existente(caminho_workspace: &str) -> Option<String> {
    let arq = workspace::banco_da(caminho_workspace);
    if !arq.exists() {
        return None;
    }
    let conn = Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let id: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn inicializar_banco_com_workspace_id(
    caminho_workspace: &str,
    workspace_id: &str,
    dev: &DeviceLocal,
) -> ResRede<()> {
    let arq = workspace::banco_da(caminho_workspace);
    let conn = crate::db::abrir_com_device(&arq, dev)?;
    let tem_ops: i64 = conn.query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))?;
    let tem_itens: i64 = conn.query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0))?;
    if tem_ops == 0 && tem_itens == 0 {
        conn.execute_batch(
            "DELETE FROM tipo_propriedades;
             DELETE FROM modelos;
             DELETE FROM visoes;
             DELETE FROM propriedades;
             DELETE FROM tipos;",
        )?;
    }
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        [workspace_id],
    )?;
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('sync_bootstrap_feito', '1')
         ON CONFLICT(chave) DO UPDATE SET valor = '1'",
        [],
    )?;
    Ok(())
}

fn agora_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod testes {
    use ed25519_dalek::SigningKey;
    use std::path::PathBuf;
    use uuid::Uuid;

    use super::*;
    use crate::workspace::Workspace;
    use crate::rede::catalogo::{WorkspaceCatalogo, IdentidadeRede};
    use crate::rede::cripto::criar_envelope_chave;
    use crate::rede::log_dispositivos::{PayloadDelegar, PayloadRevogar};
    use crate::rede::protocolo_p1::{
        MensagemP1, abrir_e_validar_catalogo_sync, selar_catalogo_sync,
    };
    use crate::rede::tipos::{CabecaLog, EstadoWorker};
    use crate::rede::vigencia::{assinar_atestado, criar_atestado_inicial, criar_atestado_renovacao};

    const T0: i64 = 1_760_000_000;

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-sync-cat-{prefixo}-{}",
                Uuid::new_v4()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn signing(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn anel_com_seed(seed_ed: u8, seed_x: u8) -> AnelChavesRede {
        AnelChavesRede {
            device_ed25519_priv: [seed_ed; 32],
            device_x25519_priv: [seed_x; 32],
            k_rede: BTreeMap::new(),
            k_catalogo: BTreeMap::new(),
            k_workspace: BTreeMap::new(),
            k_cofre_sync: BTreeMap::new(),
            k_canal: BTreeMap::new(),
        }
    }

    fn payload_delegar(
        device_id: &str,
        x25519_pub: [u8; 32],
        nome: &str,
        papel: PapelDispositivo,
        caps: &[&str],
        hashes: Vec<[u8; 32]>,
        versoes: BTreeMap<String, u32>,
    ) -> PayloadDelegar {
        PayloadDelegar {
            device_id: device_id.into(),
            x25519_pub,
            nome: nome.into(),
            papel,
            capacidades: caps.iter().map(|s| (*s).into()).collect(),
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes: hashes,
            chaves_versao: versoes,
        }
    }

    #[test]
    fn round_trip_sync_catalogo_p1_com_atestados_em_ponto_fixo_e_nick_lww() {
        let raiz = signing(1);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let r_pub = [0x99; 32];

        let mut anel_a = anel_com_seed(11, 21);
        let mut anel_b = anel_com_seed(12, 22);
        let anel_c = anel_com_seed(13, 23);

        let a_sign = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let b_sign = SigningKey::from_bytes(&anel_b.device_ed25519_priv);
        let c_sign = SigningKey::from_bytes(&anel_c.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let b_pub = anel_b.device_ed25519_pub();
        let c_pub = anel_c.device_ed25519_pub();
        let b_x = anel_b.device_x25519_pub();

        let k_rede_v1 = [0xA1; 32];
        let k_cat_v1 = [0xB1; 32];
        let k_banc_v1 = [0xC1; 32];
        let k_cofre_v1 = [0xD1; 32];

        anel_a.k_rede.insert(1, k_rede_v1);
        anel_a.k_catalogo.insert(1, k_cat_v1);
        anel_a
            .k_workspace
            .entry("b-1".into())
            .or_default()
            .insert(1, k_banc_v1);
        anel_a
            .k_cofre_sync
            .entry("b-1".into())
            .or_default()
            .insert(1, k_cofre_v1);

        anel_b.k_rede.insert(1, k_rede_v1);
        anel_b.k_catalogo.insert(1, k_cat_v1);

        // Envelopes v1 destinados a B.
        let env_b_banc =
            criar_envelope_chave("bancada:b-1", 1, TipoChave::Workspace, &b_x, &k_banc_v1).unwrap();
        let env_b_cofre =
            criar_envelope_chave("cofre:b-1", 1, TipoChave::CofreSync, &b_x, &k_cofre_v1).unwrap();

        let mut versoes = BTreeMap::new();
        versoes.insert("rede".into(), 1);
        versoes.insert("catalogo_dono".into(), 1);
        versoes.insert("bancada:b-1".into(), 1);
        versoes.insert("cofre:b-1".into(), 1);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_delegar(
                "dev-a",
                anel_a.device_x25519_pub(),
                "PC A",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                versoes,
            ),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_delegar(
                "dev-b",
                b_x,
                "PC B",
                PapelDispositivo::Par,
                &["admin"],
                vec![env_b_banc.hash_blake3, env_b_cofre.hash_blake3],
                BTreeMap::new(),
            ),
            "2026-12-18T10:01:00Z",
            &a_sign,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &payload_delegar(
                "dev-c",
                anel_c.device_x25519_pub(),
                "PC C",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                BTreeMap::new(),
            ),
            "2026-12-18T10:02:00Z",
            &a_sign,
        )
        .unwrap();

        let id_a = IdentidadeRede {
            dono_id: "dono-rt".into(),
            raiz_pub,
            r_pub,
            nick: "paulo-atualizado".into(),
            tag: "7k2m".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0 + 500,
        };
        let id_b = IdentidadeRede {
            nick: "paulo".into(),
            nick_atualizado_em: T0,
            ..id_a.clone()
        };

        let at_a = criar_atestado_inicial(
            "dono-rt",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 3,
                hash: e3.hash,
            },
            T0 + 200,
            &a_sign,
            &raiz,
        )
        .unwrap();
        // Atestado de C testemunhado por A (testa ponto fixo: A e C chegam no mesmo lote!).
        let mut at_c = criar_atestado_renovacao(
            "dono-rt",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 3,
                hash: e3.hash,
            },
            T0 + 210,
            &c_sign,
        )
        .unwrap();
        assinar_atestado(&mut at_c, &a_sign);
        let at_b = criar_atestado_inicial(
            "dono-rt",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 2,
                hash: e2.hash,
            },
            T0 + 100,
            &b_sign,
            &a_sign,
        )
        .unwrap();

        // Monta catálogo de A com seq=1..3, atestados (A e C), envelopes e 1 bancada.
        let mut cat_a = CatalogoDono::abrir_em_memoria().unwrap();
        cat_a
            .inicializar_rede_atomica(&id_a, &e1, &at_a, &[], &[], T0 + 200)
            .unwrap();
        cat_a
            .anexar_evento_com_envelopes_e_workspaces(
                &e2,
                &[env_b_banc, env_b_cofre],
                &[WorkspaceCatalogo {
                    workspace_id: "b-1".into(),
                    nome: "Trabalho".into(),
                    chave_versao_vigente: 1,
                    chave_versao_cofre: 1,
                    metadados_json: "{}".into(),
                    atualizado_em: (T0 + 300).to_string(),
                }],
                T0 + 200,
            )
            .unwrap();
        cat_a.anexar_evento_log(&e3, T0 + 210).unwrap();
        cat_a.salvar_atestado(&at_c).unwrap();

        // Monta catálogo de B atrasado em seq=2, sem atestado de A nem C e sem chaves de b-1.
        let mut cat_b = CatalogoDono::abrir_em_memoria().unwrap();
        cat_b
            .entrar_rede_atomica(&id_b, &[e1.clone(), e2.clone()], &at_b, &[], &[], &[], &[], T0 + 100)
            .unwrap();

        // B pede sync a partir de seq=2 (hash bate -> A envia apenas delta seq=3!).
        let (mut payload, seq_max) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Par,
            &b_x,
            &[],
        )
        .unwrap();
        assert_eq!(seq_max, 3);
        assert_eq!(payload.eventos_log.len(), 1);
        assert_eq!(payload.eventos_log[0].seq, 3);

        // Coloca `at_c` ANTES de `at_a` para provar que o ponto fixo valida ambos em qualquer ordem!
        payload.atestados = vec![at_c.clone(), at_a.clone()];

        let (v_envio, k_envio) = escolher_chave_catalogo_envio(&anel_a, 1).unwrap();
        assert_eq!(v_envio, 1);

        let selado = selar_catalogo_sync(&payload, &k_envio, v_envio, seq_max, &a_sign).unwrap();
        let estado_b_antes = cat_b.reconstruir_estado_atual().unwrap();
        let k_cat_v1_obj = ChaveSimetrica::de_bytes(k_cat_v1);
        let payload_dec = abrir_e_validar_catalogo_sync(
            &selado,
            &a_pub,
            |v| if v == 1 { Some(&k_cat_v1_obj) } else { None },
            &estado_b_antes,
            "dono-rt",
            &raiz_pub,
            &r_pub,
        )
        .unwrap();

        let res = aplicar_payload_catalogo_sync(
            &mut cat_b,
            &mut anel_b,
            &payload_dec,
            PapelDispositivo::Par,
            T0 + 300,
        )
        .unwrap();
        assert!(res.log_avancou);
        assert!(!res.fork_detectado);
        assert!(res.dispositivos_derrubar.is_empty());
        assert!(res.nick_mudou);
        assert!(res.anel_atualizado);
        assert_eq!(res.envelopes_abertos, 2);
        assert_eq!(res.atestados_atualizados, 2);
        assert_eq!(res.novas_workspaces.len(), 1);
        assert_eq!(res.novas_workspaces[0].nome, "Trabalho");

        assert_eq!(
            cat_b.obter_identidade().unwrap().unwrap().nick,
            "paulo-atualizado"
        );
        assert_eq!(anel_b.k_workspace_versao("b-1", 1), Some(&k_banc_v1));
        assert_eq!(anel_b.k_cofre_sync_versao("b-1", 1), Some(&k_cofre_v1));
        assert!(cat_b.obter_atestado(&a_pub).unwrap().is_some());
        assert!(cat_b.obter_atestado(&c_pub).unwrap().is_some());
    }

    #[test]
    fn carencia_k_catalogo_apos_revogacao_permite_par_offline_atualizar_para_v2() {
        let raiz = signing(30);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let r_pub = [0x88; 32];

        let mut anel_a = anel_com_seed(31, 41);
        let mut anel_b = anel_com_seed(32, 42);
        let anel_c = anel_com_seed(33, 43);

        let a_sign = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let b_sign = SigningKey::from_bytes(&anel_b.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let b_pub = anel_b.device_ed25519_pub();
        let c_pub = anel_c.device_ed25519_pub();
        let b_x = anel_b.device_x25519_pub();

        // Versão 1 (antes da revogação de C): A e B possuem v1.
        let k_rede_v1 = [0x11; 32];
        let k_cat_v1 = [0x21; 32];
        let k_banc_v1 = [0x31; 32];

        anel_a.k_rede.insert(1, k_rede_v1);
        anel_a.k_catalogo.insert(1, k_cat_v1);
        anel_a
            .k_workspace
            .entry("b-1".into())
            .or_default()
            .insert(1, k_banc_v1);

        anel_b.k_rede.insert(1, k_rede_v1);
        anel_b.k_catalogo.insert(1, k_cat_v1);
        anel_b
            .k_workspace
            .entry("b-1".into())
            .or_default()
            .insert(1, k_banc_v1);

        let mut versoes_v1 = BTreeMap::new();
        versoes_v1.insert("rede".into(), 1);
        versoes_v1.insert("catalogo_dono".into(), 1);
        versoes_v1.insert("bancada:b-1".into(), 1);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_delegar(
                "dev-a",
                anel_a.device_x25519_pub(),
                "PC A",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                versoes_v1,
            ),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &payload_delegar(
                "dev-b",
                b_x,
                "PC B",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                BTreeMap::new(),
            ),
            "2026-12-18T10:01:00Z",
            &a_sign,
        )
        .unwrap();
        let e3 = EventoLogDispositivos::criar_delegar(
            3,
            e2.hash,
            c_pub,
            &payload_delegar(
                "dev-c",
                anel_c.device_x25519_pub(),
                "Notebook C",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                BTreeMap::new(),
            ),
            "2026-12-18T10:02:00Z",
            &a_sign,
        )
        .unwrap();

        // Enquanto B está offline, A revoga C e rotaciona K_rede, K_catalogo e K_bancada para v2!
        let k_rede_v2 = [0x12; 32];
        let k_cat_v2 = [0x22; 32];
        let k_banc_v2 = [0x32; 32];
        anel_a.k_rede.insert(2, k_rede_v2);
        anel_a.k_catalogo.insert(2, k_cat_v2);
        anel_a
            .k_workspace
            .entry("b-1".into())
            .or_default()
            .insert(2, k_banc_v2);

        let env_b_rede_v2 =
            criar_envelope_chave("rede", 2, TipoChave::Rede, &b_x, &k_rede_v2).unwrap();
        let env_b_cat_v2 =
            criar_envelope_chave("catalogo_dono", 2, TipoChave::Catalogo, &b_x, &k_cat_v2).unwrap();
        let env_b_banc_v2 =
            criar_envelope_chave("bancada:b-1", 2, TipoChave::Workspace, &b_x, &k_banc_v2).unwrap();
        let envs_v2 = vec![env_b_rede_v2, env_b_cat_v2, env_b_banc_v2];

        let mut novas_v2 = BTreeMap::new();
        novas_v2.insert("rede".into(), 2);
        novas_v2.insert("catalogo_dono".into(), 2);
        novas_v2.insert("bancada:b-1".into(), 2);

        let e4_rev = EventoLogDispositivos::criar_revogar(
            4,
            e3.hash,
            c_pub,
            &PayloadRevogar {
                motivo: Some("notebook C perdido".into()),
                nova_chave_versao: novas_v2,
                envelopes_hashes: envs_v2.iter().map(|e| e.hash_blake3).collect(),
                envelopes_removidos: vec![],
                substituir_envelopes: true,
            },
            "2026-12-18T11:00:00Z",
            &a_sign,
        )
        .unwrap();

        let id = IdentidadeRede {
            dono_id: "dono-car".into(),
            raiz_pub,
            r_pub,
            nick: "paulo".into(),
            tag: "4f5g".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0,
        };
        let at_a = criar_atestado_inicial(
            "dono-car",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 4,
                hash: e4_rev.hash,
            },
            T0,
            &a_sign,
            &raiz,
        )
        .unwrap();
        let at_b = criar_atestado_inicial(
            "dono-car",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 3,
                hash: e3.hash,
            },
            T0,
            &b_sign,
            &a_sign,
        )
        .unwrap();

        let mut cat_a = CatalogoDono::abrir_em_memoria().unwrap();
        cat_a
            .inicializar_rede_atomica(&id, &e1, &at_a, &[], &[], T0)
            .unwrap();
        cat_a.anexar_evento_log(&e2, T0).unwrap();
        cat_a.anexar_evento_log(&e3, T0).unwrap();
        cat_a
            .anexar_evento_com_envelopes_e_workspaces(&e4_rev, &envs_v2, &[], T0 + 100)
            .unwrap();

        let mut cat_b = CatalogoDono::abrir_em_memoria().unwrap();
        cat_b
            .entrar_rede_atomica(
                &id,
                &[e1, e2, e3.clone()],
                &at_b,
                &[at_a],
                &[],
                &[],
                &[],
                T0,
            )
            .unwrap();

        // B reconecta em carência com K_catalogo v1 e envia CatalogoSyncPedido { versao_catalogo: 1 }.
        let pedido = MensagemP1::CatalogoSyncPedido {
            ultimo_seq_log: 3,
            hash_cabeca: Some(e3.hash),
            versao_catalogo: 1,
        };
        let (ultimo_seq, hash_rem, ver_cat_rem) = match pedido {
            MensagemP1::CatalogoSyncPedido {
                ultimo_seq_log,
                hash_cabeca,
                versao_catalogo,
            } => (ultimo_seq_log, hash_cabeca, versao_catalogo),
            _ => unreachable!(),
        };

        // A escolhe K_catalogo v1 (carência) para responder a B!
        let (ver_escolhida, chave_envio) =
            escolher_chave_catalogo_envio(&anel_a, ver_cat_rem).unwrap();
        assert_eq!(ver_escolhida, 1, "deve usar K_catalogo v1 em carência");
        assert_eq!(chave_envio.as_bytes(), &k_cat_v1);

        // Versões históricas além das últimas 2 agora são aceitas para recuperar pares offline
        // (desde que respeitem o piso anti-downgrade confirmado daquele par).
        let mut anel_6_versoes = anel_a.clone();
        anel_6_versoes.k_catalogo.insert(3, [0x23; 32]);
        anel_6_versoes.k_catalogo.insert(4, [0x24; 32]);
        anel_6_versoes.k_catalogo.insert(5, [0x25; 32]);
        anel_6_versoes.k_catalogo.insert(6, [0x26; 32]);
        assert_eq!(
            escolher_chave_catalogo_envio(&anel_6_versoes, 1).unwrap().0,
            1
        );
        assert_eq!(
            escolher_chave_catalogo_envio(&anel_6_versoes, 2).unwrap().0,
            2
        );
        // Versão inexistente no anel cai para a vigente (v6).
        assert_eq!(
            escolher_chave_catalogo_envio(&anel_6_versoes, 99).unwrap().0,
            6
        );
        // Anti-downgrade: se o par já confirmou v4, recusar v1..v3 e aceitar v4..v6.
        assert!(matches!(
            escolher_chave_catalogo_envio_com_piso(&anel_6_versoes, 1, 4),
            Err(ErroRede::NaoAutorizado(_))
        ));
        assert!(matches!(
            escolher_chave_catalogo_envio_com_piso(&anel_6_versoes, 3, 4),
            Err(ErroRede::NaoAutorizado(_))
        ));
        assert_eq!(
            escolher_chave_catalogo_envio_com_piso(&anel_6_versoes, 4, 4)
                .unwrap()
                .0,
            4
        );
        assert_eq!(
            escolher_chave_catalogo_envio_com_piso(&anel_6_versoes, 6, 4)
                .unwrap()
                .0,
            6
        );

        let (payload_a, seq_max) = montar_payload_catalogo_sync(
            &cat_a,
            ultimo_seq,
            hash_rem,
            PapelDispositivo::Par,
            &b_x,
            &[],
        )
        .unwrap();
        let selado =
            selar_catalogo_sync(&payload_a, &chave_envio, ver_escolhida, seq_max, &a_sign).unwrap();

        // B decifra usando sua única K_catalogo v1!
        let estado_b_antes = cat_b.reconstruir_estado_atual().unwrap();
        let k_cat_v1_b = ChaveSimetrica::de_bytes(*anel_b.k_catalogo.get(&1).unwrap());
        let aberto = abrir_e_validar_catalogo_sync(
            &selado,
            &a_pub,
            |v| if v == 1 { Some(&k_cat_v1_b) } else { None },
            &estado_b_antes,
            "dono-car",
            &raiz_pub,
            &r_pub,
        )
        .unwrap();

        let res = aplicar_payload_catalogo_sync(
            &mut cat_b,
            &mut anel_b,
            &aberto,
            PapelDispositivo::Par,
            T0 + 150,
        )
        .unwrap();
        assert!(res.log_avancou);
        assert!(res.anel_atualizado);
        assert_eq!(res.envelopes_abertos, 3);
        assert_eq!(res.dispositivos_derrubar, vec![c_pub]);

        // B agora possui v2 (vigente) E preservou v1 (histórico/carência)!
        assert_eq!(anel_b.k_rede_vigente(), Some((2, &k_rede_v2)));
        assert_eq!(anel_b.k_rede.get(&1), Some(&k_rede_v1));
        assert_eq!(anel_b.k_catalogo_vigente(), Some((2, &k_cat_v2)));
        assert_eq!(anel_b.k_catalogo.get(&1), Some(&k_cat_v1));
        assert_eq!(anel_b.k_workspace_vigente("b-1"), Some((2, &k_banc_v2)));
        assert_eq!(anel_b.k_workspace_versao("b-1", 1), Some(&k_banc_v1));
        assert_eq!(
            cat_b.reconstruir_estado_atual().unwrap().dispositivos[&c_pub].status,
            EstadoDispositivo::Revogado
        );
    }

    #[test]
    fn rejeita_envelope_sem_hash_no_log_e_isola_companion() {
        let raiz = signing(50);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let r_pub = [0x66; 32];

        let anel_a = anel_com_seed(51, 61);
        let mut anel_comp = anel_com_seed(52, 62);
        let a_sign = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let comp_sign = SigningKey::from_bytes(&anel_comp.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let comp_pub = anel_comp.device_ed25519_pub();
        let comp_x = anel_comp.device_x25519_pub();

        // Envelopes no catálogo de A (simulando inclusive um envelope CofreSync e bancada b-2
        // não autorizada que JAMAIS podem vazar para Companion).
        let env_rede = criar_envelope_chave("rede", 1, TipoChave::Rede, &comp_x, &[0x11; 32]).unwrap();
        let env_b1 =
            criar_envelope_chave("bancada:b-1", 1, TipoChave::Workspace, &comp_x, &[0x22; 32])
                .unwrap();
        let env_b2 =
            criar_envelope_chave("bancada:b-2", 1, TipoChave::Workspace, &comp_x, &[0x33; 32])
                .unwrap();
        let env_cofre =
            criar_envelope_chave("cofre:b-1", 1, TipoChave::CofreSync, &comp_x, &[0x44; 32])
                .unwrap();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_delegar(
                "dev-a",
                anel_a.device_x25519_pub(),
                "PC A",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                BTreeMap::new(),
            ),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            comp_pub,
            &payload_delegar(
                "dev-comp",
                comp_x,
                "Celular",
                PapelDispositivo::Companion,
                &["assinar"],
                vec![
                    env_rede.hash_blake3,
                    env_b1.hash_blake3,
                    env_b2.hash_blake3,
                    env_cofre.hash_blake3,
                ],
                BTreeMap::new(),
            ),
            "2026-12-18T10:01:00Z",
            &a_sign,
        )
        .unwrap();

        let id = IdentidadeRede {
            dono_id: "dono-iso".into(),
            raiz_pub,
            r_pub,
            nick: "paulo".into(),
            tag: "1111".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0,
        };
        let at_a = criar_atestado_inicial(
            "dono-iso",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 1,
                hash: e1.hash,
            },
            T0,
            &a_sign,
            &raiz,
        )
        .unwrap();
        let at_comp = criar_atestado_inicial(
            "dono-iso",
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            CabecaLog {
                seq: 2,
                hash: e2.hash,
            },
            T0,
            &comp_sign,
            &a_sign,
        )
        .unwrap();

        let mut cat_a = CatalogoDono::abrir_em_memoria().unwrap();
        cat_a
            .inicializar_rede_atomica(&id, &e1, &at_a, &[], &[], T0)
            .unwrap();
        cat_a
            .anexar_evento_com_envelopes_e_workspaces(
                &e2,
                &[env_rede, env_b1, env_b2, env_cofre],
                &[
                    WorkspaceCatalogo {
                        workspace_id: "b-1".into(),
                        nome: "Autorizada".into(),
                        chave_versao_vigente: 1,
                        chave_versao_cofre: 1,
                        metadados_json: "{}".into(),
                        atualizado_em: T0.to_string(),
                    },
                    WorkspaceCatalogo {
                        workspace_id: "b-2".into(),
                        nome: "Restrita".into(),
                        chave_versao_vigente: 1,
                        chave_versao_cofre: 1,
                        metadados_json: "{}".into(),
                        atualizado_em: T0.to_string(),
                    },
                ],
                T0,
            )
            .unwrap();

        // 1. Isolamento de Companion em montar_payload_catalogo_sync:
        let (payload_comp, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Companion,
            &comp_x,
            &["b-1".into()],
        )
        .unwrap();
        assert!(
            payload_comp
                .envelopes
                .iter()
                .all(|e| e.tipo_chave != TipoChave::CofreSync),
            "Companion NUNCA pode receber CofreSync"
        );
        assert!(
            payload_comp
                .envelopes
                .iter()
                .all(|e| e.escopo_id != "bancada:b-2"),
            "Companion NUNCA pode receber bancada não autorizada"
        );
        assert_eq!(payload_comp.envelopes.len(), 2); // rede + bancada:b-1
        assert_eq!(payload_comp.workspaces.len(), 1);
        assert_eq!(payload_comp.workspaces[0].workspace_id, "b-1");

        // 2. Isolamento de Librarian: nunca recebe CofreSync nem Bancada!
        let (payload_lib, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Librarian,
            &comp_x,
            &["b-1".into()],
        )
        .unwrap();
        assert_eq!(payload_lib.envelopes.len(), 1);
        assert_eq!(payload_lib.envelopes[0].tipo_chave, TipoChave::Rede);

        // 3. Anti-rollback (§3.2): envelope forjado sem hash no log assinado é REJEITADO!
        let mut cat_comp = CatalogoDono::abrir_em_memoria().unwrap();
        cat_comp
            .entrar_rede_atomica(&id, &[e1, e2], &at_comp, &[at_a], &[], &[], &[], T0)
            .unwrap();

        let env_forjado =
            criar_envelope_chave("bancada:b-1", 9, TipoChave::Workspace, &comp_x, &[0xEE; 32])
                .unwrap();
        let mut payload_adulterado = payload_comp.clone();
        payload_adulterado.envelopes.push(env_forjado);

        let err = aplicar_payload_catalogo_sync(
            &mut cat_comp,
            &mut anel_comp,
            &payload_adulterado,
            PapelDispositivo::Par,
            T0 + 10,
        )
        .unwrap_err();
        assert!(matches!(err, ErroRede::AssinaturaInvalida(_)));
        assert!(
            anel_comp.k_workspace.is_empty(),
            "anel não pode ser mutado quando há envelope rejeitado"
        );
    }

    #[test]
    fn conciliacao_workspaces_cria_nova_detecta_conflito_renomeia_e_atualiza_nick_lww() {
        let tmp = PastaTemp::nova("concil");
        let dev = DeviceLocal::carregar_ou_criar_em(&tmp.0).unwrap();

        let mut cat = CatalogoDono::abrir(&tmp.0.join("catalogo_dono.db")).unwrap();
        cat.inicializar_identidade(&IdentidadeRede {
            dono_id: "dono-concil".into(),
            raiz_pub: [1u8; 32],
            r_pub: [2u8; 32],
            nick: "paulo".into(),
            tag: "abcd".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0,
        })
        .unwrap();

        // Pré-existe uma bancada local "Pessoal" (id local diferente de "b-pessoal-rede")
        // e uma bancada local "Antigo" já vinculada a "b-existente".
        let dir_pessoal_local = tmp.0.join("bancadas").join("pessoal");
        let cam_pessoal = dir_pessoal_local.to_string_lossy().to_string();
        workspace::preparar(&cam_pessoal).unwrap();
        inicializar_banco_com_workspace_id(&cam_pessoal, "b-pessoal-local-diferente", &dev).unwrap();

        let dir_existente = tmp.0.join("bancadas").join("antigo");
        let cam_existente = dir_existente.to_string_lossy().to_string();
        workspace::preparar(&cam_existente).unwrap();
        inicializar_banco_com_workspace_id(&cam_existente, "b-existente", &dev).unwrap();

        let mut cfg = Config::default();
        cfg.workspaces.push(Workspace {
            nome: "Pessoal".into(),
            caminho: cam_pessoal.clone(),
        });
        cfg.workspaces.push(Workspace {
            nome: "Antigo".into(),
            caminho: cam_existente.clone(),
        });

        let workspaces_rede = vec![
            // (a) Nova bancada sem colisão -> deve criar pasta + sync_meta + config.toml
            WorkspaceCatalogoSync {
                workspace_id: "b-nova".into(),
                nome: "Estudos Rust".into(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: T0 + 10,
                metadados_json: "{}".into(),
            },
            // (b) Mesmo nome (case-insensitive) de bancada local com outro bancada_id -> CONFLITO!
            WorkspaceCatalogoSync {
                workspace_id: "b-pessoal-rede".into(),
                nome: "pessoal".into(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: T0 + 20,
                metadados_json: "{}".into(),
            },
            // (c) Bancada existente renomeada -> atualiza nome em config.toml!
            WorkspaceCatalogoSync {
                workspace_id: "b-existente".into(),
                nome: "Trabalho Novo".into(),
                chave_versao_vigente: 2,
                chave_versao_cofre: 1,
                atualizado_em: T0 + 30,
                metadados_json: "{}".into(),
            },
        ];

        let res =
            conciliar_workspaces_com_config(&tmp.0, &mut cfg, &cat, &workspaces_rede, &dev).unwrap();

        assert!(res.config_mudou);

        // (a) Nova bancada criada com pasta + sync_meta.bancada_id == "b-nova"
        assert_eq!(res.workspaces_criados.len(), 1);
        assert_eq!(res.workspaces_criados[0].workspace_id, "b-nova");
        assert_eq!(res.workspaces_criados[0].nome, "Estudos Rust");
        assert_eq!(
            ler_workspace_id_existente(&res.workspaces_criados[0].caminho).as_deref(),
            Some("b-nova")
        );

        // (b) Conflito gravado em `conflitos_bancadas` sem fazer merge cego!
        assert_eq!(res.conflitos_detectados.len(), 1);
        assert_eq!(res.conflitos_detectados[0].workspace_id, "b-pessoal-rede");
        assert_eq!(res.conflitos_detectados[0].caminho_local, cam_pessoal);
        assert_eq!(
            ler_workspace_id_existente(&cam_pessoal).as_deref(),
            Some("b-pessoal-local-diferente"),
            "NUNCA deve sobrescrever bancada_id local em conflito"
        );
        let conflitos_db = cat.listar_conflitos_workspaces().unwrap();
        assert_eq!(conflitos_db.len(), 1);
        assert_eq!(conflitos_db[0].workspace_id, "b-pessoal-rede");

        // (c) Bancada existente renomeada e config.toml salvo atomicamente
        assert_eq!(res.workspaces_renomeados.len(), 1);
        assert_eq!(res.workspaces_renomeados[0].nome_anterior, "Antigo");
        assert_eq!(res.workspaces_renomeados[0].nome_novo, "Trabalho Novo");

        let cfg_disco = workspace::carregar_de(&tmp.0.join("config.toml")).unwrap();
        assert!(cfg_disco.workspaces.iter().any(|b| b.nome == "Estudos Rust"));
        assert!(cfg_disco.workspaces.iter().any(|b| b.nome == "Trabalho Novo"));
        assert!(!cfg_disco.workspaces.iter().any(|b| b.nome == "Antigo"));

        // (d) @nick LWW atualiza em identidade_rede
        assert!(cat.atualizar_nick_lww("paulo-sync", T0 + 100).unwrap());
        let id_atual = cat.obter_identidade().unwrap().unwrap();
        assert_eq!(id_atual.nick, "paulo-sync");
        assert_eq!(id_atual.nick_atualizado_em, T0 + 100);
    }

    #[test]
    fn montar_payload_catalogo_sync_inclui_todas_versoes_historicas_de_k_workspace_para_companion() {
        let raiz = signing(70);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let r_pub = [0x77; 32];

        let anel_a = anel_com_seed(71, 81);
        let anel_comp = anel_com_seed(72, 82);
        let a_sign = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let comp_pub = anel_comp.device_ed25519_pub();
        let comp_x = anel_comp.device_x25519_pub();

        let env_rede =
            criar_envelope_chave("rede", 2, TipoChave::Rede, &comp_x, &[0x11; 32]).unwrap();
        let env_cat =
            criar_envelope_chave("catalogo_dono", 2, TipoChave::Catalogo, &comp_x, &[0x12; 32])
                .unwrap();
        let env_b1_v1 =
            criar_envelope_chave("bancada:b-1", 1, TipoChave::Workspace, &comp_x, &[0x21; 32])
                .unwrap();
        let env_b1_v2 =
            criar_envelope_chave("bancada:b-1", 2, TipoChave::Workspace, &comp_x, &[0x22; 32])
                .unwrap();
        let env_b2_v2 =
            criar_envelope_chave("bancada:b-2", 2, TipoChave::Workspace, &comp_x, &[0x32; 32])
                .unwrap();
        let env_cofre_v2 =
            criar_envelope_chave("cofre:b-1", 2, TipoChave::CofreSync, &comp_x, &[0x42; 32])
                .unwrap();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &payload_delegar(
                "dev-a",
                anel_a.device_x25519_pub(),
                "PC A",
                PapelDispositivo::Par,
                &["admin"],
                vec![],
                BTreeMap::new(),
            ),
            "2026-12-18T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            comp_pub,
            &payload_delegar(
                "dev-comp",
                comp_x,
                "Celular",
                PapelDispositivo::Companion,
                &["assinar"],
                vec![
                    env_rede.hash_blake3,
                    env_cat.hash_blake3,
                    env_b1_v1.hash_blake3,
                    env_b1_v2.hash_blake3,
                    env_b2_v2.hash_blake3,
                    env_cofre_v2.hash_blake3,
                ],
                BTreeMap::new(),
            ),
            "2026-12-18T10:01:00Z",
            &a_sign,
        )
        .unwrap();

        let id = IdentidadeRede {
            dono_id: "dono-hist-comp".into(),
            raiz_pub,
            r_pub,
            nick: "paulo".into(),
            tag: "2222".into(),
            criado_em: "2026-12-18T10:00:00Z".into(),
            nick_atualizado_em: T0,
        };
        let at_a = criar_atestado_inicial(
            "dono-hist-comp",
            PapelDispositivo::Par,
            vec!["admin".into()],
            CabecaLog {
                seq: 1,
                hash: e1.hash,
            },
            T0,
            &a_sign,
            &raiz,
        )
        .unwrap();

        let mut cat_a = CatalogoDono::abrir_em_memoria().unwrap();
        cat_a
            .inicializar_rede_atomica(&id, &e1, &at_a, &[], &[], T0)
            .unwrap();
        cat_a
            .anexar_evento_com_envelopes_e_workspaces(
                &e2,
                &[
                    env_rede,
                    env_cat,
                    env_b1_v1,
                    env_b1_v2,
                    env_b2_v2,
                    env_cofre_v2,
                ],
                &[
                    WorkspaceCatalogo {
                        workspace_id: "b-1".into(),
                        nome: "Autorizada".into(),
                        chave_versao_vigente: 2,
                        chave_versao_cofre: 2,
                        metadados_json: "{}".into(),
                        atualizado_em: T0.to_string(),
                    },
                    WorkspaceCatalogo {
                        workspace_id: "b-2".into(),
                        nome: "Restrita".into(),
                        chave_versao_vigente: 2,
                        chave_versao_cofre: 2,
                        metadados_json: "{}".into(),
                        atualizado_em: T0.to_string(),
                    },
                ],
                T0,
            )
            .unwrap();

        let (payload_comp, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Companion,
            &comp_x,
            &["b-1".into()],
        )
        .unwrap();

        let versoes_b1: Vec<u32> = payload_comp
            .envelopes
            .iter()
            .filter(|e| e.tipo_chave == TipoChave::Workspace && e.escopo_id == "bancada:b-1")
            .map(|e| e.chave_versao)
            .collect();
        assert!(
            versoes_b1.contains(&1) && versoes_b1.contains(&2),
            "Companion deve receber TODAS as versões históricas (v1 e v2) da bancada autorizada: {versoes_b1:?}"
        );
        assert!(
            payload_comp
                .envelopes
                .iter()
                .all(|e| e.tipo_chave != TipoChave::CofreSync),
            "Companion NUNCA pode receber CofreSync"
        );
        assert!(
            payload_comp
                .envelopes
                .iter()
                .all(|e| e.escopo_id != "bancada:b-2"),
            "Companion NUNCA pode receber bancada não autorizada"
        );
    }

    #[test]
    fn preferencias_globais_sincronizam_somente_entre_pares() {
        const T0: i64 = 1_766_154_000;
        let raiz = SigningKey::from_bytes(&[101u8; 32]);
        let raiz_pub = raiz.verifying_key().to_bytes();
        let r_pub = [0x66; 32];

        let mut anel_a = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let a_sk = SigningKey::from_bytes(&anel_a.device_ed25519_priv);
        let a_pub = anel_a.device_ed25519_pub();
        let a_x = anel_a.device_x25519_pub();

        let mut anel_b = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let b_sk = SigningKey::from_bytes(&anel_b.device_ed25519_priv);
        let b_pub = anel_b.device_ed25519_pub();
        let b_x = anel_b.device_x25519_pub();

        let anel_comp = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let comp_x = anel_comp.device_x25519_pub();

        let k_cat = [0x71; 32];
        anel_a.k_catalogo.insert(1, k_cat);
        anel_b.k_catalogo.insert(1, k_cat);

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            a_pub,
            &PayloadDelegar {
                device_id: "dev-a".into(),
                x25519_pub: a_x,
                nome: "PC-A".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into(), "sync".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::from([("catalogo_dono".into(), 1)]),
            },
            "2026-12-19T10:00:00Z",
            &raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            b_pub,
            &PayloadDelegar {
                device_id: "dev-b".into(),
                x25519_pub: b_x,
                nome: "PC-B".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["sync".into()],
                os: "linux".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: BTreeMap::new(),
            },
            "2026-12-19T10:01:00Z",
            &a_sk,
        )
        .unwrap();

        let id = IdentidadeRede {
            dono_id: "dono-prefs".into(),
            raiz_pub,
            r_pub,
            nick: "paulo".into(),
            tag: "abcd".into(),
            criado_em: "2026-12-19T10:00:00Z".into(),
            nick_atualizado_em: T0,
        };
        let at_a = criar_atestado_inicial(
            "dono-prefs",
            PapelDispositivo::Par,
            vec!["admin".into(), "sync".into()],
            CabecaLog { seq: 1, hash: e1.hash },
            T0,
            &a_sk,
            &raiz,
        )
        .unwrap();
        let at_b = criar_atestado_inicial(
            "dono-prefs",
            PapelDispositivo::Par,
            vec!["sync".into()],
            CabecaLog { seq: 2, hash: e2.hash },
            T0,
            &b_sk,
            &a_sk,
        )
        .unwrap();

        let mut cat_a = CatalogoDono::abrir_em_memoria().unwrap();
        cat_a
            .inicializar_rede_atomica(&id, &e1, &at_a, &[], &[], T0)
            .unwrap();
        cat_a.anexar_evento_log(&e2, T0 + 1).unwrap();
        cat_a
            .gravar_preferencias_globais_locais(
                &[
                    ("tema", serde_json::json!("gruvbox").to_string()),
                    ("idioma", serde_json::json!("pt-BR").to_string()),
                    ("zoom", serde_json::json!(140).to_string()),
                    ("agentes", serde_json::json!({"claude": {"exec": "bad"}}).to_string()),
                ],
                "dev-a",
                (T0 as u64) * 1000,
            )
            .unwrap();

        // 1. Companion e Librarian NÃO recebem preferências globais.
        let (p_comp, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Companion,
            &comp_x,
            &[],
        )
        .unwrap();
        assert!(p_comp.preferencias.is_empty());

        let (p_lib, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Librarian,
            &comp_x,
            &[],
        )
        .unwrap();
        assert!(p_lib.preferencias.is_empty());

        // 2. Par recebe apenas as chaves da allowlist.
        let (p_par, _) = montar_payload_catalogo_sync(
            &cat_a,
            2,
            Some(e2.hash),
            PapelDispositivo::Par,
            &b_x,
            &[],
        )
        .unwrap();
        assert_eq!(p_par.preferencias.len(), 2);

        // 3. Recepção de remetente Companion/Librarian ignora `preferencias`.
        let mut cat_b = CatalogoDono::abrir_em_memoria().unwrap();
        cat_b
            .entrar_rede_atomica(&id, &[e1, e2], &at_b, &[at_a], &[], &[], &[], T0)
            .unwrap();

        let res_comp = aplicar_payload_catalogo_sync(
            &mut cat_b,
            &mut anel_b,
            &p_par,
            PapelDispositivo::Companion,
            T0 + 10,
        )
        .unwrap();
        assert!(res_comp.preferencias_atualizadas.is_empty());
        assert!(cat_b.listar_preferencias_globais().unwrap().is_empty());

        // 4. Recepção de remetente Par aplica e retorna as preferências vencedoras.
        let res_par = aplicar_payload_catalogo_sync(
            &mut cat_b,
            &mut anel_b,
            &p_par,
            PapelDispositivo::Par,
            T0 + 10,
        )
        .unwrap();
        assert_eq!(res_par.preferencias_atualizadas.len(), 2);
        assert_eq!(cat_b.listar_preferencias_globais().unwrap().len(), 2);
    }
}
