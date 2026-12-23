//! Primitivas criptográficas da Rede Pessoal do Atelier (§3.1 e §3.4):
//!
//! - Cifra AEAD exclusiva: `XChaCha20-Poly1305` com nonce aleatório de 192 bits (CSPRNG por objeto).
//! - Key commitment via `key_id = BLAKE3(chave)[..8]` autenticado no cabeçalho.
//! - Compressão opcional por objeto (`Deflate` em Rust puro via `flate2`) com limite rígido
//!   anti-zip-bomb e proibição absoluta de compressão em objetos do cofre (`cofre:*`).
//! - Derivação `HKDF-SHA256` (`K_dedup`, envelopes X25519).
//! - Envelopes assimétricos X25519 (estilo HPKE / sealed box efêmero) com proteção contra pontos
//!   de baixa ordem e validação de integridade `BLAKE3` antes da abertura.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use hkdf::Hkdf;
use sha2::Sha256;
use std::fmt;
use std::io::{Read, Write};
use x25519_dalek::{PublicKey, StaticSecret};

use super::contratos_v1::{ESCOPO_PREFIXO_COFRE_WIRE, TIPO_CHAVE_WORKSPACE_WIRE};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::tipos::{AadObjeto, CabecalhoObjeto, Compressao, EnvelopeChave, ErroRede, ResRede, TipoChave};
use super::{VERSAO_FORMATO, VERSAO_FORMATO_PADDED};

/// Tamanho fixo do cabeçalho binário determinístico:
/// `versao_formato (1) + chave_versao (4) + key_id (8) + compressao (1) + sinal_atencao (1) + objeto_tag (32)`.
pub const TAMANHO_CABECALHO: usize = 47;

/// Tamanho do nonce aleatório do `XChaCha20-Poly1305` (192 bits).
pub const TAMANHO_NONCE: usize = 24;

/// Tamanho da tag de autenticação do `Poly1305` (128 bits).
const TAMANHO_TAG_AEAD: usize = 16;

/// Overhead fixo externo do envelope AEAD: cabeçalho (47) + nonce (24) + tag Poly1305 (16) = 87 bytes.
pub const OVERHEAD_ENVELOPE_AEAD: usize = TAMANHO_CABECALHO + TAMANHO_NONCE + TAMANHO_TAG_AEAD;

/// Prefixo de comprimento real (u64 LE) gravado **dentro** do plaintext antes da cifra AEAD (v2 / M1).
const TAMANHO_PREFIXO_PADDING_AEAD: usize = 8;

/// Faixas determinísticas de tamanho do blob cifrado v2 (em bytes):
/// `16 KiB`, `64 KiB`, `256 KiB`, `1 MiB` e `4 MiB`; acima de `4 MiB`, múltiplos de `4 MiB`.
pub const FAIXAS_PADDING_AEAD: [usize; 5] = [
    16 * 1024,
    64 * 1024,
    256 * 1024,
    1024 * 1024,
    4 * 1024 * 1024,
];

/// Passo das faixas acima de `4 MiB`.
pub const PASSO_FAIXA_GRANDE_AEAD: usize = 4 * 1024 * 1024;

/// Calcula o tamanho total (em bytes) do blob cifrado v2 (`VERSAO_FORMATO_PADDED`) para
/// um corpo interno (já comprimido quando aplicável) de `tamanho_corpo` bytes.
///
/// O comprimento real (`u64 LE`) vai **dentro** do plaintext antes da cifra AEAD, de modo que
/// quem inspeciona o ciphertext no disco ou no SQLite enxerga exclusivamente o tamanho da faixa.
pub fn tamanho_faixa_aead(tamanho_corpo: usize) -> usize {
    let precisa = tamanho_corpo
        .saturating_add(TAMANHO_PREFIXO_PADDING_AEAD)
        .saturating_add(OVERHEAD_ENVELOPE_AEAD);
    for faixa in FAIXAS_PADDING_AEAD {
        if precisa <= faixa {
            return faixa;
        }
    }
    precisa
        .div_ceil(PASSO_FAIXA_GRANDE_AEAD)
        .saturating_mul(PASSO_FAIXA_GRANDE_AEAD)
}

/// Variante `u64` de [`tamanho_faixa_aead`], segura para arquivos grandes (`aposentados/*.zip`).
pub fn tamanho_faixa_aead_u64(tamanho_corpo: u64) -> u64 {
    let precisa = tamanho_corpo
        .saturating_add(TAMANHO_PREFIXO_PADDING_AEAD as u64)
        .saturating_add(OVERHEAD_ENVELOPE_AEAD as u64);
    for faixa in FAIXAS_PADDING_AEAD {
        let f = faixa as u64;
        if precisa <= f {
            return f;
        }
    }
    let passo = PASSO_FAIXA_GRANDE_AEAD as u64;
    precisa.div_ceil(passo).saturating_mul(passo)
}

/// Retorna `true` se `tamanho_blob` corresponde exatamente a uma faixa válida de padding AEAD v2.
pub fn eh_tamanho_faixa_aead(tamanho_blob: usize) -> bool {
    if FAIXAS_PADDING_AEAD.contains(&tamanho_blob) {
        return true;
    }
    let maior = *FAIXAS_PADDING_AEAD.last().unwrap_or(&PASSO_FAIXA_GRANDE_AEAD);
    tamanho_blob > maior && tamanho_blob.is_multiple_of(PASSO_FAIXA_GRANDE_AEAD)
}

/// Variante `u64` de [`eh_tamanho_faixa_aead`].
pub fn eh_tamanho_faixa_aead_u64(tamanho_blob: u64) -> bool {
    if FAIXAS_PADDING_AEAD.iter().any(|&f| f as u64 == tamanho_blob) {
        return true;
    }
    let maior = *FAIXAS_PADDING_AEAD.last().unwrap_or(&PASSO_FAIXA_GRANDE_AEAD) as u64;
    let passo = PASSO_FAIXA_GRANDE_AEAD as u64;
    tamanho_blob > maior && tamanho_blob.is_multiple_of(passo)
}

/// Tamanho da chave pública X25519 em bytes.
const TAMANHO_PUB_X25519: usize = 32;

const DOMINIO_DEDUP: &[u8] = b"atelier-dedup-v1";
const DOMINIO_HPKE_X25519: &[u8] = b"atelier-hpke-x25519-v1";
const DOMINIO_OBJETO_AAD: &[u8] = b"atelier-obj-aead-v1\0";
const DOMINIO_ENVELOPE_AAD: &[u8] = b"atelier-env-chave-v1\0";

/// Chave simétrica operacional de 256 bits, zerada automaticamente da RAM ao sair de escopo.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct ChaveSimetrica([u8; 32]);

impl ChaveSimetrica {
    /// Gera uma chave aleatória de 256 bits usando o CSPRNG do sistema operacional (`getrandom`).
    pub fn gerar_aleatoria() -> ResRede<Self> {
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes)
            .map_err(|e| ErroRede::Cripto(format!("falha ao gerar chave aleatória: {e}")))?;
        Ok(Self(bytes))
    }

    /// Constrói uma chave a partir de 32 bytes já existentes.
    pub fn de_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Acesso somente leitura aos 32 bytes da chave.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Identificador curto da chave (`BLAKE3(chave)[..8]`) para *key commitment*.
    pub fn key_id(&self) -> [u8; 8] {
        key_id(&self.0)
    }
}

impl fmt::Debug for ChaveSimetrica {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChaveSimetrica(<oculto>)")
    }
}

/// Calcula o *key commitment* (`BLAKE3(chave)[..8]`) autenticado no cabeçalho de todo objeto (§3.4).
pub fn key_id(chave: &[u8; 32]) -> [u8; 8] {
    let hash = blake3::hash(chave);
    let mut id = [0u8; 8];
    id.copy_from_slice(&hash.as_bytes()[..8]);
    id
}

/// Deriva a chave de deduplicação de chunks de uma bancada via `HKDF-SHA256` (§3.1).
pub fn derivar_chave_dedup(k_workspace: &[u8; 32]) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(None, k_workspace);
    let mut out = [0u8; 32];
    hk.expand(DOMINIO_DEDUP, &mut out)
        .expect("32 bytes é um comprimento válido para HKDF-SHA256");
    out
}

/// Calcula o `objeto_tag` opaco (`BLAKE3_keyed(chave, tabela || "\0" || uuid)`) para compactação Zero-Knowledge (§5.2).
pub fn calcular_objeto_tag(chave: &[u8; 32], tabela: &str, uuid: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(chave);
    hasher.update(tabela.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(uuid.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Serializa o cabeçalho de objeto de forma determinística (47 bytes fixos, big-endian).
pub fn serializar_cabecalho(cabecalho: &CabecalhoObjeto) -> ResRede<[u8; TAMANHO_CABECALHO]> {
    if cabecalho.versao_formato != VERSAO_FORMATO
        && cabecalho.versao_formato != VERSAO_FORMATO_PADDED
    {
        return Err(ErroRede::FormatoInvalido(format!(
            "versão de formato não suportada: {} (esperada {VERSAO_FORMATO} ou {VERSAO_FORMATO_PADDED})",
            cabecalho.versao_formato
        )));
    }
    let comp_byte = match cabecalho.compressao {
        Compressao::Nenhuma => 0u8,
        Compressao::Deflate => 1u8,
        Compressao::Lz4 => 2u8,
        Compressao::Zstd => 3u8,
    };

    let mut out = [0u8; TAMANHO_CABECALHO];
    out[0] = cabecalho.versao_formato;
    out[1..5].copy_from_slice(&cabecalho.chave_versao.to_be_bytes());
    out[5..13].copy_from_slice(&cabecalho.key_id);
    out[13] = comp_byte;
    out[14] = if cabecalho.sinal_atencao { 1 } else { 0 };
    out[15..47].copy_from_slice(&cabecalho.objeto_tag);
    Ok(out)
}

/// Desserializa um cabeçalho binário validando versão, algoritmo de compressão e sinal booleano.
pub fn desserializar_cabecalho(bytes: &[u8]) -> ResRede<CabecalhoObjeto> {
    if bytes.len() < TAMANHO_CABECALHO {
        return Err(ErroRede::FormatoInvalido(format!(
            "cabeçalho truncado: {} bytes (mínimo {TAMANHO_CABECALHO})",
            bytes.len()
        )));
    }
    let versao_formato = bytes[0];
    if versao_formato != VERSAO_FORMATO && versao_formato != VERSAO_FORMATO_PADDED {
        return Err(ErroRede::FormatoInvalido(format!(
            "versão de formato desconhecida: {versao_formato}"
        )));
    }
    let chave_versao = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
    let mut kid = [0u8; 8];
    kid.copy_from_slice(&bytes[5..13]);

    let compressao = match bytes[13] {
        0 => Compressao::Nenhuma,
        1 => Compressao::Deflate,
        2 => Compressao::Lz4,
        3 => Compressao::Zstd,
        outro => {
            return Err(ErroRede::FormatoInvalido(format!(
                "algoritmo de compressão desconhecido: {outro}"
            )));
        }
    };

    let sinal_atencao = match bytes[14] {
        0 => false,
        1 => true,
        outro => {
            return Err(ErroRede::FormatoInvalido(format!(
                "valor inválido para sinal_atencao: {outro}"
            )));
        }
    };

    let mut objeto_tag = [0u8; 32];
    objeto_tag.copy_from_slice(&bytes[15..47]);

    Ok(CabecalhoObjeto {
        versao_formato,
        chave_versao,
        key_id: kid,
        compressao,
        sinal_atencao,
        objeto_tag,
    })
}

fn eh_objeto_cofre(aad: &AadObjeto) -> bool {
    aad.escopo_id.starts_with(ESCOPO_PREFIXO_COFRE_WIRE)
        || aad.tipo_objeto == "cofre"
        || aad.tipo_objeto.starts_with("cofre:")
        || aad.tipo_objeto.starts_with("cofre_")
}

fn montar_aad_completo(cabecalho_bytes: &[u8; TAMANHO_CABECALHO], aad: &AadObjeto) -> Vec<u8> {
    let aad_bytes = aad.to_bytes();
    let mut buf = Vec::with_capacity(
        DOMINIO_OBJETO_AAD.len() + 4 + cabecalho_bytes.len() + 4 + aad_bytes.len(),
    );
    buf.extend_from_slice(DOMINIO_OBJETO_AAD);
    buf.extend_from_slice(&(cabecalho_bytes.len() as u32).to_be_bytes());
    buf.extend_from_slice(cabecalho_bytes);
    buf.extend_from_slice(&(aad_bytes.len() as u32).to_be_bytes());
    buf.extend_from_slice(&aad_bytes);
    buf
}

fn comprimir_deflate(dados: &[u8]) -> ResRede<Zeroizing<Vec<u8>>> {
    let mut encoder = DeflateEncoder::new(
        Vec::with_capacity(dados.len().min(64 * 1024)),
        Compression::default(),
    );
    encoder
        .write_all(dados)
        .map_err(|e| ErroRede::Cripto(format!("falha ao comprimir dados deflate: {e}")))?;
    let bytes = encoder
        .finish()
        .map_err(|e| ErroRede::Cripto(format!("falha ao finalizar compressão deflate: {e}")))?;
    Ok(Zeroizing::new(bytes))
}

fn descomprimir_deflate(dados: &[u8], limite_descomprimido: usize) -> ResRede<Vec<u8>> {
    let limite_leitura = (limite_descomprimido as u64)
        .checked_add(1)
        .ok_or_else(|| ErroRede::FormatoInvalido("limite de descompressão inválido".into()))?;
    let mut decoder = DeflateDecoder::new(dados).take(limite_leitura);
    let mut saida = Vec::with_capacity(limite_descomprimido.min(64 * 1024));
    decoder
        .read_to_end(&mut saida)
        .map_err(|e| ErroRede::FormatoInvalido(format!("payload deflate inválido: {e}")))?;
    if saida.len() > limite_descomprimido {
        saida.zeroize();
        return Err(ErroRede::FormatoInvalido(format!(
            "payload descomprimido excede o limite máximo permitido ({limite_descomprimido} bytes)"
        )));
    }
    Ok(saida)
}

/// Cifra um objeto com `XChaCha20-Poly1305` (nonce CSPRNG de 192 bits), *key commitment* e AAD completo.
///
/// Regras aplicadas (§3.4):
/// - `cabecalho.key_id` deve coincidir com `key_id(chave)`.
/// - `cabecalho.chave_versao` deve coincidir com `aad.chave_versao`.
/// - Objetos do cofre (`escopo_id.starts_with("cofre:")` ou `tipo_objeto` de cofre) **nunca** podem ser comprimidos.
/// - Formato de saída: `cabecalho_serializado (47) || nonce (24) || ciphertext_com_tag`.
pub fn cifrar_objeto(
    chave: &[u8; 32],
    cabecalho: &CabecalhoObjeto,
    aad: &AadObjeto,
    plaintext: &[u8],
) -> ResRede<Vec<u8>> {
    if cabecalho.key_id != key_id(chave) {
        return Err(ErroRede::Cripto(
            "key_id do cabeçalho não corresponde à chave fornecida".into(),
        ));
    }
    if cabecalho.chave_versao != aad.chave_versao {
        return Err(ErroRede::FormatoInvalido(format!(
            "chave_versao do cabeçalho ({}) difere do AAD ({})",
            cabecalho.chave_versao, aad.chave_versao
        )));
    }
    if eh_objeto_cofre(aad) && cabecalho.compressao != Compressao::Nenhuma {
        return Err(ErroRede::Cripto(
            "compressão é estritamente proibida para objetos do cofre".into(),
        ));
    }

    let cabecalho_bytes = serializar_cabecalho(cabecalho)?;
    let aead_aad = montar_aad_completo(&cabecalho_bytes, aad);

    let comprimido: Option<Zeroizing<Vec<u8>>> = match cabecalho.compressao {
        Compressao::Nenhuma => None,
        Compressao::Deflate => Some(comprimir_deflate(plaintext)?),
        Compressao::Lz4 | Compressao::Zstd => {
            return Err(ErroRede::FormatoInvalido(format!(
                "compressão {:?} ainda não suportada nesta versão",
                cabecalho.compressao
            )));
        }
    };
    let corpo_bruto: &[u8] = comprimido.as_deref().map(Vec::as_slice).unwrap_or(plaintext);

    let padded: Option<Zeroizing<Vec<u8>>> = if cabecalho.versao_formato == VERSAO_FORMATO_PADDED {
        let faixa_total = tamanho_faixa_aead(corpo_bruto.len());
        let tam_plaintext_padded = faixa_total
            .checked_sub(OVERHEAD_ENVELOPE_AEAD)
            .ok_or_else(|| ErroRede::FormatoInvalido("faixa de padding AEAD inválida".into()))?;
        let mut buf = Zeroizing::new(Vec::with_capacity(tam_plaintext_padded));
        buf.extend_from_slice(&(corpo_bruto.len() as u64).to_le_bytes());
        buf.extend_from_slice(corpo_bruto);
        buf.resize(tam_plaintext_padded, 0);
        Some(buf)
    } else {
        None
    };
    let corpo: &[u8] = padded.as_deref().map(Vec::as_slice).unwrap_or(corpo_bruto);

    let mut nonce = [0u8; TAMANHO_NONCE];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| ErroRede::Cripto(format!("falha ao gerar nonce aleatório: {e}")))?;

    let cipher = XChaCha20Poly1305::new(chave.into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: corpo,
                aad: &aead_aad,
            },
        )
        .map_err(|_| ErroRede::Cripto("falha na cifragem AEAD".into()))?;

    let mut blob = Vec::with_capacity(TAMANHO_CABECALHO + TAMANHO_NONCE + ciphertext.len());
    blob.extend_from_slice(&cabecalho_bytes);
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ciphertext);
    Ok(blob)
}

/// Decifra um objeto cifrado por [`cifrar_objeto`], validando cabeçalho, *key commitment*,
/// AAD completo, proibição de compressão no cofre e limite rígido anti-zip-bomb.
pub fn decifrar_objeto(
    chave: &[u8; 32],
    aad: &AadObjeto,
    blob: &[u8],
    limite_descomprimido: usize,
) -> ResRede<(CabecalhoObjeto, Vec<u8>)> {
    let minimo = TAMANHO_CABECALHO + TAMANHO_NONCE + TAMANHO_TAG_AEAD;
    if blob.len() < minimo {
        return Err(ErroRede::FormatoInvalido(format!(
            "objeto cifrado truncado: {} bytes (mínimo {minimo})",
            blob.len()
        )));
    }

    let mut cabecalho_bytes = [0u8; TAMANHO_CABECALHO];
    cabecalho_bytes.copy_from_slice(&blob[..TAMANHO_CABECALHO]);
    let cabecalho = desserializar_cabecalho(&cabecalho_bytes)?;

    if cabecalho.key_id != key_id(chave) {
        return Err(ErroRede::Cripto(
            "key_id do cabeçalho não corresponde à chave fornecida".into(),
        ));
    }
    if cabecalho.chave_versao != aad.chave_versao {
        return Err(ErroRede::FormatoInvalido(format!(
            "chave_versao do cabeçalho ({}) difere do AAD ({})",
            cabecalho.chave_versao, aad.chave_versao
        )));
    }
    if eh_objeto_cofre(aad) && cabecalho.compressao != Compressao::Nenhuma {
        return Err(ErroRede::Cripto(
            "objeto do cofre com compressão é proibido e foi rejeitado".into(),
        ));
    }

    let nonce = &blob[TAMANHO_CABECALHO..TAMANHO_CABECALHO + TAMANHO_NONCE];
    let ciphertext = &blob[TAMANHO_CABECALHO + TAMANHO_NONCE..];
    let aead_aad = montar_aad_completo(&cabecalho_bytes, aad);

    let cipher = XChaCha20Poly1305::new(chave.into());
    let plaintext_bruto = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aead_aad,
                },
            )
            .map_err(|_| {
                ErroRede::Cripto("falha na verificação AEAD (chave, AAD ou dados adulterados)".into())
            })?,
    );

    let corpo_decifrado: &[u8] = if cabecalho.versao_formato == VERSAO_FORMATO_PADDED {
        if !eh_tamanho_faixa_aead(blob.len()) {
            return Err(ErroRede::FormatoInvalido(format!(
                "blob v2 com tamanho {} bytes não corresponde a uma faixa de padding AEAD",
                blob.len()
            )));
        }
        if plaintext_bruto.len() < TAMANHO_PREFIXO_PADDING_AEAD {
            return Err(ErroRede::FormatoInvalido(
                "plaintext v2 menor que o prefixo interno de padding".into(),
            ));
        }
        let mut pref = [0u8; TAMANHO_PREFIXO_PADDING_AEAD];
        pref.copy_from_slice(&plaintext_bruto[..TAMANHO_PREFIXO_PADDING_AEAD]);
        let real_len = usize::try_from(u64::from_le_bytes(pref)).map_err(|_| {
            ErroRede::FormatoInvalido("comprimento real do padding AEAD não cabe em usize".into())
        })?;
        let disponivel = plaintext_bruto.len() - TAMANHO_PREFIXO_PADDING_AEAD;
        if real_len > disponivel {
            return Err(ErroRede::FormatoInvalido(
                "comprimento real interno maior que o plaintext padded".into(),
            ));
        }
        if tamanho_faixa_aead(real_len) != blob.len() {
            return Err(ErroRede::FormatoInvalido(
                "tamanho do blob v2 não corresponde à faixa mínima do comprimento interno".into(),
            ));
        }
        let fim = TAMANHO_PREFIXO_PADDING_AEAD + real_len;
        if plaintext_bruto[fim..].iter().any(|&b| b != 0) {
            return Err(ErroRede::FormatoInvalido(
                "bytes de padding AEAD não são zero (payload adulterado)".into(),
            ));
        }
        &plaintext_bruto[TAMANHO_PREFIXO_PADDING_AEAD..fim]
    } else {
        &plaintext_bruto
    };

    let saida = match cabecalho.compressao {
        Compressao::Nenhuma => {
            if corpo_decifrado.len() > limite_descomprimido {
                return Err(ErroRede::FormatoInvalido(format!(
                    "payload ({} bytes) excede o limite máximo permitido ({limite_descomprimido} bytes)",
                    corpo_decifrado.len()
                )));
            }
            corpo_decifrado.to_vec()
        }
        Compressao::Deflate => descomprimir_deflate(corpo_decifrado, limite_descomprimido)?,
        Compressao::Lz4 | Compressao::Zstd => {
            return Err(ErroRede::FormatoInvalido(format!(
                "compressão {:?} ainda não suportada nesta versão",
                cabecalho.compressao
            )));
        }
    };

    Ok((cabecalho, saida))
}

fn eh_tudo_zero(bytes: &[u8]) -> bool {
    let mut acc = 0u8;
    for &b in bytes {
        acc |= b;
    }
    acc == 0
}

fn derivar_chave_envelope(
    eph_pub: &[u8; 32],
    dest_pub: &[u8; 32],
    shared: &[u8; 32],
) -> Zeroizing<[u8; 32]> {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(eph_pub);
    salt[32..].copy_from_slice(dest_pub);

    let hk = Hkdf::<Sha256>::new(Some(&salt), shared);
    let mut chave = Zeroizing::new([0u8; 32]);
    hk.expand(DOMINIO_HPKE_X25519, &mut *chave)
        .expect("32 bytes é um comprimento válido para HKDF-SHA256");
    chave
}

fn montar_aad_envelope(eph_pub: &[u8; 32], dest_pub: &[u8; 32], contexto_aad: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64 + contexto_aad.len());
    aad.extend_from_slice(eph_pub);
    aad.extend_from_slice(dest_pub);
    aad.extend_from_slice(contexto_aad);
    aad
}

/// Sela um segredo em envelope assimétrico X25519 efêmero + `HKDF-SHA256` + `XChaCha20-Poly1305` (§3.1).
///
/// Formato de saída: `eph_pub (32) || nonce (24) || ciphertext_com_tag`.
pub fn selar_envelope_x25519(
    destinatario_pub: &[u8; 32],
    contexto_aad: &[u8],
    segredo: &[u8],
) -> ResRede<Vec<u8>> {
    if eh_tudo_zero(destinatario_pub) {
        return Err(ErroRede::Cripto(
            "chave pública X25519 de destino inválida (ponto nulo)".into(),
        ));
    }

    let mut eph_bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *eph_bytes)
        .map_err(|e| ErroRede::Cripto(format!("falha ao gerar chave efêmera X25519: {e}")))?;

    let eph_priv = StaticSecret::from(*eph_bytes);
    let eph_pub = PublicKey::from(&eph_priv);
    let dest_pub = PublicKey::from(*destinatario_pub);

    let shared = eph_priv.diffie_hellman(&dest_pub);
    if !shared.was_contributory() || eh_tudo_zero(shared.as_bytes()) {
        return Err(ErroRede::Cripto(
            "chave pública X25519 de destino de baixa ordem rejeitada".into(),
        ));
    }

    let chave_aead = derivar_chave_envelope(eph_pub.as_bytes(), dest_pub.as_bytes(), shared.as_bytes());
    let aad = montar_aad_envelope(eph_pub.as_bytes(), dest_pub.as_bytes(), contexto_aad);

    let mut nonce = [0u8; TAMANHO_NONCE];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| ErroRede::Cripto(format!("falha ao gerar nonce do envelope: {e}")))?;

    let cipher = XChaCha20Poly1305::new((&*chave_aead).into());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: segredo,
                aad: &aad,
            },
        )
        .map_err(|_| ErroRede::Cripto("falha ao cifrar envelope X25519".into()))?;

    let mut saida = Vec::with_capacity(TAMANHO_PUB_X25519 + TAMANHO_NONCE + ciphertext.len());
    saida.extend_from_slice(eph_pub.as_bytes());
    saida.extend_from_slice(&nonce);
    saida.extend_from_slice(&ciphertext);
    Ok(saida)
}

/// Abre um envelope criado por [`selar_envelope_x25519`], validando tamanho, ponto X25519 não-nulo
/// e autenticidade AEAD, zerando `shared` e chave derivada da RAM ao retornar.
pub fn abrir_envelope_x25519(
    destinatario_priv: &[u8; 32],
    contexto_aad: &[u8],
    envelope: &[u8],
) -> ResRede<Vec<u8>> {
    let minimo = TAMANHO_PUB_X25519 + TAMANHO_NONCE + TAMANHO_TAG_AEAD;
    if envelope.len() < minimo {
        return Err(ErroRede::FormatoInvalido(format!(
            "envelope X25519 truncado: {} bytes (mínimo {minimo})",
            envelope.len()
        )));
    }

    let mut eph_pub_bytes = [0u8; 32];
    eph_pub_bytes.copy_from_slice(&envelope[..32]);
    if eh_tudo_zero(&eph_pub_bytes) {
        return Err(ErroRede::Cripto(
            "chave pública efêmera X25519 inválida (ponto nulo)".into(),
        ));
    }

    let nonce = &envelope[32..32 + TAMANHO_NONCE];
    let ciphertext = &envelope[32 + TAMANHO_NONCE..];

    let dest_priv = StaticSecret::from(*destinatario_priv);
    let dest_pub = PublicKey::from(&dest_priv);
    let eph_pub = PublicKey::from(eph_pub_bytes);

    let shared = dest_priv.diffie_hellman(&eph_pub);
    if !shared.was_contributory() || eh_tudo_zero(shared.as_bytes()) {
        return Err(ErroRede::Cripto(
            "segredo compartilhado X25519 de baixa ordem rejeitado".into(),
        ));
    }

    let chave_aead = derivar_chave_envelope(eph_pub.as_bytes(), dest_pub.as_bytes(), shared.as_bytes());
    let aad = montar_aad_envelope(eph_pub.as_bytes(), dest_pub.as_bytes(), contexto_aad);

    let cipher = XChaCha20Poly1305::new((&*chave_aead).into());
    cipher
        .decrypt(
            XNonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| {
            ErroRede::Cripto("falha ao abrir envelope X25519 (chave errada, contexto ou dados adulterados)".into())
        })
}

fn tipo_chave_str(tipo: TipoChave) -> &'static str {
    match tipo {
        TipoChave::Rede => "rede",
        TipoChave::Catalogo => "catalogo",
        TipoChave::Workspace => TIPO_CHAVE_WORKSPACE_WIRE,
        TipoChave::CofreSync => "cofre_sync",
        TipoChave::Canal => "canal",
    }
}

/// Constrói o contexto AAD canônico de um [`EnvelopeChave`] vinculando `(escopo_id, chave_versao, tipo_chave)`.
pub fn contexto_aad_envelope_chave(
    escopo_id: &str,
    chave_versao: u32,
    tipo_chave: TipoChave,
) -> Vec<u8> {
    let tipo = tipo_chave_str(tipo_chave);
    let mut buf = Vec::with_capacity(
        DOMINIO_ENVELOPE_AAD.len() + 4 + escopo_id.len() + 4 + 4 + tipo.len(),
    );
    buf.extend_from_slice(DOMINIO_ENVELOPE_AAD);
    buf.extend_from_slice(&(escopo_id.len() as u32).to_be_bytes());
    buf.extend_from_slice(escopo_id.as_bytes());
    buf.extend_from_slice(&chave_versao.to_be_bytes());
    buf.extend_from_slice(&(tipo.len() as u32).to_be_bytes());
    buf.extend_from_slice(tipo.as_bytes());
    buf
}

/// Cria um [`EnvelopeChave`] cifrando `chave_32` para `destinatario_pub`, vinculando
/// `(escopo_id, chave_versao, tipo_chave)` no AAD e preenchendo `hash_blake3 = BLAKE3(ciphertext)`.
pub fn criar_envelope_chave(
    escopo_id: &str,
    chave_versao: u32,
    tipo_chave: TipoChave,
    destinatario_pub: &[u8; 32],
    chave_32: &[u8; 32],
) -> ResRede<EnvelopeChave> {
    let aad = contexto_aad_envelope_chave(escopo_id, chave_versao, tipo_chave);
    let ciphertext = selar_envelope_x25519(destinatario_pub, &aad, chave_32)?;
    let hash_blake3 = *blake3::hash(&ciphertext).as_bytes();

    Ok(EnvelopeChave {
        escopo_id: escopo_id.to_string(),
        chave_versao,
        tipo_chave,
        destinatario_pub: *destinatario_pub,
        ciphertext,
        hash_blake3,
        criado_em: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
    })
}

/// Valida `hash_blake3` e abre um [`EnvelopeChave`] retornando a chave simétrica de 256 bits.
pub fn abrir_envelope_chave(
    destinatario_priv: &[u8; 32],
    envelope: &EnvelopeChave,
) -> ResRede<ChaveSimetrica> {
    let hash_calculado = *blake3::hash(&envelope.ciphertext).as_bytes();
    if !comparar_tempo_constante(&hash_calculado, &envelope.hash_blake3) {
        return Err(ErroRede::Cripto(
            "hash BLAKE3 do envelope não corresponde ao ciphertext".into(),
        ));
    }

    let dest_priv = StaticSecret::from(*destinatario_priv);
    let dest_pub = PublicKey::from(&dest_priv);
    if !comparar_tempo_constante(dest_pub.as_bytes(), &envelope.destinatario_pub) {
        return Err(ErroRede::Cripto(
            "chave privada fornecida não corresponde ao destinatário do envelope".into(),
        ));
    }

    let aad = contexto_aad_envelope_chave(
        &envelope.escopo_id,
        envelope.chave_versao,
        envelope.tipo_chave,
    );
    let bytes = Zeroizing::new(abrir_envelope_x25519(
        destinatario_priv,
        &aad,
        &envelope.ciphertext,
    )?);
    if bytes.len() != 32 {
        return Err(ErroRede::FormatoInvalido(format!(
            "chave no envelope deve ter 32 bytes, veio com {}",
            bytes.len()
        )));
    }
    let mut chave = [0u8; 32];
    chave.copy_from_slice(&bytes);
    Ok(ChaveSimetrica::de_bytes(chave))
}

pub fn comparar_tempo_constante(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod testes {
    use super::*;

    fn aad_exemplo(escopo: &str, versao: u32) -> AadObjeto {
        AadObjeto {
            escopo_id: escopo.into(),
            chave_versao: versao,
            tipo_objeto: "sync_op".into(),
            id_objeto: "op-001".into(),
        }
    }

    fn cabecalho_exemplo(chave: &[u8; 32], versao: u32, compressao: Compressao) -> CabecalhoObjeto {
        CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO,
            chave_versao: versao,
            key_id: key_id(chave),
            compressao,
            sinal_atencao: false,
            objeto_tag: calcular_objeto_tag(chave, "itens", "uuid-123"),
        }
    }

    #[test]
    fn chave_simetrica_debug_nao_vaza_bytes() {
        let k = ChaveSimetrica::de_bytes([0xAB; 32]);
        let dbg = format!("{k:?}");
        assert!(!dbg.contains("171"));
        assert!(!dbg.to_lowercase().contains("ab"));
        assert!(dbg.contains("oculto"));
    }

    #[test]
    fn round_trip_aead_e_rejeicoes() {
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let aad = aad_exemplo("bancada:b-1", 3);
        let cab = cabecalho_exemplo(k.as_bytes(), 3, Compressao::Nenhuma);
        let dados = b"payload confidencial da bancada";

        let blob1 = cifrar_objeto(k.as_bytes(), &cab, &aad, dados).unwrap();
        let blob2 = cifrar_objeto(k.as_bytes(), &cab, &aad, dados).unwrap();
        // Nonce aleatório de 192 bits: duas cifras idênticas produzem blobs diferentes
        assert_ne!(blob1, blob2);

        let (cab_dec, dec) = decifrar_objeto(k.as_bytes(), &aad, &blob1, 1024).unwrap();
        assert_eq!(cab_dec, cab);
        assert_eq!(dec, dados);

        // AAD alterado é rejeitado
        let mut aad_errado = aad.clone();
        aad_errado.id_objeto = "op-002".into();
        assert!(decifrar_objeto(k.as_bytes(), &aad_errado, &blob1, 1024).is_err());

        // Chave errada (key_id diferente) é rejeitada
        let k2 = ChaveSimetrica::gerar_aleatoria().unwrap();
        assert!(decifrar_objeto(k2.as_bytes(), &aad, &blob1, 1024).is_err());

        // Cabeçalho com key_id errado falha já na cifra
        let mut cab_errado = cab.clone();
        cab_errado.key_id[0] ^= 0xFF;
        assert!(cifrar_objeto(k.as_bytes(), &cab_errado, &aad, dados).is_err());

        // Ciphertext adulterado é rejeitado
        let mut adulterado = blob1.clone();
        let ultimo = adulterado.len() - 1;
        adulterado[ultimo] ^= 0x01;
        assert!(decifrar_objeto(k.as_bytes(), &aad, &adulterado, 1024).is_err());

        // Flag sinal_atencao adulterada no cabeçalho é rejeitada (autenticada no AAD)
        let mut cab_adulterado = blob1.clone();
        cab_adulterado[14] = 1;
        assert!(decifrar_objeto(k.as_bytes(), &aad, &cab_adulterado, 1024).is_err());
    }

    #[test]
    fn compressao_deflate_e_protecao_anti_zip_bomb() {
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let aad = aad_exemplo("bancada:b-comp", 1);
        let cab = cabecalho_exemplo(k.as_bytes(), 1, Compressao::Deflate);

        // 200 KiB altamente compressíveis (zeros) — simula bomba de compressão
        let grande = vec![b'A'; 200 * 1024];
        let blob = cifrar_objeto(k.as_bytes(), &cab, &aad, &grande).unwrap();
        assert!(blob.len() < 4096, "deflate deve comprimir drasticamente payload repetitivo");

        // Com limite suficiente, decifra perfeitamente
        let (_, dec) = decifrar_objeto(k.as_bytes(), &aad, &blob, 256 * 1024).unwrap();
        assert_eq!(dec, grande);

        // Com limite menor (ex.: 4 KiB), bloqueia antes de expandir (anti-zip-bomb)
        let err = decifrar_objeto(k.as_bytes(), &aad, &blob, 4 * 1024).unwrap_err();
        assert!(matches!(err, ErroRede::FormatoInvalido(_)));
    }

    #[test]
    fn cofre_proibe_compressao_em_cifra_e_decifra() {
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let aad_cofre = aad_exemplo("cofre:b-1", 1);

        // Tentar cifrar cofre com Deflate é recusado
        let cab_deflate = cabecalho_exemplo(k.as_bytes(), 1, Compressao::Deflate);
        let err = cifrar_objeto(k.as_bytes(), &cab_deflate, &aad_cofre, b"segredo").unwrap_err();
        assert!(matches!(err, ErroRede::Cripto(_)));

        // Cofre sem compressão funciona
        let cab_ok = cabecalho_exemplo(k.as_bytes(), 1, Compressao::Nenhuma);
        let blob = cifrar_objeto(k.as_bytes(), &cab_ok, &aad_cofre, b"segredo").unwrap();
        let (_, dec) = decifrar_objeto(k.as_bytes(), &aad_cofre, &blob, 1024).unwrap();
        assert_eq!(dec, b"segredo");

        // Mesmo que um atacante monte um blob forjado com cabeçalho Deflate para escopo cofre,
        // `decifrar_objeto` rejeita imediatamente antes de descomprimir
        let mut blob_forjado = blob.clone();
        blob_forjado[13] = 1; // Compressao::Deflate
        let err_dec = decifrar_objeto(k.as_bytes(), &aad_cofre, &blob_forjado, 1024).unwrap_err();
        assert!(matches!(err_dec, ErroRede::Cripto(_)));
    }

    #[test]
    fn derivacao_k_dedup_deterministica_e_distinta() {
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        let d1a = derivar_chave_dedup(&k1);
        let d1b = derivar_chave_dedup(&k1);
        let d2 = derivar_chave_dedup(&k2);
        assert_eq!(d1a, d1b);
        assert_ne!(d1a, k1);
        assert_ne!(d1a, d2);
    }

    #[test]
    fn envelope_x25519_round_trip_e_rejeicoes() {
        let mut priv_dest = [0u8; 32];
        getrandom::getrandom(&mut priv_dest).unwrap();
        let pub_dest = PublicKey::from(&StaticSecret::from(priv_dest)).to_bytes();

        let mut priv_outro = [0u8; 32];
        getrandom::getrandom(&mut priv_outro).unwrap();

        let chave_workspace = ChaveSimetrica::gerar_aleatoria().unwrap();
        let env = criar_envelope_chave(
            "bancada:uuid-1",
            2,
            TipoChave::Workspace,
            &pub_dest,
            chave_workspace.as_bytes(),
        )
        .unwrap();

        // Abre com a chave privada certa
        let aberta = abrir_envelope_chave(&priv_dest, &env).unwrap();
        assert_eq!(aberta.as_bytes(), chave_workspace.as_bytes());

        // Chave privada errada é rejeitada
        assert!(abrir_envelope_chave(&priv_outro, &env).is_err());

        // `hash_blake3` adulterado é rejeitado antes de abrir
        let mut env_hash_errado = env.clone();
        env_hash_errado.hash_blake3[0] ^= 0xFF;
        assert!(abrir_envelope_chave(&priv_dest, &env_hash_errado).is_err());

        // `escopo_id` trocado é rejeitado pelo AAD
        let mut env_escopo_trocado = env.clone();
        env_escopo_trocado.escopo_id = "bancada:uuid-2".into();
        assert!(abrir_envelope_chave(&priv_dest, &env_escopo_trocado).is_err());

        // `chave_versao` trocada é rejeitada pelo AAD
        let mut env_versao_trocada = env.clone();
        env_versao_trocada.chave_versao = 99;
        assert!(abrir_envelope_chave(&priv_dest, &env_versao_trocada).is_err());

        // `tipo_chave` trocado é rejeitado pelo AAD
        let mut env_tipo_trocado = env.clone();
        env_tipo_trocado.tipo_chave = TipoChave::CofreSync;
        assert!(abrir_envelope_chave(&priv_dest, &env_tipo_trocado).is_err());

        // Chave pública de baixa ordem (all-zero) é rejeitada
        assert!(selar_envelope_x25519(&[0u8; 32], b"ctx", b"segredo").is_err());
    }

    #[test]
    fn padding_aead_m1_faixas_ocultam_tamanho_e_retrocompatibilidade_v1() {
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let aad_a = aad_exemplo("bancada:m1", 1);
        let aad_b = AadObjeto {
            id_objeto: "op-002".into(),
            ..aad_a.clone()
        };

        // Faixas determinísticas: 16 KiB, 64 KiB, 256 KiB, 1 MiB, 4 MiB e múltiplos de 4 MiB.
        assert_eq!(tamanho_faixa_aead(0), 16 * 1024);
        assert_eq!(tamanho_faixa_aead(100), 16 * 1024);
        assert_eq!(tamanho_faixa_aead(9_000), 16 * 1024);
        assert_eq!(tamanho_faixa_aead(20 * 1024), 64 * 1024);
        assert_eq!(tamanho_faixa_aead(100 * 1024), 256 * 1024);
        assert_eq!(tamanho_faixa_aead(512 * 1024), 1024 * 1024);
        assert_eq!(tamanho_faixa_aead(2 * 1024 * 1024), 4 * 1024 * 1024);
        assert_eq!(tamanho_faixa_aead(5 * 1024 * 1024), 8 * 1024 * 1024);

        // Dois payloads distintos na mesma faixa (100 B vs 9.000 B) produzem exatamente 16 KiB cifrados.
        let mut cab = cabecalho_exemplo(k.as_bytes(), 1, Compressao::Nenhuma);
        cab.versao_formato = VERSAO_FORMATO_PADDED;

        let p100 = vec![0x41u8; 100];
        let p9000 = vec![0x42u8; 9_000];
        let blob100 = cifrar_objeto(k.as_bytes(), &cab, &aad_a, &p100).unwrap();
        let blob9000 = cifrar_objeto(k.as_bytes(), &cab, &aad_b, &p9000).unwrap();

        assert_eq!(blob100.len(), 16 * 1024);
        assert_eq!(blob9000.len(), 16 * 1024);
        assert!(eh_tamanho_faixa_aead(blob100.len()));
        // Nenhum prefixo de comprimento real em claro fora do AEAD.
        assert_ne!(&blob100[..8], &(100u64).to_le_bytes());
        assert_ne!(&blob9000[..8], &(9_000u64).to_le_bytes());

        let (c1, d1) = decifrar_objeto(k.as_bytes(), &aad_a, &blob100, 32 * 1024).unwrap();
        let (c2, d2) = decifrar_objeto(k.as_bytes(), &aad_b, &blob9000, 32 * 1024).unwrap();
        assert_eq!(c1.versao_formato, VERSAO_FORMATO_PADDED);
        assert_eq!(c2.versao_formato, VERSAO_FORMATO_PADDED);
        assert_eq!(d1, p100);
        assert_eq!(d2, p9000);

        // Retrocompatibilidade: v1 (sem padding AEAD) continua abrindo normalmente.
        let cab_v1 = cabecalho_exemplo(k.as_bytes(), 1, Compressao::Deflate);
        let blob_v1 = cifrar_objeto(k.as_bytes(), &cab_v1, &aad_a, &p9000).unwrap();
        assert_lt_faixa(blob_v1.len(), 16 * 1024);
        let (c_v1, d_v1) = decifrar_objeto(k.as_bytes(), &aad_a, &blob_v1, 32 * 1024).unwrap();
        assert_eq!(c_v1.versao_formato, VERSAO_FORMATO);
        assert_eq!(d_v1, p9000);
    }

    fn assert_lt_faixa(a: usize, b: usize) {
        assert!(a < b, "{a} deveria ser menor que {b}");
    }
}
