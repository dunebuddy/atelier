//! Canais de distribuição das atualizações do app (issue #152).
//!
//! Cada instalação escolhe o canal dela (`[local] canal_atualizacao` do `config.toml`; **nunca** sincroniza pela rede
//! entre PCs, pois cada máquina decide se quer ficar no Estável ou testar os pré-lançamentos). O canal só decide **qual
//! manifesto** (`latest*.json`) o atualizador do Tauri consulta; a assinatura Minisign dos instaladores é a mesma nos
//! dois (`plugins.updater.pubkey` do `tauri.conf.json`).
//!
//! Para ganhar um canal novo (`canary`, `debug`...) basta uma linha em [`CANAIS`]: a configuração, a API
//! (`/api/atualizacao/canal`), o atualizador do Tauri e a tela leem o catálogo e não precisam de outra mudança.
//!
//! O catálogo tem de ficar em dia com `scripts/publicar-canal-rc.mjs` e `.github/workflows/release.yml`, que são quem
//! publica os manifestos nesses endereços.

use serde::{Deserialize, Serialize};

/// Um canal de atualização.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct CanalAtualizacao {
    /// O identificador gravado no `config.toml` (`release`, `rc`...).
    pub id: &'static str,
    /// O nome que a tela mostra.
    pub nome: &'static str,
    /// Uma frase sobre o que o canal recebe.
    pub descricao: &'static str,
    /// O manifesto que o atualizador do Tauri consulta neste canal.
    pub endpoint: &'static str,
    /// `true` quando o canal oferece pré-lançamentos (`X.Y.Z-rc.N`) além das versões finais.
    pub prerelease: bool,
}

/// O canal padrão: Estável.
pub const CANAL_PADRAO: &str = "release";

/// O catálogo de canais. O primeiro é o padrão.
pub const CANAIS: &[CanalAtualizacao] = &[
    CanalAtualizacao {
        id: "release",
        nome: "Estável",
        descricao: "Recebe só versões finais, já validadas.",
        endpoint: "https://github.com/dunebuddy/atelier/releases/latest/download/latest.json",
        prerelease: false,
    },
    CanalAtualizacao {
        id: "rc",
        nome: "Release Candidate (RC)",
        descricao: "Recebe os pré-lançamentos (vX.Y.Z-rc.N) para testar antes, além das versões finais promovidas.",
        endpoint: "https://github.com/dunebuddy/atelier/releases/download/rc-latest/latest-rc.json",
        prerelease: true,
    },
];

/// O nome do canal padrão, para o `#[serde(default = ...)]`.
pub fn canal_padrao() -> String {
    CANAL_PADRAO.to_string()
}

/// O catálogo de canais, na ordem em que a tela os mostra.
pub fn canais() -> &'static [CanalAtualizacao] {
    CANAIS
}

/// O canal do catálogo com este identificador (já normalizado).
pub fn canal(id: &str) -> Option<&'static CanalAtualizacao> {
    CANAIS.iter().find(|c| c.id == id)
}

/// Resolve o que veio do `config.toml` ou da tela para um identificador do catálogo, aceitando apelidos (`estavel`,
/// `stable`, vazio = Estável). `None` para um canal que esta versão não conhece.
pub fn resolver_canal(texto: &str) -> Option<String> {
    let t = texto.trim().to_lowercase();
    let id = match t.as_str() {
        "" | "estavel" | "estável" | "stable" | "final" => CANAL_PADRAO,
        "release candidate" | "release-candidate" | "release_candidate" | "candidata" => "rc",
        outro => outro,
    };
    canal(id).map(|c| c.id.to_string())
}

/// Como [`resolver_canal`], mas um canal desconhecido volta para o padrão (`release`): ao ler a configuração o seguro é
/// ficar no Estável, nunca num canal de pré-lançamento por engano.
pub fn normalizar_canal(texto: &str) -> String {
    resolver_canal(texto).unwrap_or_else(canal_padrao)
}

/// O manifesto que o atualizador consulta no canal. Canal desconhecido usa o do Estável.
pub fn endpoint_do_canal(canal_id: &str) -> &'static str {
    let id = normalizar_canal(canal_id);
    canal(&id).map(|c| c.endpoint).unwrap_or(CANAIS[0].endpoint)
}

/// `true` se a versão é um pré-lançamento semver (`0.9.1-rc.1`; o `v` da tag e o `+build` não contam).
pub fn eh_prerelease(versao: &str) -> bool {
    let v = versao.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next().unwrap_or(v);
    match v.split_once('-') {
        Some((nucleo, pre)) => !nucleo.is_empty() && !pre.is_empty(),
        None => false,
    }
}

/// `#[serde(deserialize_with)]` do `ConfigLocal.canal_atualizacao`: normaliza ao ler, e tolera valor que não é texto.
pub fn deserializar_canal<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Option::<toml::Value>::deserialize(d)?;
    Ok(match v {
        Some(toml::Value::String(s)) => normalizar_canal(&s),
        _ => canal_padrao(),
    })
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn catalogo_comeca_no_padrao_e_tem_endpoints_https() {
        assert_eq!(CANAIS[0].id, CANAL_PADRAO);
        assert_eq!(canal_padrao(), "release");
        let ids: Vec<_> = CANAIS.iter().map(|c| c.id).collect();
        assert_eq!(ids, ["release", "rc"]);
        for c in CANAIS {
            assert!(c.endpoint.starts_with("https://"), "{}: o updater só aceita https", c.id);
            assert!(c.endpoint.ends_with(".json"));
            assert!(!c.nome.is_empty() && !c.descricao.is_empty());
        }
        // o Estável nunca oferece pré-lançamento; o RC, sim
        assert!(!canal("release").unwrap().prerelease);
        assert!(canal("rc").unwrap().prerelease);
    }

    #[test]
    fn endpoints_dos_canais() {
        assert_eq!(endpoint_do_canal("release"), "https://github.com/dunebuddy/atelier/releases/latest/download/latest.json");
        assert_eq!(endpoint_do_canal("rc"), "https://github.com/dunebuddy/atelier/releases/download/rc-latest/latest-rc.json");
        // desconhecido, vazio ou futuro ainda não cadastrado: Estável
        assert_eq!(endpoint_do_canal("canary"), endpoint_do_canal("release"));
        assert_eq!(endpoint_do_canal(""), endpoint_do_canal("release"));
        // o mesmo manifesto que o `tauri.conf.json` traz como padrão do Estável
        let conf = include_str!("../../src-tauri/tauri.conf.json");
        assert!(conf.contains(endpoint_do_canal("release")), "o catálogo e o tauri.conf.json têm de apontar para o mesmo Estável");
    }

    #[test]
    fn normaliza_apelidos_e_cai_no_estavel() {
        for t in ["release", " Release ", "ESTAVEL", "estável", "stable", "", "  ", "canary", "debug", "lixo"] {
            assert_eq!(normalizar_canal(t), "release", "{t:?}");
        }
        for t in ["rc", "RC", " rc ", "Release Candidate", "release-candidate", "candidata"] {
            assert_eq!(normalizar_canal(t), "rc", "{t:?}");
        }
    }

    #[test]
    fn resolver_recusa_canal_desconhecido() {
        assert_eq!(resolver_canal("rc").as_deref(), Some("rc"));
        assert_eq!(resolver_canal("Estável").as_deref(), Some("release"));
        assert_eq!(resolver_canal(""), Some("release".into()));
        assert_eq!(resolver_canal("canary"), None);
    }

    #[test]
    fn detecta_prerelease() {
        for v in ["0.9.1-rc.1", "v0.9.1-rc.2", "1.0.0-beta.3", "0.9.1-rc.1+build.5", " 0.9.1-rc.1 "] {
            assert!(eh_prerelease(v), "{v}");
        }
        for v in ["0.9.0", "v0.9.1", "1.2.3+build-7", "", "-rc.1", "0.9.1-"] {
            assert!(!eh_prerelease(v), "{v}");
        }
    }
}
