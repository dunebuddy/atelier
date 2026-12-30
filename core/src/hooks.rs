//! Hooks dos agentes: avisam o atelier sobre o estado do turno e, no Claude Code e Antigravity, acionam a guarda
//! do orquestrador antes de comandos e subagentes nativos. Cada configuração é atualizada com backup.

use crate::db::{Erro, Res};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::{Array, DocumentMut, Item};

const AGENTES: [(&str, &str, &str); 3] = [
    (
        "claude-code",
        "Claude Code",
        "começou, esperando você, terminou, guarda do orquestrador",
    ),
    (
        "antigravity",
        "Google Antigravity",
        "começou, terminou, guarda do orquestrador",
    ),
    ("codex", "Codex", "terminou"),
];
const EVENTOS_CLAUDE: [(&str, &str); 3] = [
    ("UserPromptSubmit", "trabalhando"),
    ("Notification", "esperando"),
    ("Stop", "terminou"),
];
// as ferramentas de edição entram só para o aviso suave do Orquestrar (`Decisao::Avisar`, nunca bloqueio)
const MATCHER_PRE_TOOL_CLAUDE: &str = "^(Bash|PowerShell|Agent|Task|Edit|Write|MultiEdit|NotebookEdit)$";
const EVENTOS_ANTIGRAVITY: [(&str, &str); 2] = [
    ("PreInvocation", "trabalhando antigravity"),
    ("Stop", "terminou antigravity"),
];
const MATCHER_PRE_TOOL_ANTIGRAVITY: &str = "^(run_command|invoke_subagent|run_workflow|swarm)$";
const PRE_TOOL: &str = "PreToolUse";

static GRAVACAO: Mutex<()> = Mutex::new(());

fn casa() -> PathBuf {
    PathBuf::from(
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .unwrap_or_default(),
    )
}

fn arquivo(id: &str) -> Option<PathBuf> {
    match id {
        "claude-code" => Some(casa().join(".claude").join("settings.json")),
        "codex" => Some(
            std::env::var("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or(casa().join(".codex"))
                .join("config.toml"),
        ),
        "antigravity" => Some(casa().join(".gemini").join("config").join("hooks.json")),
        _ => None,
    }
}

fn comando(evento: &str) -> String {
    format!("\"{}\" hook {evento}", crate::integracoes::caminho_servidor().display())
}

fn eh_executavel_atelier(exe: &str) -> bool {
    let nome = exe.rsplit(['/', '\\']).next().unwrap_or_default();
    nome.eq_ignore_ascii_case("atelier-mcp") || nome.eq_ignore_ascii_case("atelier-mcp.exe")
}

// Reconhece o executável e o primeiro argumento, inclusive em caminhos antigos com espaços.
fn nosso(cmd: &str) -> bool {
    let cmd = cmd.trim_start();
    let partes = match cmd.chars().next() {
        Some(aspa @ ('"' | '\'')) => cmd[1..]
            .split_once(aspa)
            .filter(|(_, args)| args.starts_with(char::is_whitespace)),
        _ => cmd.split_once(char::is_whitespace),
    };
    partes.is_some_and(|(exe, args)| eh_executavel_atelier(exe) && args.split_whitespace().next() == Some("hook"))
}

fn ler_texto(p: &Path) -> Res<Option<String>> {
    match fs::read_to_string(p) {
        Ok(texto) => Ok(Some(texto)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Erro::Invalido(format!("não li {p:?}: {e}"))),
    }
}

fn com_sufixo(p: &Path, sufixo: &str) -> PathBuf {
    let mut nome = p.as_os_str().to_owned();
    nome.push(sufixo);
    nome.into()
}

fn substituir(p: &Path, conteudo: &str, permissoes: Option<fs::Permissions>) -> io::Result<()> {
    let tmp = com_sufixo(p, &format!(".tmp-atelier-{}", uuid::Uuid::new_v4()));
    let mut opcoes = fs::OpenOptions::new();
    opcoes.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opcoes.mode(0o600);
    }
    let mut f = opcoes.open(&tmp)?;
    let preparado = (|| {
        f.write_all(conteudo.as_bytes())?;
        if let Some(permissoes) = permissoes {
            f.set_permissions(permissoes)?;
        }
        f.sync_all()
    })();
    drop(f);
    // rename substitui arquivos no Unix e no Windows. Se o destino estiver bloqueado no Windows,
    // a troca falha e o original continua no lugar.
    let resultado = preparado.and_then(|()| fs::rename(&tmp, p));
    if resultado.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    resultado
}

fn gravar(p: &Path, anterior: Option<&str>, novo: &str) -> Res<()> {
    if ler_texto(p)?.as_deref() != anterior {
        return Err(Erro::Invalido(format!("{p:?} mudou durante a atualização dos hooks")));
    }
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| Erro::Invalido(format!("não criei {d:?}: {e}")))?;
    }
    let (destino, permissoes) = if let Some(anterior) = anterior {
        // Mantém links simbólicos de configurações compartilhadas em uso.
        let destino = p
            .canonicalize()
            .map_err(|e| Erro::Invalido(format!("não localizei {p:?}: {e}")))?;
        let permissoes = fs::metadata(&destino)
            .map_err(|e| Erro::Invalido(format!("não li permissões de {p:?}: {e}")))?
            .permissions();
        substituir(&com_sufixo(p, ".bak-atelier"), anterior, Some(permissoes.clone()))
            .map_err(|e| Erro::Invalido(format!("não fiz backup de {p:?}: {e}")))?;
        (destino, Some(permissoes))
    } else {
        (p.to_path_buf(), None)
    };
    substituir(&destino, novo, permissoes).map_err(|e| Erro::Invalido(format!("não gravei {p:?}: {e}")))
}

fn entradas(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn comando_da_entrada(h: &Value) -> &str {
    h["command"].as_str().unwrap_or_default()
}

fn tem_comando(grupos: &Value, matcher: Option<&str>, cmd: &str) -> bool {
    entradas(grupos).any(|g| {
        matcher.is_none_or(|m| g["matcher"].as_str() == Some(m))
            && entradas(&g["hooks"]).any(|h| comando_da_entrada(h) == cmd)
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Estado {
    instalado: bool,
    atualizado: bool,
}

impl Estado {
    fn desatualizado(&self) -> bool {
        self.instalado && !self.atualizado
    }
}

fn estado_claude(v: &Value) -> Estado {
    let hooks = &v["hooks"];
    let instalado = EVENTOS_CLAUDE.iter().map(|(ev, _)| *ev).chain([PRE_TOOL]).any(|ev| {
        entradas(&hooks[ev])
            .flat_map(|g| entradas(&g["hooks"]))
            .any(|h| nosso(comando_da_entrada(h)))
    });
    let atualizado = EVENTOS_CLAUDE
        .iter()
        .all(|(ev, evento)| tem_comando(&hooks[ev], None, &comando(evento)))
        && tem_comando(
            &hooks[PRE_TOOL],
            Some(MATCHER_PRE_TOOL_CLAUDE),
            &comando("pre-tool claude"),
        );
    Estado { instalado, atualizado }
}

fn estado_antigravity(v: &Value) -> Estado {
    let atelier = &v["atelier"];
    let instalado = v.get("atelier").is_some();
    let atualizado = EVENTOS_ANTIGRAVITY.iter().all(|(ev, evento)| {
        let cmd = comando(evento);
        entradas(&atelier[ev]).any(|h| comando_da_entrada(h) == cmd)
    }) && tem_comando(
        &atelier[PRE_TOOL],
        Some(MATCHER_PRE_TOOL_ANTIGRAVITY),
        &comando("pre-tool antigravity"),
    );
    Estado { instalado, atualizado }
}

fn notify_atelier(doc: &DocumentMut) -> Option<&str> {
    let args = doc.get("notify")?.as_array()?;
    let exe = args.get(0)?.as_str()?;
    (eh_executavel_atelier(exe) && args.get(1)?.as_str()? == "hook").then_some(exe)
}

fn estado_codex(doc: &DocumentMut) -> Estado {
    let exe = notify_atelier(doc);
    let atualizado = exe.is_some_and(|exe| exe == crate::integracoes::caminho_servidor().to_string_lossy());
    Estado {
        instalado: exe.is_some(),
        atualizado,
    }
}

enum Configuracao {
    Claude(Value),
    Antigravity(Value),
    Codex(DocumentMut),
}

impl Configuracao {
    fn ler(id: &str, p: &Path, texto: &str) -> Res<Self> {
        let invalido = |e| Erro::Invalido(format!("{p:?} inválido: {e}"));
        if id == "codex" {
            return texto
                .parse()
                .map(Self::Codex)
                .map_err(|e: toml_edit::TomlError| invalido(e.message().to_string()));
        }
        let v: Value = if texto.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(texto).map_err(|e| invalido(e.to_string()))?
        };
        if !v.is_object() {
            return Err(invalido("esperava um objeto JSON na raiz".into()));
        }
        if id == "claude-code" {
            Ok(Self::Claude(v))
        } else {
            Ok(Self::Antigravity(v))
        }
    }

    fn estado(&self) -> Estado {
        match self {
            Self::Claude(v) => estado_claude(v),
            Self::Antigravity(v) => estado_antigravity(v),
            Self::Codex(doc) => estado_codex(doc),
        }
    }
}

/// Situação dos hooks. Uma instalação antiga continua instalada e pode ser atualizada ou removida.
pub fn listar() -> Value {
    let agentes: Vec<Value> = AGENTES.iter().filter_map(|&(id, nome, eventos)| {
        let p = arquivo(id)?;
        let config = ler_texto(&p).ok().flatten().and_then(|s| Configuracao::ler(id, &p, &s).ok());
        let estado = config.as_ref().map(Configuracao::estado).unwrap_or_default();
        let mut agente = json!({
            "id": id, "nome": nome, "arquivo": p, "eventos": eventos,
            "instalado": estado.instalado, "desatualizado": estado.desatualizado(),
        });
        if let Some(Configuracao::Codex(doc)) = config {
            if doc.contains_key("notify") && !estado.instalado {
                agente["aviso"] = json!("o Codex tem outro `notify`; instalar troca pelo do atelier (o antigo fica comentado no arquivo)");
            }
        }
        Some(agente)
    }).collect();
    json!(agentes)
}

fn entrada(evento: &str) -> Value {
    json!({ "type": "command", "command": comando(evento), "timeout": 5 })
}

fn grupo_pre_tool(matcher: &str, evento: &str) -> Value {
    json!({ "matcher": matcher, "hooks": [entrada(evento)] })
}

/// Tira as nossas entradas e preserva os demais grupos, inclusive os que já estavam vazios.
fn atualizar_evento_claude(hooks: &mut serde_json::Map<String, Value>, ev: &str, novo: Option<Value>) -> Res<()> {
    let grupos = hooks.entry(ev).or_insert_with(|| json!([]));
    let grupos = grupos
        .as_array_mut()
        .ok_or_else(|| Erro::Invalido(format!("esperava uma lista em hooks.{ev}")))?;
    grupos.retain_mut(|grupo| {
        let Some(entradas) = grupo.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let antes = entradas.len();
        entradas.retain(|h| !nosso(comando_da_entrada(h)));
        !entradas.is_empty() || antes == 0
    });
    if let Some(novo) = novo {
        grupos.push(novo);
    }
    if grupos.is_empty() {
        hooks.remove(ev);
    }
    Ok(())
}

fn aplicar_json_claude(v: &mut Value, instalar: bool) -> Res<()> {
    let raiz = v.as_object_mut().expect("configuração lida como objeto");
    let hooks = raiz
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| Erro::Invalido("esperava um objeto em hooks do Claude Code".into()))?;
    for (ev, evento) in EVENTOS_CLAUDE {
        atualizar_evento_claude(hooks, ev, instalar.then(|| json!({ "hooks": [entrada(evento)] })))?;
    }
    atualizar_evento_claude(
        hooks,
        PRE_TOOL,
        instalar.then(|| grupo_pre_tool(MATCHER_PRE_TOOL_CLAUDE, "pre-tool claude")),
    )?;
    if hooks.is_empty() {
        raiz.remove("hooks");
    }
    Ok(())
}

fn aplicar_json_antigravity(v: &mut Value, instalar: bool) {
    // O Antigravity guarda cada integração em sua própria chave. A chave "atelier" é nossa.
    let raiz = v.as_object_mut().expect("configuração lida como objeto");
    if instalar {
        let mut hooks = serde_json::Map::new();
        for (ev, evento) in EVENTOS_ANTIGRAVITY {
            hooks.insert(ev.into(), json!([entrada(evento)]));
        }
        hooks.insert(
            PRE_TOOL.into(),
            json!([grupo_pre_tool(MATCHER_PRE_TOOL_ANTIGRAVITY, "pre-tool antigravity")]),
        );
        raiz.insert("atelier".into(), Value::Object(hooks));
    } else {
        raiz.remove("atelier");
    }
}

fn aplicar_codex(doc: &mut DocumentMut, instalar: bool) {
    if !instalar {
        doc.remove("notify");
        return;
    }
    let outro = doc
        .get("notify")
        .filter(|_| notify_atelier(doc).is_none())
        .map(Item::to_string);
    let mut args = Array::new();
    args.push(crate::integracoes::caminho_servidor().to_string_lossy().as_ref());
    args.push("hook");
    args.push("terminou");
    let mut novo = toml_edit::Value::from(args);
    if let Some(valor) = doc.get("notify").and_then(Item::as_value) {
        *novo.decor_mut() = valor.decor().clone();
    }
    doc["notify"] = Item::Value(novo);
    if let Some(outro) = outro {
        let comentario = outro.trim().replace('\n', "\n# ");
        let fim = doc.trailing().as_str().unwrap_or_default();
        doc.set_trailing(format!(
            "{fim}\n# notify anterior, trocado pelo do atelier: notify = {comentario}\n"
        ));
    }
}

fn aplicar_em(id: &str, p: &Path, instalar: bool, so_desatualizado: bool) -> Res<bool> {
    let _trava = GRAVACAO.lock().unwrap_or_else(|e| e.into_inner());
    let texto = ler_texto(p)?;
    let mut config = Configuracao::ler(id, p, texto.as_deref().unwrap_or_default())?;
    let estado = config.estado();
    if (so_desatualizado && !estado.desatualizado())
        || (instalar && estado.atualizado)
        || (!instalar && !estado.instalado)
    {
        return Ok(false);
    }
    let json = match &mut config {
        Configuracao::Claude(v) => {
            aplicar_json_claude(v, instalar)?;
            v
        }
        Configuracao::Antigravity(v) => {
            aplicar_json_antigravity(v, instalar);
            v
        }
        Configuracao::Codex(doc) => {
            aplicar_codex(doc, instalar);
            gravar(p, texto.as_deref(), &doc.to_string())?;
            return Ok(true);
        }
    };
    let novo =
        serde_json::to_string_pretty(json).map_err(|e| Erro::Invalido(format!("não gerei os hooks de {p:?}: {e}")))?;
    gravar(p, texto.as_deref(), &(novo + "\n"))?;
    Ok(true)
}

/// Instala, atualiza ou tira os hooks de um agente.
pub fn aplicar(id: &str, instalar: bool) -> Res<Value> {
    let p = arquivo(id)
        .ok_or_else(|| Erro::Invalido(format!("o agente \"{id}\" não tem hook que o atelier saiba instalar")))?;
    aplicar_em(id, &p, instalar, false)?;
    Ok(json!({ "ok": true, "arquivo": p }))
}

/// Atualiza instalações antigas. Devolve os IDs migrados com sucesso.
pub fn sincronizar_instalados() -> Vec<String> {
    AGENTES
        .iter()
        .filter_map(|&(id, _, _)| {
            let p = arquivo(id)?;
            match aplicar_em(id, &p, true, true) {
                Ok(true) => Some(id.to_string()),
                Ok(false) => None,
                Err(e) => {
                    eprintln!("atelier: não sincronizei os hooks de {id} em {p:?}: {e}");
                    None
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod testes {
    use super::*;

    struct PastaTeste(PathBuf);

    impl PastaTeste {
        fn nova() -> Self {
            let p = std::env::temp_dir().join(format!("atelier-hooks-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&p).unwrap();
            Self(p)
        }

        fn arquivo(&self, nome: &str, texto: &str) -> PathBuf {
            let p = self.0.join(nome);
            fs::write(&p, texto).unwrap();
            p
        }
    }

    impl Drop for PastaTeste {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn conferir_migracao(id: &str, p: &Path) -> String {
        let anterior = fs::read_to_string(p).unwrap();
        let estado = Configuracao::ler(id, p, &anterior).unwrap().estado();
        assert!(estado.instalado && estado.desatualizado());
        assert!(aplicar_em(id, p, true, true).unwrap());
        let novo = fs::read_to_string(p).unwrap();
        assert_eq!(fs::read_to_string(com_sufixo(p, ".bak-atelier")).unwrap(), anterior);
        let estado = Configuracao::ler(id, p, &novo).unwrap().estado();
        assert!(estado.instalado && estado.atualizado && !estado.desatualizado());
        assert!(!aplicar_em(id, p, true, true).unwrap());
        assert!(!aplicar_em(id, p, true, false).unwrap());
        assert_eq!(fs::read_to_string(p).unwrap(), novo);
        assert_eq!(fs::read_to_string(com_sufixo(p, ".bak-atelier")).unwrap(), anterior);
        novo
    }

    #[test]
    fn claude_migra_hook_parcial_preservando_terceiros_no_mesmo_grupo() {
        let pasta = PastaTeste::nova();
        let terceiro = json!({ "type": "command", "command": "echo atelier-mcp hook terminou" });
        let stop = json!({ "matcher": "", "hooks": [terceiro, { "command": "\"/caminho antigo/atelier-mcp\" hook terminou" }] });
        let pre = json!({ "matcher": "Read", "hooks": [{ "command": "echo terceiro" }] });
        let vazio = json!({ "matcher": "Bash", "hooks": [] });
        let v = json!({ "hooks": { "Stop": [stop], "PreToolUse": [pre, vazio] }, "outra": 1 });
        let p = pasta.arquivo("settings.json", &v.to_string());

        let novo: Value = serde_json::from_str(&conferir_migracao("claude-code", &p)).unwrap();
        assert_eq!(novo["hooks"]["Stop"][0], json!({ "matcher": "", "hooks": [terceiro] }));
        assert_eq!(novo["hooks"][PRE_TOOL][0], pre);
        assert_eq!(novo["hooks"][PRE_TOOL][1], vazio);
        assert_eq!(novo["hooks"][PRE_TOOL][2]["matcher"], "^(Bash|PowerShell|Agent|Task|Edit|Write|MultiEdit|NotebookEdit)$");
        assert_eq!(novo["outra"], 1);

        assert!(aplicar_em("claude-code", &p, false, false).unwrap());
        let removido: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(removido["hooks"]["Stop"][0], novo["hooks"]["Stop"][0]);
        assert_eq!(removido["hooks"][PRE_TOOL], json!([pre, vazio]));
        assert!(!estado_claude(&removido).instalado);
    }

    #[test]
    fn claude_exige_matcher_e_comandos_atuais() {
        let mut v = json!({});
        aplicar_json_claude(&mut v, true).unwrap();
        assert!(estado_claude(&v).atualizado);

        assert_eq!(v["hooks"][PRE_TOOL][0]["matcher"], "^(Bash|PowerShell|Agent|Task|Edit|Write|MultiEdit|NotebookEdit)$");
        let mut matcher_antigo = v.clone();
        matcher_antigo["hooks"][PRE_TOOL][0]["matcher"] = json!("Bash|PowerShell");
        assert!(estado_claude(&matcher_antigo).desatualizado());
        // o matcher da versão anterior (sem as ferramentas de edição) também pede reinstalação
        let mut sem_edicao = v.clone();
        sem_edicao["hooks"][PRE_TOOL][0]["matcher"] = json!("^(Bash|PowerShell|Agent|Task)$");
        assert!(estado_claude(&sem_edicao).desatualizado());

        v["hooks"]["Notification"][0]["hooks"][0]["command"] = json!("\"/antigo/atelier-mcp\" hook esperando");
        assert!(estado_claude(&v).desatualizado());

        let apenas_pre = json!({ "hooks": { (PRE_TOOL): v["hooks"][PRE_TOOL] } });
        assert!(estado_claude(&apenas_pre).desatualizado());
    }

    #[test]
    fn antigravity_migra_matcher_antigo_preservando_outros_grupos() {
        let pasta = PastaTeste::nova();
        let terceiro = json!({ "Stop": [{ "command": "echo oi" }] });
        let mut v = json!({ "meu": terceiro });
        aplicar_json_antigravity(&mut v, true);
        v["atelier"][PRE_TOOL][0]["matcher"] = json!("run_command");
        let p = pasta.arquivo("hooks.json", &v.to_string());

        let novo: Value = serde_json::from_str(&conferir_migracao("antigravity", &p)).unwrap();
        assert_eq!(
            novo["atelier"][PRE_TOOL][0]["matcher"],
            "^(run_command|invoke_subagent|run_workflow|swarm)$"
        );
        assert_eq!(novo["meu"], terceiro);
        let mut caminho_antigo = novo.clone();
        caminho_antigo["atelier"]["Stop"][0]["command"] = json!("\"/antigo/atelier-mcp\" hook terminou antigravity");
        assert!(estado_antigravity(&caminho_antigo).desatualizado());

        assert!(aplicar_em("antigravity", &p, false, false).unwrap());
        let removido: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(removido, json!({ "meu": terceiro }));
    }

    #[test]
    fn codex_migra_notify_multilinha_e_preserva_toml_vizinho() {
        let pasta = PastaTeste::nova();
        let p = pasta.arquivo(
            "config.toml",
            r#"# meu comentário
"notify" = [
    'C:\caminho antigo\atelier-mcp.exe',
    'hook', 'terminou',
]
notify_extra = "preservar"
[tui]
notify = true
"#,
        );
        let novo = conferir_migracao("codex", &p);
        assert!(novo.contains("# meu comentário"), "{novo}");
        assert!(
            novo.contains("notify_extra = \"preservar\"\n[tui]\nnotify = true"),
            "{novo}"
        );

        assert!(aplicar_em("codex", &p, false, false).unwrap());
        let removido: DocumentMut = fs::read_to_string(&p).unwrap().parse().unwrap();
        assert!(removido.get("notify").is_none());
        assert_eq!(removido["notify_extra"].as_str(), Some("preservar"));
        assert_eq!(removido["tui"]["notify"].as_bool(), Some(true));
    }

    #[test]
    fn codex_preserva_notify_de_terceiro_ate_instalacao_explicita() {
        let pasta = PastaTeste::nova();
        let terceiro = "notify = [\"notify-send\", \"atelier-mcp\", \"hook\"]\nmodel = \"x\"\n[tui]\nnotify = true\n";
        let p = pasta.arquivo("config.toml", terceiro);
        assert!(!aplicar_em("codex", &p, true, true).unwrap());
        assert_eq!(fs::read_to_string(&p).unwrap(), terceiro);
        assert!(!com_sufixo(&p, ".bak-atelier").exists());

        assert!(aplicar_em("codex", &p, true, false).unwrap());
        let novo = fs::read_to_string(&p).unwrap();
        assert!(
            novo.contains(
                "# notify anterior, trocado pelo do atelier: notify = [\"notify-send\", \"atelier-mcp\", \"hook\"]"
            ),
            "{novo}"
        );
        assert!(novo.contains("[tui]\nnotify = true"), "{novo}");
        assert!(estado_codex(&novo.parse().unwrap()).atualizado);
        assert!(aplicar_em("codex", &p, false, false).unwrap());
        assert!(fs::read_to_string(&p).unwrap().contains("# notify anterior"));
    }

    #[test]
    fn sincronizacao_pula_arquivos_ausentes_invalidos_e_sem_hooks_nossos() {
        let pasta = PastaTeste::nova();
        for (id, valido, invalido) in [
            (
                "claude-code",
                r#"{"hooks":{"Stop":[{"hooks":[{"command":"echo atelier-mcp hook terminou"}]}]}}"#,
                "{",
            ),
            ("antigravity", r#"{"terceiro":{"Stop":[{"command":"echo oi"}]}}"#, "["),
            (
                "codex",
                "notify_extra = [\"atelier-mcp\", \"hook\"]\n[tui]\nnotify = true\n",
                "notify = [",
            ),
        ] {
            let ausente = pasta.0.join(id);
            assert!(!aplicar_em(id, &ausente, true, true).unwrap());
            assert!(!ausente.exists());

            let p = pasta.arquivo(id, valido);
            assert!(!aplicar_em(id, &p, true, true).unwrap());
            assert_eq!(fs::read_to_string(&p).unwrap(), valido);
            assert!(!com_sufixo(&p, ".bak-atelier").exists());

            let p = pasta.arquivo(id, invalido);
            assert!(aplicar_em(id, &p, true, true).is_err());
            assert_eq!(fs::read_to_string(&p).unwrap(), invalido);
            assert!(!com_sufixo(&p, ".bak-atelier").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn migracao_preserva_permissoes_e_link_simbolico() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let pasta = PastaTeste::nova();
        let destino = pasta.arquivo(
            "real.toml",
            "notify = [\"/antigo/atelier-mcp\", \"hook\", \"terminou\"]\n",
        );
        fs::set_permissions(&destino, fs::Permissions::from_mode(0o640)).unwrap();
        let p = pasta.0.join("config.toml");
        symlink(&destino, &p).unwrap();

        conferir_migracao("codex", &p);
        assert!(p.is_symlink());
        assert_eq!(fs::metadata(&destino).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(
            fs::metadata(com_sufixo(&p, ".bak-atelier"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }
}
