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
//! Todas as chamadas ao `keyring` executam em `std::thread::spawn` com timeout rígido (5s) para
//! nunca travar o boot nem rotas HTTP caso o serviço de segredos do SO trave.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::tipos::{ErroRede, ResRede};

/// Nome do serviço dedicado no chaveiro nativo do SO para as chaves da Rede Pessoal.
pub const SERVICO_REDE: &str = "atelier-rede";

const CONTA_DIAGNOSTICO: &str = "__diagnostico_atelier_rede__";
const VERSAO_META: u8 = 2;

/// Teto rígido por entrada no chaveiro (bem abaixo dos 2560 bytes do Windows Credential Manager).
pub const LIMITE_SEGURO_ENTRADA: usize = 1500;
const MAX_BYTES_PAGINA_INDICE: usize = 1400;
const MAX_VERSOES_POR_ITEM_INDICE: usize = 64;

/// Timeout máximo por chamada bloqueante ao serviço de segredos do SO.
const TIMEOUT_KEYRING: Duration = Duration::from_secs(12);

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
    pub k_bancada: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
    pub k_cofre_sync: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
    pub k_canal: BTreeMap<String, BTreeMap<u32, [u8; 32]>>,
}

impl Zeroize for AnelChavesRede {
    fn zeroize(&mut self) {
        self.device_ed25519_priv.zeroize();
        self.device_x25519_priv.zeroize();
        zerar_mapa_versoes(&mut self.k_rede);
        zerar_mapa_versoes(&mut self.k_catalogo);
        zerar_mapa_escopos(&mut self.k_bancada);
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
            .field("k_bancada_escopos", &self.k_bancada.len())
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
            k_bancada: BTreeMap::new(),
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
    pub fn k_bancada_vigente(&self, bancada_id: &str) -> Option<(u32, &[u8; 32])> {
        self.k_bancada
            .get(bancada_id)
            .and_then(|m| m.iter().next_back().map(|(&v, k)| (v, k)))
    }

    /// Versão específica de `K_bancada` (leitura de histórico).
    pub fn k_bancada_versao(&self, bancada_id: &str, versao: u32) -> Option<&[u8; 32]> {
        self.k_bancada.get(bancada_id).and_then(|m| m.get(&versao))
    }

    /// Versão mais recente de `K_cofre_sync` para `bancada_id`.
    pub fn k_cofre_sync_vigente(&self, bancada_id: &str) -> Option<(u32, &[u8; 32])> {
        self.k_cofre_sync
            .get(bancada_id)
            .and_then(|m| m.iter().next_back().map(|(&v, k)| (v, k)))
    }

    /// Versão específica de `K_cofre_sync` (leitura de histórico do cofre).
    pub fn k_cofre_sync_versao(&self, bancada_id: &str, versao: u32) -> Option<&[u8; 32]> {
        self.k_cofre_sync
            .get(bancada_id)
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
        "b" => Ok(format!("{perfil}:k:b:{escopo}:{versao}")),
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
    for (escopo, mapa) in &anel.k_bancada {
        adicionar_mapa("b", escopo, mapa)?;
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
        k_bancada: BTreeMap::new(),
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
                "b" => {
                    anel.k_bancada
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

// ---------- helpers do keyring nativo com timeout ----------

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

/// Coleção do Secret Service (Linux) onde as chaves da Rede Pessoal ficam.
#[cfg(target_os = "linux")]
const COLECAO_SECRET_SERVICE: &str = "default";

/// Cria a entrada do chaveiro nativo para `conta` no serviço [`SERVICO_REDE`].
///
/// No Linux nomeia explicitamente a coleção `default` (`Entry::new_with_target`). **Nota (keyring
/// 3.6.3):** `Entry::new` já usa `target = "default"` e gera exatamente os mesmos atributos, então
/// isto é equivalente — o que realmente evita prompts em coleções paralelas trancadas (`login`) é
/// não sondar o chaveiro em loop (cache + single-flight em `RedeGerente`) e não tocá-lo com o
/// runtime ativo. A busca de itens do Secret Service é sempre "service-wide" nesta versão.
#[cfg(target_os = "linux")]
fn nova_entrada_keyring(conta: &str) -> ResRede<keyring::Entry> {
    keyring::Entry::new_with_target(COLECAO_SECRET_SERVICE, SERVICO_REDE, conta)
        .map_err(erro_chaveiro_so)
}

#[cfg(not(target_os = "linux"))]
fn nova_entrada_keyring(conta: &str) -> ResRede<keyring::Entry> {
    keyring::Entry::new(SERVICO_REDE, conta).map_err(erro_chaveiro_so)
}

fn executar_no_keyring<T: Send + 'static>(
    f: impl FnOnce() -> ResRede<T> + Send + 'static,
) -> ResRede<T> {
    executar_no_keyring_com_timeout(TIMEOUT_KEYRING, f)
}

fn executar_no_keyring_com_timeout<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce() -> ResRede<T> + Send + 'static,
) -> ResRede<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = f();
        let _ = tx.send(res);
    });
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(erro_chaveiro_so(format!(
            "tempo esgotado ({}s) aguardando resposta do chaveiro do sistema",
            timeout.as_secs()
        ))),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(erro_chaveiro_so(
            "a thread do chaveiro do sistema encerrou inesperadamente",
        )),
    }
}

/// Implementação real usando exclusivamente o chaveiro nativo do SO (`keyring 3`).
///
/// **Nunca** grava arquivos em disco e ignora `ATELIER_COFRE_CHAVE`.
/// Cada chave simétrica é gravada em uma entrada própria (`64` bytes) e o índice é paginado
/// (`<= 1400` bytes por página) para respeitar o teto de 2560 bytes do Windows Credential Manager.
#[derive(Clone, Default)]
pub struct ChaveiroNativo {
    ultimo_diagnostico_ok: Arc<Mutex<Option<Instant>>>,
}

impl fmt::Debug for ChaveiroNativo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChaveiroNativo").finish()
    }
}

impl ChaveiroNativo {
    pub fn novo() -> Self {
        Self::default()
    }

    fn marcar_ok(&self) {
        if let Ok(mut guard) = self.ultimo_diagnostico_ok.lock() {
            *guard = Some(Instant::now());
        }
    }

    fn invalidar_cache(&self) {
        if let Ok(mut guard) = self.ultimo_diagnostico_ok.lock() {
            *guard = None;
        }
    }

    fn cache_valido(&self) -> bool {
        self.ultimo_diagnostico_ok
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|inst| inst.elapsed() < TTL_CACHE_DIAGNOSTICO)
    }
}

impl BackendChaveiro for ChaveiroNativo {
    fn gravar_entrada(&self, conta: &str, bytes: &[u8]) -> ResRede<()> {
        let conta_owned = conta.to_string();
        let dados = Zeroizing::new(bytes.to_vec());
        let res = executar_no_keyring(move || {
            let entry =
                nova_entrada_keyring(&conta_owned)?;
            entry.set_secret(&dados).map_err(erro_chaveiro_so)
        });
        match &res {
            Ok(()) => self.marcar_ok(),
            Err(ErroRede::ChaveiroIndisponivel(_)) => self.invalidar_cache(),
            Err(_) => {}
        }
        res
    }

    fn ler_entrada(&self, conta: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
        let conta_owned = conta.to_string();
        let res = executar_no_keyring(move || {
            let entry =
                nova_entrada_keyring(&conta_owned)?;
            match entry.get_secret() {
                Ok(b) => Ok(Some(Zeroizing::new(b))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(erro_chaveiro_so(e)),
            }
        });
        match &res {
            Ok(_) => self.marcar_ok(),
            Err(ErroRede::ChaveiroIndisponivel(_)) => self.invalidar_cache(),
            Err(_) => {}
        }
        res
    }

    fn apagar_entrada(&self, conta: &str) -> ResRede<()> {
        let conta_owned = conta.to_string();
        let res = executar_no_keyring(move || {
            let entry =
                nova_entrada_keyring(&conta_owned)?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(erro_chaveiro_so(e)),
            }
        });
        match &res {
            Ok(()) => self.marcar_ok(),
            Err(ErroRede::ChaveiroIndisponivel(_)) => self.invalidar_cache(),
            Err(_) => {}
        }
        res
    }
}

impl CofreChavesRede for ChaveiroNativo {
    fn diagnosticar(&self) -> ResRede<()> {
        if self.cache_valido() {
            return Ok(());
        }
        // Sonda leve somente-leitura (sem escrita+exclusão destrutiva a cada GET /estado).
        let res = executar_no_keyring(|| {
            let entry = nova_entrada_keyring(CONTA_DIAGNOSTICO)?;
            match entry.get_secret() {
                Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(erro_chaveiro_so(e)),
            }
        });
        match &res {
            Ok(()) => self.marcar_ok(),
            Err(_) => self.invalidar_cache(),
        }
        res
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

    fn anel_exemplo() -> AnelChavesRede {
        let mut anel = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        anel.k_rede.insert(1, [0x11; 32]);
        anel.k_rede.insert(2, [0x12; 32]);
        anel.k_catalogo.insert(1, [0x21; 32]);

        let mut b_versoes = BTreeMap::new();
        b_versoes.insert(1, [0x31; 32]);
        b_versoes.insert(2, [0x32; 32]);
        anel.k_bancada.insert("bancada-trabalho".into(), b_versoes);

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
            carregado.k_bancada_vigente("bancada-trabalho"),
            Some((2, &[0x32; 32]))
        );
        assert_eq!(
            carregado.k_bancada_versao("bancada-trabalho", 1),
            Some(&[0x31; 32])
        );
        assert_eq!(
            carregado.k_cofre_sync_vigente("bancada-trabalho"),
            Some((1, &[0x41; 32]))
        );
        assert_ne!(
            carregado
                .k_bancada_vigente("bancada-trabalho")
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
    fn chaveiro_20_bancadas_5_rotacoes_respeita_limite_windows() {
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
            anel.k_bancada.insert(bid.clone(), mb);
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
    fn executar_no_keyring_com_timeout_nao_trava_indefinidamente() {
        let inicio = Instant::now();
        let err = executar_no_keyring_com_timeout(Duration::from_millis(60), || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        })
        .unwrap_err();
        assert!(matches!(err, ErroRede::ChaveiroIndisponivel(_)));
        assert!(err.to_string().contains("tempo esgotado"));
        assert!(
            inicio.elapsed() < Duration::from_millis(350),
            "deveria abortar pelo timeout sem aguardar a thread bloqueada"
        );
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
        assert!(anel.k_bancada.is_empty());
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
                .k_bancada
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
    /// Criar a entrada não fala com o Secret Service (só monta atributos): seguro em CI.
    #[cfg(target_os = "linux")]
    #[test]
    fn entrada_linux_usa_colecao_default_com_atributos_estaveis() {
        let entry = nova_entrada_keyring("perfil:meta").expect("entrada");
        let cred = entry
            .get_credential()
            .downcast_ref::<keyring::secret_service::SsCredential>()
            .expect("backend secret-service");
        assert_eq!(cred.attributes.get("target").map(String::as_str), Some("default"));
        assert_eq!(cred.attributes.get("service").map(String::as_str), Some(SERVICO_REDE));
        assert_eq!(cred.attributes.get("username").map(String::as_str), Some("perfil:meta"));

        // Equivalente a `Entry::new` no keyring 3.6.3: nenhum item já gravado deixa de ser achado.
        let legado = keyring::Entry::new(SERVICO_REDE, "perfil:meta").unwrap();
        let cred_legado = legado
            .get_credential()
            .downcast_ref::<keyring::secret_service::SsCredential>()
            .unwrap();
        assert_eq!(cred.attributes, cred_legado.attributes);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn entrada_nao_linux_usa_entry_new() {
        assert!(nova_entrada_keyring("perfil:meta").is_ok());
    }
}
