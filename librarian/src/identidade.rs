//! Identidade própria do Librarian (papel `Librarian`, **sem** capacidade `admin`) e sua
//! participação em uma rede (`Membro`): atestado de vigência + `K_rede`.
//!
//! O Librarian só guarda **uma** chave simétrica: `K_rede` (admissão na rede, prova de posse no
//! handshake mTLS). Ela não decifra dado nenhum. `K_catalogo`, `K_bancada`, `K_cofre_sync`,
//! `K_canal` e `R_priv` nunca chegam aqui — se um pacote de boas-vindas trouxer qualquer
//! envelope que não seja de `K_rede`, o pareamento é recusado.
//!
//! No volume (`0o700`): `identidade/device.ed25519`, `identidade/device.x25519` (`0o600`) e
//! `donos/<dono_id>/membro.json` (`0o600`).

use std::path::{Path, PathBuf};

use atelier_core::rede::cripto::{ChaveSimetrica, abrir_envelope_chave};
use atelier_core::rede::pareamento::{PacoteBoasVindas, SolicitacaoDelegacao};
use atelier_core::rede::transporte::IdentidadeTransporte;
use atelier_core::rede::{AtestadoVigencia, ErroRede, PapelDispositivo, ResRede, TipoChave};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::config::{preparar_diretorio_privado, validar_dono_id};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn de_hex_32(texto: &str) -> ResRede<[u8; 32]> {
    let t = texto.trim();
    if t.len() != 64 || !t.is_ascii() {
        return Err(ErroRede::FormatoInvalido("chave de 32 bytes em hex malformada".into()));
    }
    let mut out = [0u8; 32];
    for (i, par) in t.as_bytes().chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(par).unwrap_or("zz"), 16)
            .map_err(|_| ErroRede::FormatoInvalido("chave em hex com caractere inválido".into()))?;
    }
    Ok(out)
}

/// Grava um arquivo privado (`0o600`) de forma atômica.
pub(crate) fn gravar_privado(destino: &Path, conteudo: &[u8]) -> ResRede<()> {
    use std::io::Write;
    let tmp = destino.with_extension("tmp");
    let mut opcoes = std::fs::OpenOptions::new();
    opcoes.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opcoes.mode(0o600);
    }
    let mut f = opcoes.open(&tmp)?;
    f.write_all(conteudo)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, destino)?;
    Ok(())
}

/// Lê um arquivo privado; no POSIX, corrige permissão frouxa para `0o600` (ou recusa).
fn ler_privado(caminho: &Path) -> ResRede<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = std::fs::metadata(caminho)?.permissions().mode() & 0o777;
        if modo & 0o077 != 0 {
            std::fs::set_permissions(caminho, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
                ErroRede::Io(format!(
                    "'{}' tem permissão {modo:o} (deveria ser 600) e não foi possível corrigir: {e}",
                    caminho.display()
                ))
            })?;
        }
    }
    Ok(std::fs::read_to_string(caminho)?)
}

/// Chaves do dispositivo Librarian (Ed25519 para assinar, X25519 para receber envelopes).
pub struct IdentidadeLibrarian {
    assinatura: SigningKey,
    x25519_priv: Zeroizing<[u8; 32]>,
    nome: String,
}

impl IdentidadeLibrarian {
    /// Carrega do volume ou cria na primeira execução.
    pub fn carregar_ou_criar(dados: &Path, nome: &str) -> ResRede<Self> {
        let dir = dados.join("identidade");
        preparar_diretorio_privado(&dir)?;
        let f_ed = dir.join("device.ed25519");
        let f_x = dir.join("device.x25519");
        if f_ed.exists() && f_x.exists() {
            let seed = Zeroizing::new(de_hex_32(&ler_privado(&f_ed)?)?);
            let x = Zeroizing::new(de_hex_32(&ler_privado(&f_x)?)?);
            return Ok(Self {
                assinatura: SigningKey::from_bytes(&seed),
                x25519_priv: x,
                nome: nome.to_string(),
            });
        }
        let mut seed = Zeroizing::new([0u8; 32]);
        let mut x = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut *seed).map_err(|e| ErroRede::Cripto(format!("CSPRNG indisponível: {e}")))?;
        getrandom::getrandom(&mut *x).map_err(|e| ErroRede::Cripto(format!("CSPRNG indisponível: {e}")))?;
        gravar_privado(&f_ed, hex(&*seed).as_bytes())?;
        gravar_privado(&f_x, hex(&*x).as_bytes())?;
        Ok(Self {
            assinatura: SigningKey::from_bytes(&seed),
            x25519_priv: x,
            nome: nome.to_string(),
        })
    }

    /// Identidade efêmera em memória (testes).
    pub fn efemera(nome: &str) -> ResRede<Self> {
        let mut seed = Zeroizing::new([0u8; 32]);
        let mut x = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut *seed).map_err(|e| ErroRede::Cripto(e.to_string()))?;
        getrandom::getrandom(&mut *x).map_err(|e| ErroRede::Cripto(e.to_string()))?;
        Ok(Self {
            assinatura: SigningKey::from_bytes(&seed),
            x25519_priv: x,
            nome: nome.to_string(),
        })
    }

    pub fn device_pub(&self) -> [u8; 32] {
        self.assinatura.verifying_key().to_bytes()
    }

    pub fn x25519_pub(&self) -> [u8; 32] {
        PublicKey::from(&StaticSecret::from(*self.x25519_priv)).to_bytes()
    }

    pub fn device_id(&self) -> String {
        format!("librarian-{}", hex(&self.device_pub()[..6]))
    }

    pub fn nome(&self) -> &str {
        &self.nome
    }

    pub fn chave_assinatura(&self) -> &SigningKey {
        &self.assinatura
    }

    /// Pedido de delegação para o pareamento (papel `Librarian`, nunca `admin`).
    pub fn solicitacao_delegacao(&self) -> SolicitacaoDelegacao {
        SolicitacaoDelegacao {
            device_id: self.device_id(),
            device_pub: self.device_pub(),
            x25519_pub: self.x25519_pub(),
            nome: self.nome.clone(),
            papel: PapelDispositivo::Librarian,
            os: std::env::consts::OS.to_string(),
            agentes_disponiveis: Vec::new(),
        }
    }

    /// Valida o pacote de boas-vindas do pareamento e devolve a participação na rede.
    ///
    /// Recusa pacote sem atestado, com papel/`device_pub` trocados, com capacidade `admin` ou
    /// com **qualquer** envelope que não seja `K_rede`.
    pub fn aceitar_boas_vindas(&self, pacote: &PacoteBoasVindas) -> ResRede<Membro> {
        validar_dono_id(&pacote.dono_id)?;
        let atestado = pacote
            .atestado
            .clone()
            .ok_or_else(|| ErroRede::Pareamento("pacote de boas-vindas sem atestado de vigência".into()))?;
        if atestado.device_pub != self.device_pub() {
            return Err(ErroRede::Pareamento("atestado emitido para outro dispositivo".into()));
        }
        if atestado.papel != PapelDispositivo::Librarian {
            return Err(ErroRede::Pareamento("atestado não é de Librarian".into()));
        }
        if atestado.dono_id != pacote.dono_id {
            return Err(ErroRede::Pareamento("dono_id do atestado diverge do pacote".into()));
        }
        if atestado.capacidades.iter().any(|c| c == "admin") {
            return Err(ErroRede::NaoAutorizado("Librarian não pode ter capacidade admin".into()));
        }
        let meu_pub = self.x25519_pub();
        let mut k_rede = Vec::new();
        for env in &pacote.envelopes {
            if env.tipo_chave != TipoChave::Rede {
                return Err(ErroRede::NaoAutorizado(format!(
                    "pacote traz envelope de {:?} ('{}'): o Librarian só pode receber K_rede (Zero-Knowledge)",
                    env.tipo_chave, env.escopo_id
                )));
            }
            if env.destinatario_pub != meu_pub {
                return Err(ErroRede::Pareamento("envelope destinado a outro dispositivo".into()));
            }
            let chave = abrir_envelope_chave(&self.x25519_priv, env)?;
            k_rede.push((env.chave_versao, *chave.as_bytes()));
        }
        if k_rede.is_empty() {
            return Err(ErroRede::Pareamento("pacote sem K_rede".into()));
        }
        Ok(Membro {
            dono_id: pacote.dono_id.clone(),
            atestado,
            k_rede: k_rede
                .into_iter()
                .map(|(versao, k)| ChaveRedeArquivada { versao, chave_hex: hex(&k) })
                .collect(),
        })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct ChaveRedeArquivada {
    versao: u32,
    chave_hex: String,
}

/// Participação do Librarian na rede de um dono.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Membro {
    pub dono_id: String,
    pub atestado: AtestadoVigencia,
    k_rede: Vec<ChaveRedeArquivada>,
}

impl std::fmt::Debug for Membro {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Membro")
            .field("dono_id", &self.dono_id)
            .field("k_rede", &"<oculto>")
            .finish()
    }
}

impl Membro {
    pub fn caminho(dados: &Path, dono_id: &str) -> PathBuf {
        dados.join("donos").join(dono_id).join("membro.json")
    }

    /// Grava `donos/<dono_id>/membro.json` (`0o600`).
    pub fn salvar(&self, dados: &Path) -> ResRede<()> {
        validar_dono_id(&self.dono_id)?;
        let dir = dados.join("donos").join(&self.dono_id);
        preparar_diretorio_privado(&dados.join("donos"))?;
        preparar_diretorio_privado(&dir)?;
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando membro: {e}")))?;
        gravar_privado(&Self::caminho(dados, &self.dono_id), &json)
    }

    /// Carrega o `membro.json` de um dono, se existir.
    pub fn carregar(dados: &Path, dono_id: &str) -> ResRede<Option<Self>> {
        let caminho = Self::caminho(dados, dono_id);
        if !caminho.exists() {
            return Ok(None);
        }
        let texto = ler_privado(&caminho)?;
        let membro: Self = serde_json::from_str(&texto)
            .map_err(|e| ErroRede::FormatoInvalido(format!("membro.json corrompido: {e}")))?;
        if membro.dono_id != dono_id {
            return Err(ErroRede::Invalido("membro.json de outro dono_id".into()));
        }
        Ok(Some(membro))
    }

    /// `dono_id`s com `membro.json` no volume.
    pub fn listar(dados: &Path) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(dados.join("donos")) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| validar_dono_id(n).is_ok() && Self::caminho(dados, n).exists())
            .collect();
        ids.sort();
        ids
    }

    /// Identidade pronta para o transporte mTLS (anel de `K_rede` + chave de assinatura + atestado).
    pub fn para_transporte(&self, identidade: &IdentidadeLibrarian) -> ResRede<IdentidadeTransporte> {
        let mut anel = Vec::new();
        for k in &self.k_rede {
            anel.push((k.versao, ChaveSimetrica::de_bytes(de_hex_32(&k.chave_hex)?)));
        }
        Ok(IdentidadeTransporte {
            k_rede_vigentes: anel,
            chave_privada: identidade.chave_assinatura().clone(),
            atestado: self.atestado.clone(),
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use atelier_core::rede::cripto::criar_envelope_chave;
    use atelier_core::rede::vigencia::criar_atestado_inicial;
    use atelier_core::rede::CabecaLog;

    fn pacote_para(lib: &IdentidadeLibrarian, tipo: TipoChave, escopo: &str) -> PacoteBoasVindas {
        let delegador = SigningKey::from_bytes(&[9u8; 32]);
        let dono_id = "ab".repeat(32);
        let atestado = criar_atestado_inicial(
            dono_id.clone(),
            PapelDispositivo::Librarian,
            vec!["sync".into()],
            CabecaLog { seq: 2, hash: [1; 32] },
            1_800_000_000,
            lib.chave_assinatura(),
            &delegador,
        )
        .unwrap();
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        PacoteBoasVindas {
            dono_id,
            atestado: Some(atestado),
            envelopes: vec![criar_envelope_chave(escopo, 1, tipo, &lib.x25519_pub(), k.as_bytes()).unwrap()],
            enderecos_pares: vec![],
            payload_extra: vec![],
        }
    }

    #[test]
    fn identidade_persiste_com_permissao_0600() {
        let dir = tempfile::tempdir().unwrap();
        let a = IdentidadeLibrarian::carregar_ou_criar(dir.path(), "nas").unwrap();
        let b = IdentidadeLibrarian::carregar_ou_criar(dir.path(), "nas").unwrap();
        assert_eq!(a.device_pub(), b.device_pub());
        assert_eq!(a.x25519_pub(), b.x25519_pub());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["device.ed25519", "device.x25519"] {
                let modo = std::fs::metadata(dir.path().join("identidade").join(f)).unwrap().permissions().mode() & 0o777;
                assert_eq!(modo, 0o600, "{f}");
            }
        }
    }

    #[test]
    fn aceita_so_k_rede_e_recusa_qualquer_outra_chave() {
        let lib = IdentidadeLibrarian::efemera("nas").unwrap();
        let ok = lib.aceitar_boas_vindas(&pacote_para(&lib, TipoChave::Rede, "rede")).unwrap();
        assert_eq!(ok.dono_id, "ab".repeat(32));

        for (tipo, escopo) in [
            (TipoChave::Bancada, "bancada:b1"),
            (TipoChave::CofreSync, "cofre:b1"),
            (TipoChave::Catalogo, "catalogo_dono"),
            (TipoChave::Canal, "canal:c1"),
        ] {
            let erro = lib.aceitar_boas_vindas(&pacote_para(&lib, tipo, escopo)).unwrap_err();
            assert!(matches!(erro, ErroRede::NaoAutorizado(_)), "{tipo:?}: {erro}");
        }
    }

    #[test]
    fn membro_salva_e_recarrega_sem_expor_a_chave_no_debug() {
        let dir = tempfile::tempdir().unwrap();
        crate::config::preparar_diretorio_privado(dir.path()).unwrap();
        let lib = IdentidadeLibrarian::efemera("nas").unwrap();
        let membro = lib.aceitar_boas_vindas(&pacote_para(&lib, TipoChave::Rede, "rede")).unwrap();
        membro.salvar(dir.path()).unwrap();
        let de_volta = Membro::carregar(dir.path(), &membro.dono_id).unwrap().unwrap();
        assert_eq!(de_volta, membro);
        assert_eq!(Membro::listar(dir.path()), vec![membro.dono_id.clone()]);
        assert!(!format!("{membro:?}").contains("chave_hex"));
        let transporte = membro.para_transporte(&lib).unwrap();
        assert_eq!(transporte.k_rede_vigentes.len(), 1);
    }
}
