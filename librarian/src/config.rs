//! Configuração do Librarian: TOML opcional + variáveis de ambiente (as variáveis vencem o TOML).
//!
//! Variáveis reconhecidas:
//!
//! | Variável | Padrão | Significado |
//! |---|---|---|
//! | `ATELIER_LIBRARIAN_DADOS` | `/data` | volume único persistente |
//! | `ATELIER_LIBRARIAN_PORTA` | `7479` | porta TCP (mTLS) |
//! | `ATELIER_LIBRARIAN_BIND` | `0.0.0.0` | endereço de escuta |
//! | `ATELIER_LIBRARIAN_CONFIG` | — | caminho de um `librarian.toml` |
//! | `ATELIER_LIBRARIAN_SLOTS` | `16` | slots de E/S concorrentes (escalonador) |
//! | `ATELIER_LIBRARIAN_NOME` | `librarian` | nome mostrado ao parear |
//! | `ATELIER_LIBRARIAN_DONOS` | — | lista (vírgula) de `dono_id`s; liga o modo multiusuário |
//! | `ATELIER_LIBRARIAN_COTA_BYTES` | `107374182400` (100 GiB) | cota máxima em bytes por dono |

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use atelier_core::rede::{ErroRede, ResRede};
use serde::Deserialize;

/// Volume padrão dentro do container.
pub const DADOS_PADRAO: &str = "/data";
/// Porta padrão do Librarian (a da rede pessoal é 7478).
pub const PORTA_PADRAO_LIBRARIAN: u16 = 7479;
/// Slots de E/S padrão.
pub const SLOTS_PADRAO: usize = 16;
/// Teto de slots aceito.
pub const SLOTS_MAXIMO: usize = 1024;
/// Cota padrão por dono (100 GiB).
pub const COTA_PADRAO_BYTES_POR_DONO: u64 = 100 * 1024 * 1024 * 1024;

/// Um `dono_id` permitido (modo multiusuário) e a porta do seu endpoint mTLS.
///
/// Cada dono tem a própria identidade de Librarian (atestado + `K_rede`), por isso cada um
/// escuta numa porta própria: o transporte mTLS apresenta uma identidade por listener.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DonoConfig {
    pub id: String,
    pub porta: u16,
}

/// Configuração validada do daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigLibrarian {
    pub dados: PathBuf,
    pub porta: u16,
    pub bind: IpAddr,
    pub nome: String,
    pub total_slots: usize,
    /// Cota máxima de armazenamento (em bytes) por namespace de dono.
    pub cota_bytes_por_dono: u64,
    /// `true` quando há lista explícita de donos (ACL + isolamento por namespace).
    pub multiusuario: bool,
    /// Donos permitidos com suas portas (vazio no modo de um dono só, pinado no pareamento).
    pub donos: Vec<DonoConfig>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct ArquivoToml {
    dados: Option<PathBuf>,
    porta: Option<u16>,
    bind: Option<String>,
    nome: Option<String>,
    total_slots: Option<usize>,
    cota_bytes_por_dono: Option<u64>,
    multiusuario: Option<MultiusuarioToml>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(deny_unknown_fields)]
struct MultiusuarioToml {
    #[serde(default)]
    donos: Vec<DonoToml>,
}

#[derive(Deserialize, Debug)]
#[serde(untagged)]
enum DonoToml {
    Id(String),
    Completo { id: String, porta: Option<u16> },
}

/// Confere o formato de um `dono_id` (hex minúsculo de 64 caracteres = chave pública raiz).
pub fn validar_dono_id(id: &str) -> ResRede<()> {
    if id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        Ok(())
    } else {
        Err(ErroRede::Invalido(format!(
            "dono_id inválido (esperado hex minúsculo de 64 caracteres): '{id}'"
        )))
    }
}

/// Converte um `dono_id` na chave pública raiz Ed25519 (32 bytes).
pub fn raiz_pub_de_dono_id(id: &str) -> ResRede<[u8; 32]> {
    validar_dono_id(id)?;
    let mut out = [0u8; 32];
    for (i, par) in id.as_bytes().chunks(2).enumerate() {
        let texto = std::str::from_utf8(par).map_err(|_| ErroRede::Invalido("dono_id não é ASCII".into()))?;
        out[i] = u8::from_str_radix(texto, 16)
            .map_err(|_| ErroRede::Invalido("dono_id não é hexadecimal".into()))?;
    }
    Ok(out)
}

impl ConfigLibrarian {
    /// Carrega do ambiente do processo (e do TOML apontado por `ATELIER_LIBRARIAN_CONFIG`).
    pub fn carregar() -> ResRede<Self> {
        Self::carregar_de(&|chave| std::env::var(chave).ok())
    }

    /// Variante testável: `ambiente` devolve o valor de cada variável.
    pub fn carregar_de(ambiente: &dyn Fn(&str) -> Option<String>) -> ResRede<Self> {
        let arquivo = match ambiente("ATELIER_LIBRARIAN_CONFIG").filter(|c| !c.trim().is_empty()) {
            Some(caminho) => {
                let texto = std::fs::read_to_string(&caminho)
                    .map_err(|e| ErroRede::Io(format!("não foi possível ler o TOML '{caminho}': {e}")))?;
                toml::from_str::<ArquivoToml>(&texto)
                    .map_err(|e| ErroRede::Invalido(format!("TOML inválido em '{caminho}': {e}")))?
            }
            None => ArquivoToml::default(),
        };

        let dados = ambiente("ATELIER_LIBRARIAN_DADOS")
            .map(PathBuf::from)
            .or(arquivo.dados)
            .unwrap_or_else(|| PathBuf::from(DADOS_PADRAO));

        let porta = match ambiente("ATELIER_LIBRARIAN_PORTA") {
            Some(v) => v
                .trim()
                .parse::<u16>()
                .map_err(|_| ErroRede::Invalido(format!("ATELIER_LIBRARIAN_PORTA inválida: '{v}'")))?,
            None => arquivo.porta.unwrap_or(PORTA_PADRAO_LIBRARIAN),
        };

        let bind_texto = ambiente("ATELIER_LIBRARIAN_BIND")
            .or(arquivo.bind)
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let bind: IpAddr = bind_texto
            .trim()
            .parse()
            .map_err(|_| ErroRede::Invalido(format!("endereço de bind inválido: '{bind_texto}'")))?;

        let nome = ambiente("ATELIER_LIBRARIAN_NOME")
            .or(arquivo.nome)
            .unwrap_or_else(|| "librarian".to_string());

        let total_slots = match ambiente("ATELIER_LIBRARIAN_SLOTS") {
            Some(v) => v
                .trim()
                .parse::<usize>()
                .map_err(|_| ErroRede::Invalido(format!("ATELIER_LIBRARIAN_SLOTS inválido: '{v}'")))?,
            None => arquivo.total_slots.unwrap_or(SLOTS_PADRAO),
        };

        let cota_bytes_por_dono = match ambiente("ATELIER_LIBRARIAN_COTA_BYTES") {
            Some(v) => v
                .trim()
                .parse::<u64>()
                .map_err(|_| ErroRede::Invalido(format!("ATELIER_LIBRARIAN_COTA_BYTES inválido: '{v}'")))?,
            None => arquivo.cota_bytes_por_dono.unwrap_or(COTA_PADRAO_BYTES_POR_DONO),
        };

        let mut pedidos: Vec<(String, Option<u16>)> = Vec::new();
        if let Some(env_donos) = ambiente("ATELIER_LIBRARIAN_DONOS").filter(|v| !v.trim().is_empty()) {
            for id in env_donos.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                pedidos.push((id.to_string(), None));
            }
        } else if let Some(multi) = arquivo.multiusuario {
            for dono in multi.donos {
                match dono {
                    DonoToml::Id(id) => pedidos.push((id, None)),
                    DonoToml::Completo { id, porta } => pedidos.push((id, porta)),
                }
            }
        }
        let multiusuario = !pedidos.is_empty();
        let donos = pedidos
            .into_iter()
            .enumerate()
            .map(|(i, (id, porta_propria))| {
                let sequencial = u32::from(porta) + i as u32;
                let porta_dono = match porta_propria {
                    Some(p) => p,
                    None => u16::try_from(sequencial).unwrap_or(0),
                };
                DonoConfig { id, porta: porta_dono }
            })
            .collect();

        let cfg = Self {
            dados,
            porta,
            bind,
            nome,
            total_slots,
            cota_bytes_por_dono,
            multiusuario,
            donos,
        };
        cfg.validar_valores()?;
        Ok(cfg)
    }

    /// Validação dos valores (sem tocar no disco).
    pub fn validar_valores(&self) -> ResRede<()> {
        if self.porta == 0 {
            return Err(ErroRede::Invalido("porta TCP 0 é inválida para o Librarian".into()));
        }
        if self.total_slots < 2 || self.total_slots > SLOTS_MAXIMO {
            return Err(ErroRede::Invalido(format!(
                "total de slots deve ficar entre 2 e {SLOTS_MAXIMO} (veio {})",
                self.total_slots
            )));
        }
        if self.cota_bytes_por_dono == 0 {
            return Err(ErroRede::Invalido("cota_bytes_por_dono deve ser maior que zero".into()));
        }
        if self.nome.trim().is_empty() || self.nome.len() > 64 || self.nome.chars().any(char::is_control) {
            return Err(ErroRede::Invalido("nome do Librarian inválido (1 a 64 caracteres, sem controle)".into()));
        }
        if !self.dados.is_absolute() {
            return Err(ErroRede::Invalido(format!(
                "diretório de dados deve ser caminho absoluto: '{}'",
                self.dados.display()
            )));
        }
        let mut ids = BTreeSet::new();
        let mut portas = BTreeSet::new();
        for dono in &self.donos {
            validar_dono_id(&dono.id)?;
            if dono.porta == 0 {
                return Err(ErroRede::Invalido(format!(
                    "porta inválida (0 ou fora de 1..=65535) para o dono '{}'",
                    dono.id
                )));
            }
            if !ids.insert(dono.id.clone()) {
                return Err(ErroRede::Invalido(format!("dono_id repetido: '{}'", dono.id)));
            }
            if !portas.insert(dono.porta) {
                return Err(ErroRede::Invalido(format!("porta repetida entre donos: {}", dono.porta)));
            }
        }
        Ok(())
    }

    /// Prepara o volume de dados: cria o diretório, confere que é diretório gravável e,
    /// no POSIX, garante permissão `0o700` (corrige se for dono; recusa se não conseguir).
    pub fn preparar_dados(&self) -> ResRede<()> {
        preparar_diretorio_privado(&self.dados)
    }

    /// `dono_id` permitido? No modo de um dono só (lista vazia) qualquer id válido passa
    /// (o dono único é pinado no pareamento).
    pub fn dono_permitido(&self, id: &str) -> bool {
        validar_dono_id(id).is_ok() && (!self.multiusuario || self.donos.iter().any(|d| d.id == id))
    }
}

/// Cria (se faltar) um diretório e garante `0o700` no POSIX.
pub fn preparar_diretorio_privado(caminho: &Path) -> ResRede<()> {
    if caminho.exists() && !caminho.is_dir() {
        return Err(ErroRede::Invalido(format!(
            "'{}' existe mas não é um diretório",
            caminho.display()
        )));
    }
    std::fs::create_dir_all(caminho)
        .map_err(|e| ErroRede::Io(format!("não foi possível criar '{}': {e}", caminho.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = std::fs::metadata(caminho)?.permissions().mode() & 0o777;
        if modo != 0o700 {
            std::fs::set_permissions(caminho, std::fs::Permissions::from_mode(0o700)).map_err(|e| {
                ErroRede::Io(format!(
                    "'{}' tem permissão {modo:o} e não foi possível ajustar para 700: {e}",
                    caminho.display()
                ))
            })?;
        }
    }
    let prova = caminho.join(".gravavel");
    std::fs::write(&prova, b"ok")
        .map_err(|e| ErroRede::Io(format!("diretório '{}' não é gravável: {e}", caminho.display())))?;
    let _ = std::fs::remove_file(prova);
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::collections::HashMap;

    fn amb(pares: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let mapa: HashMap<String, String> = pares.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| mapa.get(k).cloned()
    }

    #[test]
    fn padroes() {
        let c = ConfigLibrarian::carregar_de(&amb(&[])).unwrap();
        assert_eq!(c.dados, PathBuf::from("/data"));
        assert_eq!(c.porta, 7479);
        assert_eq!(c.bind.to_string(), "0.0.0.0");
        assert_eq!(c.total_slots, 16);
        assert!(!c.multiusuario && c.donos.is_empty());
    }

    #[test]
    fn ambiente_vence_toml_e_rejeita_porta_zero() {
        let dir = tempfile::tempdir().unwrap();
        let toml = dir.path().join("librarian.toml");
        std::fs::write(&toml, "porta = 9000\nbind = \"10.0.0.5\"\ntotal_slots = 8\n").unwrap();
        let t = toml.to_str().unwrap();
        let c = ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_CONFIG", t), ("ATELIER_LIBRARIAN_PORTA", "9100")])).unwrap();
        assert_eq!((c.porta, c.total_slots, c.bind.to_string()), (9100, 8, "10.0.0.5".to_string()));
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_PORTA", "0")])).is_err());
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_PORTA", "abc")])).is_err());
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_SLOTS", "1")])).is_err());
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_BIND", "nao-ip")])).is_err());
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_DADOS", "relativo/x")])).is_err());
    }

    #[test]
    fn multiusuario_valida_ids_e_atribui_portas() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let lista = format!("{a},{b}");
        let c = ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_DONOS", lista.as_str())])).unwrap();
        assert!(c.multiusuario);
        assert_eq!(c.donos[0].porta, 7479);
        assert_eq!(c.donos[1].porta, 7480);
        assert!(c.dono_permitido(&a) && !c.dono_permitido(&"c".repeat(64)));
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_DONOS", "curto")])).is_err());
        let repetido = format!("{a},{a}");
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_DONOS", repetido.as_str())])).is_err());
    }

    #[test]
    fn toml_com_chave_desconhecida_e_recusado() {
        let dir = tempfile::tempdir().unwrap();
        let toml = dir.path().join("l.toml");
        std::fs::write(&toml, "portaa = 1\n").unwrap();
        assert!(ConfigLibrarian::carregar_de(&amb(&[("ATELIER_LIBRARIAN_CONFIG", toml.to_str().unwrap())])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn preparar_dados_forca_0700() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let alvo = dir.path().join("vol");
        std::fs::create_dir(&alvo).unwrap();
        std::fs::set_permissions(&alvo, std::fs::Permissions::from_mode(0o777)).unwrap();
        preparar_diretorio_privado(&alvo).unwrap();
        assert_eq!(std::fs::metadata(&alvo).unwrap().permissions().mode() & 0o777, 0o700);
        let arquivo = dir.path().join("arq");
        std::fs::write(&arquivo, b"x").unwrap();
        assert!(preparar_diretorio_privado(&arquivo).is_err());
    }

    #[test]
    fn raiz_pub_de_dono_id_converte_hex() {
        let id = format!("{}{}", "00".repeat(31), "ff");
        let pub_bytes = raiz_pub_de_dono_id(&id).unwrap();
        assert_eq!(pub_bytes[31], 0xff);
        assert!(raiz_pub_de_dono_id("zz").is_err());
        assert!(validar_dono_id(&"A".repeat(64)).is_err());
    }
}
