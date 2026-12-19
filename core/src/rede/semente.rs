//! Raiz criptográfica OFFLINE da Rede Pessoal do Atelier (§2.2, §3.1 e §3.3).
//!
//! ## Formato do código de recuperação
//!
//! - **Entropia:** 16 bytes (128 bits reais) gerados pelo CSPRNG do SO (`getrandom`).
//! - **Checksum:** 4 bytes (32 bits) = `BLAKE3("atelier-semente-chk-v1\0" || entropia)[..4]`.
//! - **Codificação:** 20 bytes (160 bits) em **Crockford Base32** (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`),
//!   sem `I`, `L`, `O` nem `U`, resultando em exatamente 32 caracteres agrupados em `8 × 4`:
//!   `XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`.
//! - **Leitura tolerante:** `de_codigo()` ignora espaços e hífens, é case-insensitive e aceita
//!   as equivalências visuais Crockford (`O`/`o` → `0`, `I`/`i`/`L`/`l` → `1`).
//!
//! ## Hierarquia de derivação (sem `K_mestra` quente)
//!
//! A partir da semente offline derivam-se **apenas**:
//! 1. Chave raiz Ed25519 (`dono_id`), via `HKDF-SHA256(entropia, info = "atelier-raiz-ed25519-v1")`.
//! 2. Par X25519 de recuperação (`R_pub`, `R_priv`), via `HKDF-SHA256(entropia, info = "atelier-recuperacao-x25519-v1")`.
//!
//! Chaves operacionais (`K_rede`, `K_catalogo`, `K_bancada`, `K_cofre_sync`, `K_canal`) **nunca**
//! são derivadas da semente: nascem sempre do CSPRNG. Tanto [`SementeOffline`] quanto
//! [`MaterialRaiz`] existem apenas em RAM e implementam `Zeroize` + `ZeroizeOnDrop`.

use data_encoding::{Encoding, Specification};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use serde::Serialize;
use sha2::Sha256;
use std::fmt;
use std::sync::OnceLock;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::cripto::{abrir_envelope_chave, comparar_tempo_constante, ChaveSimetrica};
use super::tipos::{EnvelopeChave, ErroRede, ResRede};

/// Alfabeto Crockford Base32 (32 símbolos, sem `I`, `L`, `O`, `U`).
pub const ALFABETO_CROCKFORD_BASE32: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Alfabeto visual para tags de 4 caracteres (§3.3): minúsculas sem `0`, `o`, `1`, `l`, `i`.
const ALFABETO_TAG_VISUAL: &[u8; 31] = b"23456789abcdefghjkmnpqrstuvwxyz";

const DOMINIO_CHECKSUM_SEMENTE: &[u8] = b"atelier-semente-chk-v1\0";
const DOMINIO_RAIZ_ED25519: &[u8] = b"atelier-raiz-ed25519-v1";
const DOMINIO_RECUPERACAO_X25519: &[u8] = b"atelier-recuperacao-x25519-v1";

const TAMANHO_ENTROPIA: usize = 16;
const TAMANHO_CHECKSUM: usize = 4;
const TAMANHO_PAYLOAD_SEMENTE: usize = TAMANHO_ENTROPIA + TAMANHO_CHECKSUM; // 20 bytes = 32 chars base32
const COMPRIMENTO_CODIGO_SEM_HIFENS: usize = 32;

fn codificador_crockford() -> &'static Encoding {
    static ENC: OnceLock<Encoding> = OnceLock::new();
    ENC.get_or_init(|| {
        let mut spec = Specification::new();
        spec.symbols.push_str(ALFABETO_CROCKFORD_BASE32);
        spec.encoding()
            .expect("especificação Crockford Base32 válida")
    })
}

fn calcular_checksum(entropia: &[u8; TAMANHO_ENTROPIA]) -> [u8; TAMANHO_CHECKSUM] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMINIO_CHECKSUM_SEMENTE);
    hasher.update(entropia);
    let hash = hasher.finalize();
    let mut chk = [0u8; TAMANHO_CHECKSUM];
    chk.copy_from_slice(&hash.as_bytes()[..TAMANHO_CHECKSUM]);
    chk
}

/// Formata uma chave pública Ed25519 de 32 bytes como `dono_id` canônico (hex minúsculo de 64 chars).
pub fn dono_id_de_pub(dono_pub: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in dono_pub {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Deriva a tag visual de 4 caracteres de `BLAKE3(dono_pub)` sem `0/o/1/l/i` (§3.3).
///
/// Serve exclusivamente para desambiguação visual (`@nick#7k2m`), nunca como garantia criptográfica.
pub fn tag_de_id(dono_pub: &[u8; 32]) -> String {
    let hash = blake3::hash(dono_pub);
    let bytes = hash.as_bytes();
    let mut valor = u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    let base = ALFABETO_TAG_VISUAL.len() as u64;
    let mut chars = [0u8; 4];
    for c in &mut chars {
        let idx = (valor % base) as usize;
        *c = ALFABETO_TAG_VISUAL[idx];
        valor /= base;
    }
    String::from_utf8(chars.to_vec()).expect("alfabeto ASCII válido")
}

/// Verifica uma assinatura Ed25519 estrita sobre `msg` usando a chave pública de 32 bytes.
pub fn verificar_assinatura_ed25519(
    pub_key: &[u8; 32],
    msg: &[u8],
    assinatura: &[u8; 64],
) -> ResRede<()> {
    let vk = VerifyingKey::from_bytes(pub_key)
        .map_err(|e| ErroRede::AssinaturaInvalida(format!("chave pública Ed25519 inválida: {e}")))?;
    let sig = Signature::from_bytes(assinatura);
    vk.verify_strict(msg, &sig)
        .map_err(|_| ErroRede::AssinaturaInvalida("assinatura Ed25519 não confere".into()))
}

/// Wrapper sensível para o código de recuperação Crockford Base32 exibido uma única vez.
///
/// - `Debug` mascarado (`"<oculto>"`) para nunca vazar em logs;
/// - `Drop` zera a memória via [`Zeroizing<String>`];
/// - Sem `Clone` nem `Display` banais; serializa apenas explicitamente para a resposta HTTP única.
pub struct CodigoRecuperacao(Zeroizing<String>);

impl CodigoRecuperacao {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for CodigoRecuperacao {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CodigoRecuperacao(<oculto>)")
    }
}

impl PartialEq for CodigoRecuperacao {
    fn eq(&self, other: &Self) -> bool {
        comparar_tempo_constante(self.0.as_bytes(), other.0.as_bytes())
    }
}

impl Eq for CodigoRecuperacao {}

impl Serialize for CodigoRecuperacao {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.as_str())
    }
}

/// Semente offline de 128 bits + checksum BLAKE3 de 32 bits (nunca gravada em disco).
///
/// Intencionalmente não implementa `Serialize`, `Deserialize` nem `Debug` expondo bytes.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct SementeOffline {
    entropia: [u8; TAMANHO_ENTROPIA],
}

impl fmt::Debug for SementeOffline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SementeOffline(<oculto>)")
    }
}

impl SementeOffline {
    /// Gera uma nova semente offline de 128 bits usando o CSPRNG do sistema.
    pub fn gerar() -> ResRede<Self> {
        let mut entropia = [0u8; TAMANHO_ENTROPIA];
        getrandom::getrandom(&mut entropia)
            .map_err(|e| ErroRede::Cripto(format!("falha ao gerar semente aleatória: {e}")))?;
        Ok(Self { entropia })
    }

    /// Formata a semente como código Crockford Base32 agrupado em `8 × 4`
    /// (`XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`), para exibição única na UI.
    pub fn formatar_codigo(&self) -> CodigoRecuperacao {
        let chk = calcular_checksum(&self.entropia);
        let mut payload = Zeroizing::new([0u8; TAMANHO_PAYLOAD_SEMENTE]);
        payload[..TAMANHO_ENTROPIA].copy_from_slice(&self.entropia);
        payload[TAMANHO_ENTROPIA..].copy_from_slice(&chk);

        let bruto = Zeroizing::new(codificador_crockford().encode(&*payload));
        let mut formatado = String::with_capacity(COMPRIMENTO_CODIGO_SEM_HIFENS + 7);
        for (i, ch) in bruto.chars().enumerate() {
            if i > 0 && i % 4 == 0 {
                formatado.push('-');
            }
            formatado.push(ch);
        }
        CodigoRecuperacao(Zeroizing::new(formatado))
    }

    /// Lê e valida um código de recuperação digitado pelo usuário.
    ///
    /// Ignora espaços e hífens, aceita minúsculas/maiúsculas e equivalências Crockford
    /// (`O`→`0`, `I`/`L`→`1`). Falha com [`ErroRede::SementeInvalida`] se o comprimento,
    /// alfabeto ou checksum BLAKE3 de 32 bits não conferirem.
    pub fn de_codigo(codigo: &str) -> ResRede<Self> {
        let mut normalizado = Zeroizing::new(String::with_capacity(COMPRIMENTO_CODIGO_SEM_HIFENS));
        for ch in codigo.chars() {
            if ch.is_ascii_whitespace() || ch == '-' {
                continue;
            }
            let up = ch.to_ascii_uppercase();
            let mapeado = match up {
                'O' => '0',
                'I' | 'L' => '1',
                outro => outro,
            };
            if !ALFABETO_CROCKFORD_BASE32.contains(mapeado) {
                return Err(ErroRede::SementeInvalida(format!(
                    "caractere inválido no código de recuperação: '{ch}'"
                )));
            }
            normalizado.push(mapeado);
        }

        if normalizado.len() != COMPRIMENTO_CODIGO_SEM_HIFENS {
            return Err(ErroRede::SementeInvalida(format!(
                "código de recuperação deve ter {COMPRIMENTO_CODIGO_SEM_HIFENS} caracteres (sem hífens), mas tem {}",
                normalizado.len()
            )));
        }

        let decodificado = Zeroizing::new(
            codificador_crockford()
                .decode(normalizado.as_bytes())
                .map_err(|_| ErroRede::SementeInvalida("falha ao decodificar código base32".into()))?,
        );
        if decodificado.len() != TAMANHO_PAYLOAD_SEMENTE {
            return Err(ErroRede::SementeInvalida(
                "comprimento interno inválido após decodificação".into(),
            ));
        }

        let mut entropia = [0u8; TAMANHO_ENTROPIA];
        entropia.copy_from_slice(&decodificado[..TAMANHO_ENTROPIA]);
        let chk_recebido = &decodificado[TAMANHO_ENTROPIA..];
        let chk_esperado = calcular_checksum(&entropia);

        if !comparar_tempo_constante(chk_recebido, &chk_esperado) {
            entropia.zeroize();
            return Err(ErroRede::SementeInvalida(
                "checksum do código de recuperação não confere (verifique se algum caractere foi digitado errado)".into(),
            ));
        }

        Ok(Self { entropia })
    }

    /// Deriva em RAM apenas a raiz Ed25519 (`dono_id`) e o par X25519 de recuperação (`R_pub`, `R_priv`).
    ///
    /// Nunca deriva chaves operacionais (`K_rede`, `K_catalogo`, `K_bancada`, `K_cofre_sync`).
    pub fn derivar_raiz(&self) -> MaterialRaiz {
        let hk = Hkdf::<Sha256>::new(None, &self.entropia);

        let mut raiz_ed25519_seed = [0u8; 32];
        hk.expand(DOMINIO_RAIZ_ED25519, &mut raiz_ed25519_seed)
            .expect("32 bytes é um comprimento válido para HKDF-SHA256");

        let mut r_priv = [0u8; 32];
        hk.expand(DOMINIO_RECUPERACAO_X25519, &mut r_priv)
            .expect("32 bytes é um comprimento válido para HKDF-SHA256");

        let signing = SigningKey::from_bytes(&raiz_ed25519_seed);
        let dono_pub = signing.verifying_key().to_bytes();

        let static_r = StaticSecret::from(r_priv);
        let r_pub = PublicKey::from(&static_r).to_bytes();

        MaterialRaiz {
            raiz_ed25519_seed,
            r_priv,
            dono_pub,
            r_pub,
        }
    }
}

/// Material criptográfico derivado da semente offline (vive exclusivamente em RAM, nunca em disco).
///
/// Intencionalmente não implementa `Serialize` nem `Deserialize` e zera suas chaves ao sair de escopo.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct MaterialRaiz {
    raiz_ed25519_seed: [u8; 32],
    r_priv: [u8; 32],
    dono_pub: [u8; 32],
    r_pub: [u8; 32],
}

impl fmt::Debug for MaterialRaiz {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaterialRaiz")
            .field("dono_id", &self.dono_id())
            .field("tag_visual", &self.tag_visual())
            .field("segredos", &"<oculto>")
            .finish()
    }
}

impl MaterialRaiz {
    /// Identificador canônico do dono (hex minúsculo da chave pública raiz Ed25519).
    pub fn dono_id(&self) -> String {
        dono_id_de_pub(&self.dono_pub)
    }

    /// Chave pública raiz Ed25519 (32 bytes).
    pub fn dono_pub(&self) -> [u8; 32] {
        self.dono_pub
    }

    /// Tag visual de 4 caracteres sem `0/o/1/l/i` (§3.3).
    pub fn tag_visual(&self) -> String {
        tag_de_id(&self.dono_pub)
    }

    /// Chave pública X25519 de recuperação (`R_pub`), persistida nos pares para embrulhar envelopes.
    pub fn r_pub(&self) -> [u8; 32] {
        self.r_pub
    }

    /// Assina uma mensagem com a chave privada raiz Ed25519 (criação da rede, arbitragem ou restore).
    pub fn assinar_com_raiz(&self, msg: &[u8]) -> [u8; 64] {
        let signing = SigningKey::from_bytes(&self.raiz_ed25519_seed);
        signing.sign(msg).to_bytes()
    }

    /// Constrói temporariamente a `SigningKey` Ed25519 da raiz em RAM (zerada no `Drop`).
    pub(crate) fn chave_assinatura_raiz(&self) -> SigningKey {
        SigningKey::from_bytes(&self.raiz_ed25519_seed)
    }

    /// Abre um [`EnvelopeChave`] endereçado a `R_pub` usando `R_priv` em RAM (fluxo de restore).
    pub fn abrir_envelope_recuperacao(&self, env: &EnvelopeChave) -> ResRede<ChaveSimetrica> {
        abrir_envelope_chave(&self.r_priv, env)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::rede::cripto::criar_envelope_chave;
    use crate::rede::tipos::TipoChave;

    #[test]
    fn gerar_formatar_e_reler_semente_com_tolerancia() {
        let semente = SementeOffline::gerar().unwrap();
        let codigo = semente.formatar_codigo();
        let codigo_str = codigo.as_str();

        // Exatamente 8 grupos de 4 caracteres separados por hífen
        let grupos: Vec<&str> = codigo_str.split('-').collect();
        assert_eq!(grupos.len(), 8);
        assert!(grupos.iter().all(|g| g.len() == 4));
        assert_eq!(codigo_str.len(), 39);

        // Parse exato
        let lida = SementeOffline::de_codigo(codigo_str).unwrap();
        assert_eq!(lida.formatar_codigo(), codigo);

        // Parse case-insensitive, sem hífens e com espaços extras
        let sem_hifens = format!("  {} \n", codigo_str.replace('-', " ").to_lowercase());
        let lida_tolerante = SementeOffline::de_codigo(&sem_hifens).unwrap();
        assert_eq!(lida_tolerante.formatar_codigo(), codigo);

        // Equivalência visual Crockford (0 <-> o, 1 <-> i/l)
        let com_ambiguos = codigo_str.replace('0', "o").replace('1', "l");
        let lida_crockford = SementeOffline::de_codigo(&com_ambiguos).unwrap();
        assert_eq!(lida_crockford.formatar_codigo(), codigo);
    }

    #[test]
    fn alterar_um_unico_caractere_falha_no_checksum() {
        let semente = SementeOffline::gerar().unwrap();
        let codigo = semente.formatar_codigo();
        let codigo_str = codigo.as_str();
        let chars: Vec<char> = codigo_str.chars().collect();

        for (idx, &ch) in chars.iter().enumerate() {
            if ch == '-' {
                continue;
            }
            // Troca para outro símbolo válido do alfabeto Crockford
            let substituto = if ch == 'A' { 'B' } else { 'A' };
            let mut alterado = chars.clone();
            alterado[idx] = substituto;
            let tentativa: String = alterado.into_iter().collect();
            let err = SementeOffline::de_codigo(&tentativa).unwrap_err();
            assert!(
                matches!(err, ErroRede::SementeInvalida(_)),
                "alteração na posição {idx} deveria falhar com SementeInvalida"
            );
        }

        // Comprimento inválido e caractere fora do alfabeto
        assert!(matches!(
            SementeOffline::de_codigo("ABCD-EFGH"),
            Err(ErroRede::SementeInvalida(_))
        ));
        assert!(matches!(
            SementeOffline::de_codigo(&codigo_str.replacen(|c| c != '-', "U", 1)),
            Err(ErroRede::SementeInvalida(_))
        ));
    }

    #[test]
    fn derivacao_raiz_deterministica_assinatura_tag_e_envelope_recuperacao() {
        let semente = SementeOffline::gerar().unwrap();
        let codigo = semente.formatar_codigo();

        let raiz1 = semente.derivar_raiz();
        let raiz2 = SementeOffline::de_codigo(codigo.as_str())
            .unwrap()
            .derivar_raiz();

        assert_eq!(raiz1.dono_id(), raiz2.dono_id());
        assert_eq!(raiz1.dono_pub(), raiz2.dono_pub());
        assert_eq!(raiz1.r_pub(), raiz2.r_pub());
        assert_eq!(raiz1.tag_visual(), raiz2.tag_visual());
        assert_ne!(raiz1.dono_pub(), raiz1.r_pub());

        // Tag visual: 4 chars sem 0/o/1/l/i
        let tag = raiz1.tag_visual();
        assert_eq!(tag.len(), 4);
        assert!(
            !tag.chars().any(|c| matches!(c, '0' | 'o' | '1' | 'l' | 'i')),
            "tag visual não pode conter caracteres ambíguos: {tag}"
        );

        // Assinatura Ed25519 pela raiz
        let msg = b"delegacao inicial do primeiro par";
        let sig = raiz1.assinar_com_raiz(msg);
        verificar_assinatura_ed25519(&raiz1.dono_pub(), msg, &sig).unwrap();
        assert!(verificar_assinatura_ed25519(&raiz1.dono_pub(), b"outra msg", &sig).is_err());

        // R_priv abre envelope selado para R_pub
        let k_bancada = ChaveSimetrica::gerar_aleatoria().unwrap();
        let env = criar_envelope_chave(
            "bancada:trabalho",
            1,
            TipoChave::Bancada,
            &raiz1.r_pub(),
            k_bancada.as_bytes(),
        )
        .unwrap();
        let recuperada = raiz2.abrir_envelope_recuperacao(&env).unwrap();
        assert_eq!(recuperada.as_bytes(), k_bancada.as_bytes());
    }

    #[test]
    fn debug_nao_vaza_segredos_da_semente_nem_da_raiz() {
        let semente = SementeOffline::gerar().unwrap();
        let dbg_s = format!("{semente:?}");
        assert!(dbg_s.contains("oculto"));

        let codigo = semente.formatar_codigo();
        let dbg_c = format!("{codigo:?}");
        assert!(dbg_c.contains("<oculto>"));
        assert!(!dbg_c.contains(&codigo.as_str()[..4]));
        assert_eq!(
            serde_json::to_string(&codigo).unwrap(),
            format!("\"{}\"", codigo.as_str())
        );

        let raiz = semente.derivar_raiz();
        let dbg_r = format!("{raiz:?}");
        assert!(dbg_r.contains(&raiz.dono_id()));
        assert!(dbg_r.contains("oculto"));
    }

    #[test]
    fn tag_visual_nunca_gera_caracteres_ambiguos_em_amostra_grande() {
        for i in 0u32..500 {
            let hash = blake3::hash(&i.to_be_bytes());
            let tag = tag_de_id(hash.as_bytes());
            assert_eq!(tag.len(), 4);
            assert!(
                !tag.chars().any(|c| matches!(c, '0' | 'o' | '1' | 'l' | 'i')),
                "tag inválida: {tag}"
            );
        }
    }
}
