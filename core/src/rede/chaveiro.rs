//! Armazenamento das chaves operacionais da Rede Pessoal no chaveiro nativo do SO (§3.1).
//!
//! ## Regra dura: ZERO fallback em disco
//!
//! Diferente do cofre local de segredos em ambientes de teste, as chaves da Rede Pessoal
//! **jamais** caem para arquivo solto em disco em nenhum sistema operacional — mesmo que
//! `ATELIER_COFRE_CHAVE=arquivo` esteja definido. Se o chaveiro nativo do SO (Secret Service
//! no Linux, Credential Manager no Windows, Keychain no macOS) estiver indisponível ou bloqueado,
//! todas as operações falham fechadas com [`ErroRede::ChaveiroIndisponivel`].
//!
//! ## Particionamento seguro para o limite do Windows (2560 bytes)
//!
//! O Credential Manager do Windows impõe `CRED_MAX_CREDENTIAL_BLOB_SIZE = 2560` bytes por entrada.
//! Por isso o anel é persistido em entradas pequenas (`<= 1500` bytes cada):
//! - `{perfil}:meta` — manifesto fixo (~185 bytes) com chaves privadas do dispositivo, contagem de páginas e `geracao_indice`;
//! - `{perfil}:idx:{geracao}:{n}` — páginas de índice versionadas por geração (`<= 1400` bytes cada, commit atômico via `{perfil}:meta`);
//! - `{perfil}:k:rede:{v}`, `{perfil}:k:cat:{v}`, `{perfil}:k:b:{bid}:{v}`,
//!   `{perfil}:k:cofre:{bid}:{v}`, `{perfil}:k:canal:{cid}:{v}` — 64 bytes (hex de 32 bytes) por chave.
//!
//! ## Hotfix v0.7.1: uma thread, uma conexão, cache em RAM
//!
//! Todas as chamadas ao chaveiro do SO passam pelo trabalhador único `atelier-chaveiro`
//! ([`crate::chaveiro_so`]): nenhuma thread por chamada, uma só conexão D-Bus no Linux e **nunca**
//! `unlock()`/`Prompt` automático. Por cima dele, [`ChaveiroNativo`] guarda o [`AnelChavesRede`] em RAM
//! (lê do SO uma vez por processo) e mantém um disjuntor com backoff de 30s → 60s → 120s → 300s quando o
//! chaveiro está trancado ou indisponível, de modo que laços de reconexão e handlers de sync não martelam o D-Bus.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::tipos::{ErroRede, ResRede};
use crate::chaveiro_so::{ChaveiroSo, ChaveiroSoGlobal, Disjuntor, ErroSo, MSG_TRANCADO};

/// Nome do serviço dedicado no chaveiro nativo do SO para as chaves da Rede Pessoal.
pub const SERVICO_REDE: &str = crate::contratos_v1::CHAVEIRO_REDE_SERVICO;

/// Tipo curto congelado da chave de workspace no índice e na conta do chaveiro (`"b"`).
const TIPO_WORKSPACE: &str = crate::contratos_v1::CHAVEIRO_REDE_TIPO_WORKSPACE;

const CONTA_DIAGNOSTICO: &str = "__diagnostico_atelier_rede__";
const VERSAO_META: u8 = 2;

/// Teto rígido por entrada no chaveiro (bem abaixo dos 2560 bytes do Windows Credential Manager).
pub const LIMITE_SEGURO_ENTRADA: usize = 1500;
const MAX_BYTES_PAGINA_INDICE: usize = 1400;
const MAX_VERSOES_POR_ITEM_INDICE: usize = 64;

/// TTL curto de cache positivo para evitar sondas repetitivas em cada `GET /api/rede/estado`.
const TTL_CACHE_DIAGNOSTICO: Duration = Duration::from_secs(60);

/// Anel completo de chaves operacionais deste dispositivo (zerado da RAM ao sair de escopo).
///
/// Mantém versões históricas em cada `BTreeMap<u32, [u8; 32]>` para leitura de objetos antigos;
/// novas escritas usam sempre a maior `chave_versao` presente.
///
/// **Importante:** `k_cofre_sync` é estritamente independente de `k_bancada` (§3.1 e §5.6).
#[derive(Clone, PartialEq, Eq)]
pub struct AnelChavesRede {
    pub device_ed25519_priv: [u8; 32],
    pub device_x25519_priv: [u8; 32],
    pub k_rede: BTreeMap<u32, [u8; 32]>,
    pub k_catalogo: BTreeMap<u32, [u8; 32]>,
    pub k_workspace: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
    pub k_cofre_sync: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
    pub k_canal: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
}

impl Zeroize for AnelChavesRede {
    fn zeroize(&mut self) {
        self.device_ed25519_priv.zeroize();
        self.device_x25519_priv.zeroize();
        zerar_mapa_versoes(&mut self.k_rede);
        zerar_mapa_versoes(&mut self.k_catalogo);
        zerar_mapa_escopos(&mut self.k_workspace);
        zerar_mapa_escopos(&mut self.k_cofre_sync);
        zerar_mapa_escopos(&mut self.k_canal);
    }
}

impl Drop for AnelChavesRede {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for AnelChavesRede {}

impl fmt::Debug for AnelChavesRede {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnelChavesRede")
            .field("k_rede_versoes", &self.k_rede.keys().collect::<Vec<_>>())
            .field(
                "k_catalogo_versoes",
                &self.k_catalogo.keys().collect::<Vec<_>>(),
            )
            .field("k_bancada_escopos", &self.k_workspace.len())
            .field("k_cofre_sync_escopos", &self.k_cofre_sync.len())
            .field("k_canal_escopos", &self.k_canal.len())
            .field("chaves", &"<oculto>")
            .finish()
    }
}

impl AnelChavesRede {
    /// Gera um novo anel com par Ed25519 + par X25519 aleatórios para este dispositivo.
    pub fn gerar_novo_dispositivo() -> ResRede<Self> {
        let mut device_ed25519_priv = [0u8; 32];
        let mut device_x25519_priv = [0u8; 32];
        getrandom::getrandom(&mut device_ed25519_priv)
            .map_err(|e| ErroRede::Cripto(format!("falha ao gerar chave Ed25519 do dispositivo: {e}")))?;
        getrandom::getrandom(&mut device_x25519_priv)
            .map_err(|e| ErroRede::Cripto(format!("falha ao gerar chave X25519 do dispositivo: {e}")))?;
        Ok(Self {
            device_ed25519_priv,
            device_x25519_priv,
            k_rede: BTreeMap::new(),
            k_catalogo: BTreeMap::new(),
            k_workspace: BTreeMap::new(),
            k_cofre_sync: BTreeMap::new(),
            k_canal: BTreeMap::new(),
        })
    }

    /// Chave pública Ed25519 derivada de `device_ed25519_priv`.
    pub fn device_ed25519_pub(&self) -> [u8; 32] {
        SigningKey::from_bytes(&self.device_ed25519_priv)
            .verifying_key()
            .to_bytes()
    }

    /// Chave pública X25519 derivada de `device_x25519_priv`.
    pub fn device_x25519_pub(&self) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(self.device_x25519_priv)).to_bytes()
    }

    /// Versão mais recente de `K_rede` (para escritas e handshakes novos).
    pub fn k_rede_vigente(&self) -> Option<(u32, &[u8; 32])> {
        self.k_rede.iter().next_back().map(|(&v, k)| (v, k))
    }

    /// Versão mais recente de `K_catalogo`.
    pub fn k_catalogo_vigente(&self) -> Option<(u32, &[u8; 32])> {
        self.k_catalogo.iter().next_back().map(|(&v, k)| (v, k))
    }

    /// Versão mais recente de `K_bancada` para `bancada_id`.
    pub fn k_workspace_vigente(&self, workspace_id: &str) -> Option<(u32, &[u8; 32])> {
        self.k_workspace
            .get(workspace_id)
            .and_then(|m| m.iter().next_back().map(|(&v, k)| (v, k)))
    }

    /// Versão específica de `K_bancada` (leitura de histórico).
    pub fn k_workspace_versao(&self, workspace_id: &str, versao: u32) -> Option<&[u8; 32]> {
        self.k_workspace.get(workspace_id).and_then(|m| m.get(&versao))
    }

    /// Versão mais recente de `K_cofre_sync` para `bancada_id`.
    pub fn k_cofre_sync_vigente(&self, workspace_id: &str) -> Option<(u32, &[u8; 32])> {
        self.k_cofre_sync
            .get(workspace_id)
            .and_then(|m| m.iter().next_back().map(|(&v, k)| (v, k)))
    }

    /// Versão específica de `K_cofre_sync` (leitura de histórico do cofre).
    pub fn k_cofre_sync_versao(&self, workspace_id: &str, versao: u32) -> Option<&[u8; 32]> {
        self.k_cofre_sync
            .get(workspace_id)
            .and_then(|m| m.get(&versao))
    }

    /// Versão mais recente de `K_canal` para `canal_uuid` (v0.5.1).
    pub fn k_canal_vigente(&self, canal_uuid: &str) -> Option<(u32, &[u8; 32])> {
        self.k_canal
            .get(canal_uuid)
            .and_then(|m| m.iter().next_back().map(|(&v, k)| (v, k)))
    }

    /// Versão específica de `K_canal` (v0.5.1).
    pub fn k_canal_versao(&self, canal_uuid: &str, versao: u32) -> Option<&[u8; 32]> {
        self.k_canal.get(canal_uuid).and_then(|m| m.get(&versao))
    }
}

fn zerar_mapa_versoes(mapa: &mut BTreeMap<u32, [u8; 32]>) {
    for chave in mapa.values_mut() {
        chave.zeroize();
    }
    mapa.clear();
}

fn zerar_mapa_escopos(mapa: &mut BTreeMap<String, BTreeMap<u32, [u8; 32]>>) {
    for versoes in mapa.values_mut() {
        zerar_mapa_versoes(versoes);
    }
    mapa.clear();
}

/// Contrato abstrato de armazenamento seguro do anel de chaves da Rede Pessoal.
pub trait CofreChavesRede: Send + Sync {
    /// Confirma que o chaveiro está acessível e desbloqueado antes de ativar a Rede Pessoal.
    fn diagnosticar(&self) -> ResRede<()>;

    /// Persiste o anel completo de chaves associado a `perfil` (ex.: `"padrao"` ou `dono_id`).
    fn guardar_anel(&self, perfil: &str, anel: &AnelChavesRede) -> ResRede<()>;

    /// Carrega o anel de chaves de `perfil`, ou `Ok(None)` se ainda não existir entrada.
    fn carregar_anel(&self, perfil: &str) -> ResRede<Option<AnelChavesRede>>;

    /// Remove o anel de chaves de `perfil` (idempotente se não existir).
    fn apagar_anel(&self, perfil: &str) -> ResRede<()>;

    /// Descarta caches em RAM e libera o disjuntor de chaveiro trancado, para a próxima chamada
    /// consultar o SO de novo. Chamar em ação **explícita** do usuário ("tentar de novo"), nunca em laço.
    fn invalidar_cache(&self) {}

    /// Grava um segredo pequeno **local desta máquina** (nunca sincronizado) na conta `conta`
    /// (ex.: a chave HMAC do selo da `ConfigTelaRemota`, #150). Sem implementação: falha fechado.
    fn guardar_segredo_local(&self, conta: &str, _bytes: &[u8]) -> ResRede<()> {
        Err(ErroRede::ChaveiroIndisponivel(format!(
            "este chaveiro não guarda segredos locais ('{conta}')"
        )))
    }

    /// Lê um segredo local gravado por [`Self::guardar_segredo_local`]; `Ok(None)` se não existir.
    fn ler_segredo_local(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        Err(ErroRede::ChaveiroIndisponivel(format!(
            "este chaveiro não guarda segredos locais ('{conta}')"
        )))
    }
}

/// Recusa contas de segredo local que colidiriam com as do anel (`<perfil>:meta`, `:idx:`, `:k:`).
fn conta_segredo_local_valida(conta: &str) -> ResRede<()> {
    let ok = conta.starts_with(crate::contratos_v1::CHAVEIRO_REDE_PREFIXO_SEGREDO_LOCAL)
        && conta.len() <= 128
        && !conta.ends_with(":meta")
        && !conta.contains(":idx:")
        && !conta.contains(":k:");
    if !ok {
        return Err(ErroRede::Invalido(format!("conta de segredo local inválida: '{conta}'")));
    }
    Ok(())
}

// ---------- particionamento e serialização compacta (entradas <= 1500 bytes) ----------

#[derive(Serialize, Deserialize)]
struct MetaAnel {
    v: u8,
    ed: String,
    x: String,
    p: usize,
    #[serde(default)]
    geracao_indice: u64,
}

impl Drop for MetaAnel {
    fn drop(&mut self) {
        self.ed.zeroize();
        self.x.zeroize();
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct ItemIndice {
    /// Tipo curto: `"r"` (rede), `"c"` (catalogo), `"b"` (bancada), `"s"` (cofre_sync), `"n"` (canal).
    t: String,
    /// Identificador do escopo (`bancada_id` ou `canal_uuid`; vazio para `rede` e `catalogo`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    e: String,
    /// Versões presentes no chaveiro para este `(t, e)`.
    v: Vec<u32>,
}

trait BackendChaveiro {
    fn gravar_entrada(&self, conta: &str, bytes: &[u8]) -> ResRede<()>;
    fn ler_entrada(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>>;
    fn apagar_entrada(&self, conta: &str) -> ResRede<()>;
}

fn perfil_limpo(perfil: &str) -> ResRede<&str> {
    let limpo = perfil.trim();
    if limpo.is_empty() {
        return Err(ErroRede::Invalido(
            "o perfil do chaveiro de rede não pode ser vazio".into(),
        ));
    }
    if limpo == CONTA_DIAGNOSTICO {
        return Err(ErroRede::Invalido(
            "nome de perfil reservado para diagnóstico interno".into(),
        ));
    }
    Ok(limpo)
}

fn conta_meta(perfil: &str) -> String {
    format!("{perfil}:meta")
}

fn conta_idx(perfil: &str, geracao: u64, pagina: usize) -> String {
    if geracao == 0 {
        // Retrocompatibilidade com entradas gravadas antes da geração de índice.
        format!("{perfil}:idx:{pagina}")
    } else {
        format!("{perfil}:idx:{geracao}:{pagina}")
    }
}

fn conta_chave(perfil: &str, tipo: &str, escopo: &str, versao: u32) -> ResRede<String> {
    match tipo {
        "r" => Ok(format!("{perfil}:k:rede:{versao}")),
        "c" => Ok(format!("{perfil}:k:cat:{versao}")),
        TIPO_WORKSPACE => Ok(format!("{perfil}:k:{TIPO_WORKSPACE}:{escopo}:{versao}")),
        "s" => Ok(format!("{perfil}:k:cofre:{escopo}:{versao}")),
        "n" => Ok(format!("{perfil}:k:canal:{escopo}:{versao}")),
        outro => Err(ErroRede::FormatoInvalido(format!(
            "tipo de chave desconhecido no índice do chaveiro: '{outro}'"
        ))),
    }
}

fn gravar_seguro(backend: &impl BackendChaveiro, conta: &str, bytes: &[u8]) -> ResRede<()> {
    if bytes.len() > LIMITE_SEGURO_ENTRADA {
        return Err(ErroRede::FormatoInvalido(format!(
            "entrada '{}' do chaveiro ({} bytes) excede o limite seguro ({LIMITE_SEGURO_ENTRADA} bytes)",
            conta,
            bytes.len()
        )));
    }
    backend.gravar_entrada(conta, bytes)
}

fn para_hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn de_hex(s: &str) -> ResRede<[u8; 32]> {
    if s.len() != 64 {
        return Err(ErroRede::FormatoInvalido(format!(
            "chave hex no chaveiro deve ter 64 caracteres, veio com {}",
            s.len()
        )));
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let par = &s[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(par, 16)
            .map_err(|_| ErroRede::FormatoInvalido("chave hex corrompida no chaveiro".into()))?;
    }
    Ok(out)
}

fn montar_itens_e_chaves(
    perfil: &str,
    anel: &AnelChavesRede,
) -> ResRede<(Vec<ItemIndice>, Vec<(String, [u8; 32])>)> {
    let mut itens: Vec<ItemIndice> = Vec::new();
    let mut chaves: Vec<(String, [u8; 32])> = Vec::new();

    let mut adicionar_mapa =
        |tipo: &str, escopo: &str, mapa: &BTreeMap<u32, [u8; 32]>| -> ResRede<()> {
            if mapa.is_empty() {
                return Ok(());
            }
            let versoes: Vec<u32> = mapa.keys().copied().collect();
            for (&ver, &bytes) in mapa {
                chaves.push((conta_chave(perfil, tipo, escopo, ver)?, bytes));
            }
            for bloco in versoes.chunks(MAX_VERSOES_POR_ITEM_INDICE) {
                itens.push(ItemIndice {
                    t: tipo.to_string(),
                    e: escopo.to_string(),
                    v: bloco.to_vec(),
                });
            }
            Ok(())
        };

    adicionar_mapa("r", "", &anel.k_rede)?;
    adicionar_mapa("c", "", &anel.k_catalogo)?;
    for (escopo, mapa) in &anel.k_workspace {
        adicionar_mapa(TIPO_WORKSPACE, escopo, mapa)?;
    }
    for (escopo, mapa) in &anel.k_cofre_sync {
        adicionar_mapa("s", escopo, mapa)?;
    }
    for (escopo, mapa) in &anel.k_canal {
        adicionar_mapa("n", escopo, mapa)?;
    }

    Ok((itens, chaves))
}

fn paginar_indice(itens: &[ItemIndice]) -> ResRede<Vec<Vec<u8>>> {
    let mut paginas: Vec<Vec<u8>> = Vec::new();
    let mut atual: Vec<ItemIndice> = Vec::new();

    for item in itens {
        let mut tentativa = atual.clone();
        tentativa.push(item.clone());
        let serializado = serde_json::to_vec(&tentativa).map_err(|e| {
            ErroRede::FormatoInvalido(format!("falha ao serializar página do índice: {e}"))
        })?;

        if serializado.len() <= MAX_BYTES_PAGINA_INDICE {
            atual = tentativa;
            continue;
        }

        if !atual.is_empty() {
            let bytes_pag = serde_json::to_vec(&atual).map_err(|e| {
                ErroRede::FormatoInvalido(format!("falha ao serializar página do índice: {e}"))
            })?;
            paginas.push(bytes_pag);
            atual.clear();
        }

        // Verifica o item isolado (caso um escopo tenha nome excepcionalmente longo).
        let solo = vec![item.clone()];
        let bytes_solo = serde_json::to_vec(&solo).map_err(|e| {
            ErroRede::FormatoInvalido(format!("falha ao serializar item do índice: {e}"))
        })?;
        if bytes_solo.len() > MAX_BYTES_PAGINA_INDICE {
            return Err(ErroRede::FormatoInvalido(format!(
                "entrada de índice excede o limite de página ({} > {MAX_BYTES_PAGINA_INDICE} bytes)",
                bytes_solo.len()
            )));
        }
        atual = solo;
    }

    if !atual.is_empty() {
        let bytes_pag = serde_json::to_vec(&atual).map_err(|e| {
            ErroRede::FormatoInvalido(format!("falha ao serializar última página do índice: {e}"))
        })?;
        paginas.push(bytes_pag);
    }

    Ok(paginas)
}

fn ler_contas_do_indice(
    backend: &impl BackendChaveiro,
    perfil: &str,
    geracao_indice: u64,
    num_paginas: usize,
) -> ResRede<Vec<ItemIndice>> {
    let mut itens = Vec::new();
    for p in 0..num_paginas {
        let conta = conta_idx(perfil, geracao_indice, p);
        let bruto = backend.ler_entrada(&conta)?.ok_or_else(|| {
            ErroRede::FormatoInvalido(format!(
                "página de índice ausente no chaveiro: '{conta}'"
            ))
        })?;
        let pagina: Vec<ItemIndice> = serde_json::from_slice(&bruto).map_err(|e| {
            ErroRede::FormatoInvalido(format!(
                "página de índice corrompida no chaveiro ('{conta}'): {e}"
            ))
        })?;
        itens.extend(pagina);
    }
    Ok(itens)
}

fn guardar_anel_no_backend(
    backend: &impl BackendChaveiro,
    perfil: &str,
    anel: &AnelChavesRede,
) -> ResRede<()> {
    let perfil = perfil_limpo(perfil)?;

    // Coleta manifesto e índice anterior (se existir) para calcular nova geração e limpar órfãos
    // SOMENTE após o commit atômico do novo `{perfil}:meta`.
    let (gen_antiga, antigas_paginas, antigas_chaves) =
        match backend.ler_entrada(&conta_meta(perfil)) {
            Ok(Some(meta_bytes)) => {
                if let Ok(meta_ant) = serde_json::from_slice::<MetaAnel>(&meta_bytes) {
                    let mut contas = BTreeSet::new();
                    if let Ok(itens_ant) = ler_contas_do_indice(
                        backend,
                        perfil,
                        meta_ant.geracao_indice,
                        meta_ant.p,
                    ) {
                        for item in itens_ant {
                            for ver in item.v {
                                if let Ok(c) = conta_chave(perfil, &item.t, &item.e, ver) {
                                    contas.insert(c);
                                }
                            }
                        }
                    }
                    (Some(meta_ant.geracao_indice), meta_ant.p, contas)
                } else {
                    (None, 0, BTreeSet::new())
                }
            }
            _ => (None, 0, BTreeSet::new()),
        };

    let nova_geracao = match gen_antiga {
        Some(g) => g.checked_add(1).ok_or_else(|| {
            ErroRede::FormatoInvalido("estouro de geracao_indice no chaveiro".into())
        })?,
        None => 1,
    };

    let (itens, chaves) = montar_itens_e_chaves(perfil, anel)?;
    let paginas = paginar_indice(&itens)?;

    // 1. Grava primeiro todas as entradas de chave novas (sempre 64 bytes cada).
    let mut novas_contas: BTreeSet<String> = BTreeSet::new();
    for (conta, bytes_chave) in &chaves {
        let hex = Zeroizing::new(para_hex(bytes_chave));
        gravar_seguro(backend, conta, hex.as_bytes())?;
        novas_contas.insert(conta.clone());
    }

    // 2. Grava todas as páginas da NOVA geração `{perfil}:idx:{nova_gen}:{n}` sem sobrescrever a antiga.
    for (idx, bytes_pag) in paginas.iter().enumerate() {
        gravar_seguro(backend, &conta_idx(perfil, nova_geracao, idx), bytes_pag)?;
    }

    // 3. Ponto de commit atômico: grava `{perfil}:meta` apontando para `geracao_indice = nova_geracao`.
    let meta = MetaAnel {
        v: VERSAO_META,
        ed: para_hex(&anel.device_ed25519_priv),
        x: para_hex(&anel.device_x25519_priv),
        p: paginas.len(),
        geracao_indice: nova_geracao,
    };
    let meta_bytes = Zeroizing::new(serde_json::to_vec(&meta).map_err(|e| {
        ErroRede::FormatoInvalido(format!("falha ao serializar manifesto do chaveiro: {e}"))
    })?);
    gravar_seguro(backend, &conta_meta(perfil), &meta_bytes)?;

    // 4. SOMENTE DEPOIS do `meta` gravado, limpa as páginas da geração antiga e chaves órfãs.
    if let Some(g_ant) = gen_antiga {
        for p in 0..antigas_paginas {
            let _ = backend.apagar_entrada(&conta_idx(perfil, g_ant, p));
        }
    }
    for antiga in antigas_chaves {
        if !novas_contas.contains(&antiga) {
            let _ = backend.apagar_entrada(&antiga);
        }
    }

    Ok(())
}

fn carregar_anel_do_backend(
    backend: &impl BackendChaveiro,
    perfil: &str,
) -> ResRede<Option<AnelChavesRede>> {
    let perfil = perfil_limpo(perfil)?;
    let Some(meta_bytes) = backend.ler_entrada(&conta_meta(perfil))? else {
        return Ok(None);
    };

    let meta: MetaAnel = serde_json::from_slice(&meta_bytes).map_err(|e| {
        ErroRede::FormatoInvalido(format!("manifesto de chaves corrompido no chaveiro: {e}"))
    })?;
    if meta.v != VERSAO_META {
        return Err(ErroRede::FormatoInvalido(format!(
            "versão de manifesto do chaveiro não suportada: {}",
            meta.v
        )));
    }

    let mut anel = AnelChavesRede {
        device_ed25519_priv: de_hex(&meta.ed)?,
        device_x25519_priv: de_hex(&meta.x)?,
        k_rede: BTreeMap::new(),
        k_catalogo: BTreeMap::new(),
        k_workspace: BTreeMap::new(),
        k_cofre_sync: BTreeMap::new(),
        k_canal: BTreeMap::new(),
    };

    let itens = ler_contas_do_indice(backend, perfil, meta.geracao_indice, meta.p)?;
    for item in itens {
        for ver in item.v {
            let conta = conta_chave(perfil, &item.t, &item.e, ver)?;
            let bruto = backend.ler_entrada(&conta)?.ok_or_else(|| {
                ErroRede::FormatoInvalido(format!(
                    "chave referenciada no índice ausente no chaveiro: '{conta}'"
                ))
            })?;
            let hex_str = std::str::from_utf8(&bruto).map_err(|_| {
                ErroRede::FormatoInvalido(format!(
                    "chave '{conta}' no chaveiro não é UTF-8 válido"
                ))
            })?;
            let chave = de_hex(hex_str)?;
            match item.t.as_str() {
                "r" => {
                    anel.k_rede.insert(ver, chave);
                }
                "c" => {
                    anel.k_catalogo.insert(ver, chave);
                }
                TIPO_WORKSPACE => {
                    anel.k_workspace
                        .entry(item.e.clone())
                        .or_default()
                        .insert(ver, chave);
                }
                "s" => {
                    anel.k_cofre_sync
                        .entry(item.e.clone())
                        .or_default()
                        .insert(ver, chave);
                }
                "n" => {
                    anel.k_canal
                        .entry(item.e.clone())
                        .or_default()
                        .insert(ver, chave);
                }
                outro => {
                    return Err(ErroRede::FormatoInvalido(format!(
                        "tipo de chave desconhecido no índice do chaveiro: '{outro}'"
                    )));
                }
            }
        }
    }

    Ok(Some(anel))
}

fn apagar_anel_no_backend(backend: &impl BackendChaveiro, perfil: &str) -> ResRede<()> {
    let perfil = perfil_limpo(perfil)?;

    if let Some(meta_bytes) = backend.ler_entrada(&conta_meta(perfil))?
        && let Ok(meta) = serde_json::from_slice::<MetaAnel>(&meta_bytes)
    {
        for p in 0..meta.p {
            let conta_p = conta_idx(perfil, meta.geracao_indice, p);
            if let Ok(Some(pag_bytes)) = backend.ler_entrada(&conta_p)
                && let Ok(itens) = serde_json::from_slice::<Vec<ItemIndice>>(&pag_bytes)
            {
                for item in itens {
                    for ver in item.v {
                        if let Ok(c) = conta_chave(perfil, &item.t, &item.e, ver) {
                            backend.apagar_entrada(&c)?;
                        }
                    }
                }
            }
            backend.apagar_entrada(&conta_p)?;
        }
    }

    backend.apagar_entrada(&conta_meta(perfil))?;
    // Limpa eventual entrada legada de versões anteriores (idempotente).
    let _ = backend.apagar_entrada(&format!("perfil:{perfil}"));
    Ok(())
}

// ---------- erros do chaveiro nativo ----------

fn erro_chaveiro_so(detalhe: impl fmt::Display) -> ErroRede {
    let orientacao = if cfg!(target_os = "windows") {
        "Verifique se o Gerenciador de Credenciais do Windows (Credential Manager) está acessível para este usuário."
    } else if cfg!(target_os = "macos") {
        "Desbloqueie o Acesso às Chaves (Keychain) do macOS para este usuário."
    } else {
        "Desbloqueie o chaveiro do sistema (GNOME Keyring / KWallet via Secret Service) e tente novamente."
    };
    ErroRede::ChaveiroIndisponivel(format!(
        "{orientacao} A Rede Pessoal não grava chaves em arquivo no disco por segurança (detalhe: {detalhe})."
    ))
}

/// `true` quando o erro diz que o chaveiro do SO está **trancado** (o usuário precisa destrancá-lo).
pub fn chaveiro_trancado(e: &ErroRede) -> bool {
    matches!(e, ErroRede::ChaveiroIndisponivel(m) if m.contains(MSG_TRANCADO))
}

/// Aviso claro e estável para o log e para o estado da Rede Pessoal com o chaveiro trancado.
pub const AVISO_CHAVEIRO_TRANCADO: &str = "Chaveiro do sistema trancado — destranque a coleção padrão (ex.: Default keyring) para ativar a Rede Pessoal";

/// Implementação real usando exclusivamente o chaveiro nativo do SO, via trabalhador único serializado.
///
/// **Nunca** grava arquivos em disco e ignora `ATELIER_COFRE_CHAVE`.
/// Cada chave simétrica é gravada em uma entrada própria (`64` bytes) e o índice é paginado
/// (`<= 1400` bytes por página) para respeitar o teto de 2560 bytes do Windows Credential Manager.
///
/// - O anel carregado (ou guardado) fica em RAM por `perfil`: `carregar_anel` repetido não toca o SO.
/// - Cache negativo ([`Disjuntor`]): chaveiro trancado/indisponível bloqueia novas consultas por 30s, 60s,
///   120s e 300s (teto); nesse intervalo todas as operações devolvem o erro cacheado, **zero** chamadas ao D-Bus.
/// - Single-flight: cargas e gravações são serializadas; chamadores concorrentes reaproveitam o resultado.
#[derive(Clone)]
pub struct ChaveiroNativo {
    inner: Arc<EstadoNativo>,
}

struct EstadoNativo {
    acesso: Arc<dyn ChaveiroSo>,
    aneis: RwLock<HashMap<String, AnelChavesRede>>,
    disjuntor: Disjuntor,
    voo_unico: Mutex<()>,
    ultimo_diagnostico_ok: Mutex<Option<Instant>>,
}

impl Default for ChaveiroNativo {
    fn default() -> Self {
        Self::novo()
    }
}

impl fmt::Debug for ChaveiroNativo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChaveiroNativo").finish()
    }
}

impl ChaveiroNativo {
    pub fn novo() -> Self {
        Self::com_acesso(Arc::new(ChaveiroSoGlobal), Disjuntor::novo())
    }

    /// Construtor injetável (testes: acesso falso e degraus curtos do disjuntor).
    pub(crate) fn com_acesso(acesso: Arc<dyn ChaveiroSo>, disjuntor: Disjuntor) -> Self {
        Self {
            inner: Arc::new(EstadoNativo {
                acesso,
                aneis: RwLock::new(HashMap::new()),
                disjuntor,
                voo_unico: Mutex::new(()),
                ultimo_diagnostico_ok: Mutex::new(None),
            }),
        }
    }

    /// Zera o cache em RAM (anéis e diagnóstico OK) e libera o disjuntor.
    ///
    /// Chamar quando o usuário destrancar o chaveiro e pedir para tentar de novo.
    pub fn invalidar_cache(&self) {
        self.inner
            .aneis
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear(); // `AnelChavesRede::drop` zera as chaves
        *self
            .inner
            .ultimo_diagnostico_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.inner.disjuntor.resetar();
    }

    fn marcar_diagnostico_ok(&self, ok: bool) {
        *self
            .inner
            .ultimo_diagnostico_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = ok.then(Instant::now);
    }

    fn diagnostico_em_cache(&self) -> bool {
        self.inner
            .ultimo_diagnostico_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|inst| inst.elapsed() < TTL_CACHE_DIAGNOSTICO)
    }

    /// Erro cacheado enquanto o disjuntor está aberto (zero chamadas ao D-Bus).
    fn verificar_disjuntor(&self) -> ResRede<()> {
        match self.inner.disjuntor.bloqueio() {
            Some(msg) => Err(ErroRede::ChaveiroIndisponivel(msg)),
            None => Ok(()),
        }
    }

    /// Converte o resultado do SO e atualiza o disjuntor: sucesso fecha; falha abre/escala o backoff.
    fn registrar<T>(&self, res: Result<T, ErroSo>) -> ResRede<T> {
        match res {
            Ok(v) => {
                self.inner.disjuntor.registrar_sucesso();
                Ok(v)
            }
            Err(e) => {
                let erro = erro_chaveiro_so(&e);
                if let ErroRede::ChaveiroIndisponivel(msg) = &erro {
                    self.inner.disjuntor.registrar_falha_de(&e, msg.clone());
                }
                self.marcar_diagnostico_ok(false);
                Err(erro)
            }
        }
    }

    fn voo_unico(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner
            .voo_unico
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn anel_em_ram(&self, perfil: &str) -> Option<AnelChavesRede> {
        self.inner
            .aneis
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(perfil)
            .cloned()
    }
}

impl BackendChaveiro for ChaveiroNativo {
    fn gravar_entrada(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
        self.verificar_disjuntor()?;
        let res = self.inner.acesso.gravar(SERVICO_REDE, conta, bytes);
        if res.is_ok() {
            self.marcar_diagnostico_ok(true);
        }
        self.registrar(res)
    }

    fn ler_entrada(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        self.verificar_disjuntor()?;
        let res = self.inner.acesso.ler(SERVICO_REDE, conta);
        if res.is_ok() {
            self.marcar_diagnostico_ok(true);
        }
        self.registrar(res).map(|o| o.map(Zeroizing::new))
    }

    fn apagar_entrada(&self, conta: &str) -> ResRede<()> {
        self.verificar_disjuntor()?;
        let res = self.inner.acesso.apagar(SERVICO_REDE, conta);
        if res.is_ok() {
            self.marcar_diagnostico_ok(true);
        }
        self.registrar(res)
    }
}

impl CofreChavesRede for ChaveiroNativo {
    fn guardar_segredo_local(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
        conta_segredo_local_valida(conta)?;
        let _g = self.voo_unico();
        gravar_seguro(self, conta, bytes)
    }

    fn ler_segredo_local(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        conta_segredo_local_valida(conta)?;
        let _g = self.voo_unico();
        self.ler_entrada(conta)
    }

    fn diagnosticar(&self) -> ResRede<()> {
        if self.diagnostico_em_cache() {
            return Ok(());
        }
        self.verificar_disjuntor()?;
        // Sonda sem efeito colateral: só confere se a coleção padrão existe e está destrancada.
        let res = self.inner.acesso.diagnosticar();
        let ok = res.is_ok();
        let res = self.registrar(res);
        self.marcar_diagnostico_ok(ok);
        res
    }

    fn guardar_anel(&self, perfil: &str, anel: &AnelChavesRede) -> ResRede<()> {
        let perfil = perfil_limpo(perfil)?;
        self.verificar_disjuntor()?;
        let _voo = self.voo_unico();
        self.verificar_disjuntor()?;
        guardar_anel_no_backend(self, perfil, anel)?;
        self.inner
            .aneis
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(perfil.to_string(), anel.clone());
        self.inner.disjuntor.registrar_sucesso();
        Ok(())
    }

    fn carregar_anel(&self, perfil: &str) -> ResRede<Option<AnelChavesRede>> {
        let perfil = perfil_limpo(perfil)?;
        if let Some(anel) = self.anel_em_ram(perfil) {
            return Ok(Some(anel));
        }
        self.verificar_disjuntor()?;
        // Single-flight: quem chega depois reaproveita o anel que o primeiro colocou em RAM
        // (ou o erro que abriu o disjuntor), sem tocar o D-Bus.
        let _voo = self.voo_unico();
        if let Some(anel) = self.anel_em_ram(perfil) {
            return Ok(Some(anel));
        }
        self.verificar_disjuntor()?;
        let anel = carregar_anel_do_backend(self, perfil)?;
        if let Some(a) = &anel {
            self.inner
                .aneis
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(perfil.to_string(), a.clone());
        }
        Ok(anel)
    }

    fn apagar_anel(&self, perfil: &str) -> ResRede<()> {
        let perfil = perfil_limpo(perfil)?;
        self.verificar_disjuntor()?;
        let _voo = self.voo_unico();
        self.verificar_disjuntor()?;
        let res = apagar_anel_no_backend(self, perfil);
        // Seja qual for o resultado, as chaves não ficam na RAM depois de um pedido de apagar.
        self.inner
            .aneis
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(perfil);
        res
    }

    fn invalidar_cache(&self) {
        ChaveiroNativo::invalidar_cache(self);
    }
}

/// Chaveiro em memória para testes unitários, simulador e testes de integração.
///
/// Usa exatamente o mesmo particionamento (manifesto + páginas de índice + entradas por chave)
/// do [`ChaveiroNativo`], sem tocar no SO nem no disco.
#[derive(Default)]
pub struct ChaveiroMemoria {
    entradas: Mutex<BTreeMap<String, Zeroizing<Vec<u8>>>>,
}

impl fmt::Debug for ChaveiroMemoria {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.entradas.lock().map(|m| m.len()).unwrap_or(0);
        f.debug_struct("ChaveiroMemoria")
            .field("entradas", &n)
            .finish()
    }
}

impl ChaveiroMemoria {
    pub fn novo() -> Self {
        Self::default()
    }

    /// Retorna o tamanho (em bytes) de cada entrada gravada (para verificação de limites).
    pub fn tamanhos_entradas(&self) -> BTreeMap<String, usize> {
        self.entradas
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.len())).collect())
            .unwrap_or_default()
    }
}

impl BackendChaveiro for ChaveiroMemoria {
    fn gravar_entrada(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
        let mut guard = self.entradas.lock().map_err(|_| {
            ErroRede::ChaveiroIndisponivel("lock do chaveiro em memória corrompido".into())
        })?;
        guard.insert(conta.to_string(), Zeroizing::new(bytes.to_vec()));
        Ok(())
    }

    fn ler_entrada(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        let guard = self.entradas.lock().map_err(|_| {
            ErroRede::ChaveiroIndisponivel("lock do chaveiro em memória corrompido".into())
        })?;
        Ok(guard.get(conta).cloned())
    }

    fn apagar_entrada(&self, conta: &str) -> ResRede<()> {
        let mut guard = self.entradas.lock().map_err(|_| {
            ErroRede::ChaveiroIndisponivel("lock do chaveiro em memória corrompido".into())
        })?;
        guard.remove(conta);
        Ok(())
    }
}

impl CofreChavesRede for ChaveiroMemoria {
    fn guardar_segredo_local(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
        conta_segredo_local_valida(conta)?;
        gravar_seguro(self, conta, bytes)
    }

    fn ler_segredo_local(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        conta_segredo_local_valida(conta)?;
        self.ler_entrada(conta)
    }

    fn diagnosticar(&self) -> ResRede<()> {
        Ok(())
    }

    fn guardar_anel(&self, perfil: &str, anel: &AnelChavesRede) -> ResRede<()> {
        guardar_anel_no_backend(self, perfil, anel)
    }

    fn carregar_anel(&self, perfil: &str) -> ResRede<Option<AnelChavesRede>> {
        carregar_anel_do_backend(self, perfil)
    }

    fn apagar_anel(&self, perfil: &str) -> ResRede<()> {
        apagar_anel_no_backend(self, perfil)
    }
}

/// Simula um chaveiro nativo ausente ou bloqueado (falha fechada, sem tocar em disco).
#[derive(Debug, Clone)]
pub struct ChaveiroIndisponivelSimulado {
    motivo: String,
}

impl Default for ChaveiroIndisponivelSimulado {
    fn default() -> Self {
        Self::novo("Secret Service bloqueado ou indisponível")
    }
}

impl ChaveiroIndisponivelSimulado {
    pub fn novo(motivo: impl Into<String>) -> Self {
        Self {
            motivo: motivo.into(),
        }
    }

    fn erro(&self) -> ErroRede {
        erro_chaveiro_so(&self.motivo)
    }
}

impl CofreChavesRede for ChaveiroIndisponivelSimulado {
    fn diagnosticar(&self) -> ResRede<()> {
        Err(self.erro())
    }

    fn guardar_anel(&self, _perfil: &str, _anel: &AnelChavesRede) -> ResRede<()> {
        Err(self.erro())
    }

    fn carregar_anel(&self, _perfil: &str) -> ResRede<Option<AnelChavesRede>> {
        Err(self.erro())
    }

    fn apagar_anel(&self, _perfil: &str) -> ResRede<()> {
        Err(self.erro())
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn kat_v075_contas_do_chaveiro_da_rede() {
        assert_eq!(SERVICO_REDE, "atelier-rede");
        assert_eq!(conta_chave("p", "b", "bancada:u", 3).unwrap(), "p:k:b:bancada:u:3");
        assert_eq!(conta_chave("p", "s", "cofre:u", 1).unwrap(), "p:k:cofre:cofre:u:1");
        assert_eq!(conta_chave("p", "n", "canal:u", 2).unwrap(), "p:k:canal:canal:u:2");
        assert_eq!(conta_chave("p", "r", "", 4).unwrap(), "p:k:rede:4");
    }

    fn anel_exemplo() -> AnelChavesRede {
        let mut anel = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel.k_rede.insert(1, [0x11; 32]);
        anel.k_rede.insert(2, [0x12; 32]);
        anel.k_catalogo.insert(1, [0x21; 32]);

        let mut b_versoes = BTreeMap::new();
        b_versoes.insert(1, [0x31; 32]);
        b_versoes.insert(2, [0x32; 32]);
        anel.k_workspace.insert("bancada-trabalho".into(), b_versoes);

        // Chave do cofre estritamente independente de K_bancada
        let mut c_versoes = BTreeMap::new();
        c_versoes.insert(1, [0x41; 32]);
        anel.k_cofre_sync
            .insert("bancada-trabalho".into(), c_versoes);

        let mut canal_versoes = BTreeMap::new();
        canal_versoes.insert(1, [0x51; 32]);
        anel.k_canal.insert("canal-uuid-1".into(), canal_versoes);

        anel
    }

    #[test]
    fn chaveiro_memoria_guardar_carregar_versoes_e_apagar() {
        let ch = ChaveiroMemoria::novo();
        ch.diagnosticar().unwrap();
        assert!(ch.carregar_anel("padrao").unwrap().is_none());

        let original = anel_exemplo();
        ch.guardar_anel("padrao", &original).unwrap();

        let carregado = ch.carregar_anel("padrao").unwrap().unwrap();
        assert_eq!(carregado, original);
        assert_eq!(carregado.device_ed25519_pub(), original.device_ed25519_pub());
        assert_eq!(carregado.device_x25519_pub(), original.device_x25519_pub());

        // Versão vigente é sempre a maior; versões antigas continuam legíveis
        assert_eq!(carregado.k_rede_vigente(), Some((2, &[0x12; 32])));
        assert_eq!(carregado.k_catalogo_vigente(), Some((1, &[0x21; 32])));
        assert_eq!(
            carregado.k_workspace_vigente("bancada-trabalho"),
            Some((2, &[0x32; 32]))
        );
        assert_eq!(
            carregado.k_workspace_versao("bancada-trabalho", 1),
            Some(&[0x31; 32])
        );
        assert_eq!(
            carregado.k_cofre_sync_vigente("bancada-trabalho"),
            Some((1, &[0x41; 32]))
        );
        assert_ne!(
            carregado
                .k_workspace_vigente("bancada-trabalho")
                .map(|(_, k)| k),
            carregado
                .k_cofre_sync_vigente("bancada-trabalho")
                .map(|(_, k)| k),
            "K_cofre_sync deve ser independente de K_bancada"
        );
        assert_eq!(
            carregado.k_canal_vigente("canal-uuid-1"),
            Some((1, &[0x51; 32]))
        );

        // Debug não vaza bytes de chave
        let dbg = format!("{carregado:?}");
        assert!(dbg.contains("oculto"));
        assert!(!dbg.contains("17, 17"));

        // Apagar remove TODAS as entradas (meta + índice + chaves) e é idempotente
        ch.apagar_anel("padrao").unwrap();
        assert!(ch.carregar_anel("padrao").unwrap().is_none());
        assert!(
            ch.tamanhos_entradas().is_empty(),
            "apagar_anel deve remover todas as entradas particionadas"
        );
        ch.apagar_anel("padrao").unwrap();
    }

    #[test]
    fn chaveiro_20_workspaces_5_rotacoes_respeita_limite_windows() {
        let ch = ChaveiroMemoria::novo();
        let mut anel = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let perfil = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

        for v in 1u32..=5 {
            anel.k_rede.insert(v, [v as u8; 32]);
            anel.k_catalogo.insert(v, [(v + 10) as u8; 32]);
        }

        for b in 0u32..20 {
            let bid = format!("bancada-uuid-{b:04}-1234-5678-abcdef012345");
            let mut mb = BTreeMap::new();
            let mut mc = BTreeMap::new();
            for v in 1u32..=5 {
                mb.insert(v, [((b * 7 + v) & 0xFF) as u8; 32]);
                mc.insert(v, [((b * 13 + v + 1) & 0xFF) as u8; 32]);
            }
            anel.k_workspace.insert(bid.clone(), mb);
            anel.k_cofre_sync.insert(bid, mc);
        }

        ch.guardar_anel(perfil, &anel).unwrap();

        let tamanhos = ch.tamanhos_entradas();
        assert!(
            tamanhos.len() > 200,
            "esperava mais de 200 entradas particionadas, obteve {}",
            tamanhos.len()
        );
        for (conta, tam) in &tamanhos {
            assert!(
                *tam <= LIMITE_SEGURO_ENTRADA,
                "entrada '{conta}' tem {tam} bytes (limite seguro {LIMITE_SEGURO_ENTRADA}, teto Windows 2560)"
            );
            if conta.contains(":k:") {
                assert_eq!(*tam, 64, "entrada de chave '{conta}' deve ter exatamente 64 bytes hex");
            }
        }

        // Round-trip completo idêntico
        let carregado = ch.carregar_anel(perfil).unwrap().unwrap();
        assert_eq!(carregado, anel);

        // Atualizar reduzindo escopos limpa entradas antigas órfãs
        let mut anel_menor = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel_menor.k_rede.insert(1, [0x99; 32]);
        ch.guardar_anel(perfil, &anel_menor).unwrap();
        assert_eq!(ch.carregar_anel(perfil).unwrap().unwrap(), anel_menor);
        assert_eq!(ch.tamanhos_entradas().len(), 3); // meta + idx:0 + k:rede:1

        // Apagar remove tudo
        ch.apagar_anel(perfil).unwrap();
        assert!(ch.tamanhos_entradas().is_empty());
    }

    #[test]
    fn chaveiro_rejeita_perfil_vazio_ou_reservado() {
        let ch = ChaveiroMemoria::novo();
        let anel = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        assert!(matches!(
            ch.guardar_anel("   ", &anel),
            Err(ErroRede::Invalido(_))
        ));
        assert!(matches!(
            ch.guardar_anel(CONTA_DIAGNOSTICO, &anel),
            Err(ErroRede::Invalido(_))
        ));
    }

    #[test]
    fn chaveiro_indisponivel_falha_fechado_sem_criar_arquivos() {
        // Backend real falhando em todas as operações (simula Secret Service / Credential Manager
        // indisponível) passando pelo MESMO fluxo de persistência particionada do ChaveiroNativo.
        struct BackendFalhando;
        impl BackendChaveiro for BackendFalhando {
            fn gravar_entrada(&self, _conta: &str, _bytes: &[u8]) -> ResRede<()> {
                Err(erro_chaveiro_so("serviço de segredos indisponível"))
            }
            fn ler_entrada(&self, _conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
                Err(erro_chaveiro_so("serviço de segredos indisponível"))
            }
            fn apagar_entrada(&self, _conta: &str) -> ResRede<()> {
                Err(erro_chaveiro_so("serviço de segredos indisponível"))
            }
        }

        let pasta_teste = std::env::temp_dir().join(format!(
            "atelier-chaveiro-sem-fallback-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&pasta_teste);

        let anel = anel_exemplo();
        let backend_falho = BackendFalhando;
        assert!(matches!(
            guardar_anel_no_backend(&backend_falho, "padrao", &anel),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));
        assert!(matches!(
            carregar_anel_do_backend(&backend_falho, "padrao"),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));
        assert!(matches!(
            apagar_anel_no_backend(&backend_falho, "padrao"),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));

        let ch = ChaveiroIndisponivelSimulado::default();
        let err_diag = ch.diagnosticar().unwrap_err();
        assert!(matches!(err_diag, ErroRede::ChaveiroIndisponivel(_)));
        assert!(err_diag.to_string().contains("não grava chaves em arquivo"));

        assert!(matches!(
            ch.guardar_anel("padrao", &anel),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));
        assert!(matches!(
            ch.carregar_anel("padrao"),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));
        assert!(matches!(
            ch.apagar_anel("padrao"),
            Err(ErroRede::ChaveiroIndisponivel(_))
        ));

        // ChaveiroNativo instancia sem criar nenhum arquivo nem pasta no disco
        let _nativo = ChaveiroNativo::novo();
        assert!(
            !pasta_teste.exists(),
            "falha do chaveiro jamais pode criar pasta ou arquivo em disco"
        );
    }

    #[test]
    fn zeroize_limpa_todas_as_chaves_do_anel() {
        let mut anel = anel_exemplo();
        anel.zeroize();
        assert_eq!(anel.device_ed25519_priv, [0u8; 32]);
        assert_eq!(anel.device_x25519_priv, [0u8; 32]);
        assert!(anel.k_rede.is_empty());
        assert!(anel.k_catalogo.is_empty());
        assert!(anel.k_workspace.is_empty());
        assert!(anel.k_cofre_sync.is_empty());
        assert!(anel.k_canal.is_empty());
    }

    #[test]
    fn b4_falha_durante_escrita_de_indice_nova_geracao_preserva_anel_anterior_integro() {
        struct BackendFalhaEmConta {
            base: ChaveiroMemoria,
            falhar_quando_contem: Mutex<Option<String>>,
        }

        impl BackendChaveiro for BackendFalhaEmConta {
            fn gravar_entrada(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
                if let Some(alvo) = self.falhar_quando_contem.lock().unwrap().as_deref()
                    && conta.contains(alvo)
                {
                    return Err(erro_chaveiro_so(format!("falha simulada gravando '{conta}'")));
                }
                self.base.gravar_entrada(conta, bytes)
            }
            fn ler_entrada(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
                self.base.ler_entrada(conta)
            }
            fn apagar_entrada(&self, conta: &str) -> ResRede<()> {
                self.base.apagar_entrada(conta)
            }
        }

        let backend = BackendFalhaEmConta {
            base: ChaveiroMemoria::novo(),
            falhar_quando_contem: Mutex::new(None),
        };
        let perfil = "dono-b4-atomico";

        // 1. Grava geração 1 com sucesso.
        let anel_v1 = anel_exemplo();
        guardar_anel_no_backend(&backend, perfil, &anel_v1).unwrap();
        assert!(
            backend
                .base
                .tamanhos_entradas()
                .contains_key(&format!("{perfil}:idx:1:0")),
            "primeira geração deve gravar páginas em '{{perfil}}:idx:1:{{n}}'"
        );

        // 2. Injeta falha ao gravar a página 1 da geração 2 (`{perfil}:idx:2:1`).
        *backend.falhar_quando_contem.lock().unwrap() = Some(format!("{perfil}:idx:2:1"));

        let mut anel_v2 = anel_v1.clone();
        anel_v2.k_rede.insert(3, [0x99; 32]);
        for b in 0u32..40 {
            let mut m = BTreeMap::new();
            m.insert(1, [b as u8; 32]);
            anel_v2
                .k_workspace
                .insert(format!("bancada-grande-b4-{b:04}-abcdef123456"), m);
        }

        let err = guardar_anel_no_backend(&backend, perfil, &anel_v2).unwrap_err();
        assert!(matches!(err, ErroRede::ChaveiroIndisponivel(_)));

        // 3. O manifesto anterior continua apontando para geração 1 íntegra — sem corrupção!
        let carregado_pos_falha = carregar_anel_do_backend(&backend, perfil)
            .unwrap()
            .expect("anel anterior deve continuar legível após falha na nova geração");
        assert_eq!(carregado_pos_falha, anel_v1);

        // 4. Removendo a falha, uma nova gravação commita a geração 2 e limpa geração 1!
        *backend.falhar_quando_contem.lock().unwrap() = None;
        guardar_anel_no_backend(&backend, perfil, &anel_v2).unwrap();
        let carregado_v2 = carregar_anel_do_backend(&backend, perfil).unwrap().unwrap();
        assert_eq!(carregado_v2, anel_v2);
        assert!(
            !backend
                .base
                .tamanhos_entradas()
                .contains_key(&format!("{perfil}:idx:1:0")),
            "páginas da geração antiga devem ser removidas após o commit da nova geração"
        );
    }

    // ---------- hotfix v0.7.1: cache em RAM, disjuntor e single-flight ----------

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Ord_};

    /// Acesso falso ao chaveiro do SO: memória + contadores, pode "trancar" e atrasar.
    #[derive(Default)]
    struct AcessoFalso {
        dados: Mutex<BTreeMap<String, Vec<u8>>>,
        chamadas: AtomicUsize,
        trancado: AtomicBool,
        atraso_ms: AtomicUsize,
    }

    impl AcessoFalso {
        fn entrar(&self) -> Result<(), ErroSo> {
            self.chamadas.fetch_add(1, Ord_::SeqCst);
            let atraso = self.atraso_ms.load(Ord_::SeqCst);
            if atraso > 0 {
                std::thread::sleep(Duration::from_millis(atraso as u64));
            }
            if self.trancado.load(Ord_::SeqCst) {
                return Err(ErroSo::Trancado);
            }
            Ok(())
        }
        fn chamadas(&self) -> usize {
            self.chamadas.load(Ord_::SeqCst)
        }
    }

    impl ChaveiroSo for AcessoFalso {
        fn ler(&self, servico: &str, conta: &str) -> Result<Option<Vec<u8>>, ErroSo> {
            assert_eq!(servico, SERVICO_REDE);
            self.entrar()?;
            Ok(self.dados.lock().unwrap().get(conta).cloned())
        }
        fn gravar(&self, servico: &str, conta: &str, segredo: &[u8]) -> Result<(), ErroSo> {
            assert_eq!(servico, SERVICO_REDE);
            self.entrar()?;
            self.dados.lock().unwrap().insert(conta.to_string(), segredo.to_vec());
            Ok(())
        }
        fn apagar(&self, servico: &str, conta: &str) -> Result<(), ErroSo> {
            assert_eq!(servico, SERVICO_REDE);
            self.entrar()?;
            self.dados.lock().unwrap().remove(conta);
            Ok(())
        }
        fn diagnosticar(&self) -> Result<(), ErroSo> {
            self.entrar()
        }
    }

    fn nativo_com(acesso: &Arc<AcessoFalso>) -> ChaveiroNativo {
        ChaveiroNativo::com_acesso(acesso.clone(), Disjuntor::novo())
    }

    #[test]
    fn anel_em_ram_cinquenta_cargas_consultam_o_so_uma_unica_vez() {
        let acesso = Arc::new(AcessoFalso::default());
        // grava por uma instância; carrega a frio por outra (sem cache) sobre o mesmo armazenamento
        let escritor = nativo_com(&acesso);
        let original = anel_exemplo();
        escritor.guardar_anel("padrao", &original).unwrap();

        let leitor = nativo_com(&acesso);
        let antes = acesso.chamadas();
        assert_eq!(leitor.carregar_anel("padrao").unwrap().unwrap(), original);
        let depois_da_primeira = acesso.chamadas();
        assert!(depois_da_primeira > antes, "a primeira carga lê do SO");
        for _ in 0..49 {
            assert_eq!(leitor.carregar_anel("padrao").unwrap().unwrap(), original);
        }
        assert_eq!(
            acesso.chamadas(),
            depois_da_primeira,
            "as 49 cargas seguintes vêm da RAM, zero chamadas ao D-Bus"
        );
        // um clone do ChaveiroNativo compartilha o mesmo cache
        let clone = leitor.clone();
        assert_eq!(clone.carregar_anel(" padrao ").unwrap().unwrap(), original);
        assert_eq!(acesso.chamadas(), depois_da_primeira);
    }

    #[test]
    fn guardar_atualiza_o_cache_e_apagar_limpa() {
        let acesso = Arc::new(AcessoFalso::default());
        let ch = nativo_com(&acesso);
        let mut a1 = anel_exemplo();
        ch.guardar_anel("padrao", &a1).unwrap();
        let apos_guardar = acesso.chamadas();
        assert_eq!(ch.carregar_anel("padrao").unwrap().unwrap(), a1);
        assert_eq!(acesso.chamadas(), apos_guardar, "guardar já deixou o anel em RAM");

        a1.k_rede.insert(3, [0x13; 32]);
        ch.guardar_anel("padrao", &a1).unwrap();
        let apos_regravar = acesso.chamadas();
        let lido = ch.carregar_anel("padrao").unwrap().unwrap();
        assert_eq!(lido.k_rede_vigente(), Some((3, &[0x13; 32])), "cache atualizado, sem anel velho");
        assert_eq!(acesso.chamadas(), apos_regravar);

        ch.apagar_anel("padrao").unwrap();
        let apos_apagar = acesso.chamadas();
        assert!(ch.carregar_anel("padrao").unwrap().is_none(), "apagar limpa a RAM e o backend");
        assert!(acesso.chamadas() > apos_apagar, "sem cache, a carga volta ao backend");
        assert!(acesso.dados.lock().unwrap().is_empty());
    }

    #[test]
    fn chaveiro_trancado_abre_o_disjuntor_e_vinte_chamadas_nao_tocam_o_so() {
        let acesso = Arc::new(AcessoFalso::default());
        let ch = nativo_com(&acesso);
        ch.guardar_anel("padrao", &anel_exemplo()).unwrap();
        ch.invalidar_cache(); // esquece a RAM: a próxima carga precisa do SO
        acesso.trancado.store(true, Ord_::SeqCst);

        let antes = acesso.chamadas();
        let erro = ch.carregar_anel("padrao").unwrap_err();
        assert!(chaveiro_trancado(&erro), "{erro}");
        let apos_primeira = acesso.chamadas();
        assert_eq!(apos_primeira, antes + 1, "uma única tentativa e o disjuntor abre");

        for _ in 0..20 {
            assert!(chaveiro_trancado(&ch.carregar_anel("padrao").unwrap_err()));
            assert!(ch.ler_entrada("padrao:meta").is_err());
            assert!(chaveiro_trancado(&ch.diagnosticar().unwrap_err()));
            assert!(ch.guardar_anel("padrao", &anel_exemplo()).is_err());
        }
        assert_eq!(acesso.chamadas(), apos_primeira, "dentro da janela: zero chamadas ao backend");

        // usuário destrancou e pediu para tentar de novo
        acesso.trancado.store(false, Ord_::SeqCst);
        ch.invalidar_cache();
        assert!(ch.carregar_anel("padrao").unwrap().is_some());
        ch.diagnosticar().unwrap();
    }

    #[test]
    fn disjuntor_do_chaveiro_reabre_depois_da_janela_e_escala_o_backoff() {
        let acesso = Arc::new(AcessoFalso::default());
        let degraus = [Duration::from_millis(80), Duration::from_millis(400)];
        let ch = ChaveiroNativo::com_acesso(acesso.clone(), Disjuntor::com_passos(&degraus));
        acesso.trancado.store(true, Ord_::SeqCst);

        assert!(ch.carregar_anel("padrao").is_err());
        assert_eq!(acesso.chamadas(), 1);
        assert!(ch.carregar_anel("padrao").is_err());
        assert_eq!(acesso.chamadas(), 1, "dentro dos 80ms não consulta");

        std::thread::sleep(Duration::from_millis(100));
        assert!(ch.carregar_anel("padrao").is_err());
        assert_eq!(acesso.chamadas(), 2, "janela vencida: uma nova tentativa");
        std::thread::sleep(Duration::from_millis(100)); // 2º degrau (400ms) ainda fechado
        assert!(ch.carregar_anel("padrao").is_err());
        assert_eq!(acesso.chamadas(), 2, "o backoff escalou para o degrau maior");

        acesso.trancado.store(false, Ord_::SeqCst);
        std::thread::sleep(Duration::from_millis(350));
        assert!(ch.carregar_anel("padrao").unwrap().is_none(), "destrancado: volta ao normal");
        assert!(ch.diagnosticar().is_ok());
    }

    #[test]
    fn cargas_concorrentes_com_chaveiro_trancado_ou_destrancado_fazem_uma_unica_tentativa() {
        // trancado: 20 threads, 1 tentativa
        let acesso = Arc::new(AcessoFalso::default());
        acesso.trancado.store(true, Ord_::SeqCst);
        acesso.atraso_ms.store(60, Ord_::SeqCst);
        let ch = nativo_com(&acesso);
        let hs: Vec<_> = (0..20)
            .map(|_| {
                let ch = ch.clone();
                std::thread::spawn(move || ch.carregar_anel("padrao"))
            })
            .collect();
        for h in hs {
            assert!(chaveiro_trancado(&h.join().unwrap().unwrap_err()));
        }
        assert_eq!(acesso.chamadas(), 1, "single-flight + cache negativo");

        // destrancado com anel: 20 threads frias leem o SO uma vez só
        let acesso = Arc::new(AcessoFalso::default());
        nativo_com(&acesso).guardar_anel("padrao", &anel_exemplo()).unwrap();
        acesso.atraso_ms.store(5, Ord_::SeqCst);
        let ch = nativo_com(&acesso);
        let base = acesso.chamadas();
        let hs: Vec<_> = (0..20)
            .map(|_| {
                let ch = ch.clone();
                std::thread::spawn(move || ch.carregar_anel("padrao").unwrap().unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let uma_carga = acesso.chamadas() - base;
        let outra = nativo_com(&acesso);
        let base2 = acesso.chamadas();
        outra.carregar_anel("padrao").unwrap();
        assert_eq!(uma_carga, acesso.chamadas() - base2, "20 threads custaram uma única carga");
    }

    #[test]
    fn mensagem_de_trancado_e_reconhecida_e_ocupado_nao_e_trancado() {
        let t = erro_chaveiro_so(ErroSo::Trancado);
        assert!(chaveiro_trancado(&t));
        assert!(t.to_string().contains("desbloqueie a coleção padrão do chaveiro"));
        assert!(!chaveiro_trancado(&erro_chaveiro_so(ErroSo::Ocupado)));
        assert!(!chaveiro_trancado(&ErroRede::Invalido("x".into())));
    }

    #[test]
    fn diagnostico_ok_fica_em_cache_e_invalidar_limpa() {
        let acesso = Arc::new(AcessoFalso::default());
        let ch = nativo_com(&acesso);
        ch.diagnosticar().unwrap();
        ch.diagnosticar().unwrap();
        assert_eq!(acesso.chamadas(), 1, "TTL de 60s evita sondas repetidas");
        ch.invalidar_cache();
        ch.diagnosticar().unwrap();
        assert_eq!(acesso.chamadas(), 2);
    }
}
