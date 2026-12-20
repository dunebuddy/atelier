//! Hooks dos agentes: o próprio agente avisa o atelier quando começa a trabalhar, quando espera o usuário e quando
//! termina, para a tela acender o status de cada workspace. O hook é o `atelier-mcp hook <evento>` (o binário que já
//! está instalado): ele lê `ATELIER_SESSAO` (posto pelo terminal do atelier) e avisa a API; fora do atelier, não faz
//! nada. Instalar mexe na configuração do agente do usuário: junta com o que já existe, com backup, e sabe tirar.
//!
//! - Claude Code: `~/.claude/settings.json`, eventos UserPromptSubmit (trabalhando), Notification (esperando) e
//!   Stop (terminou);
//! - Codex: `~/.codex/config.toml`, `notify` (fim de turno = terminou). Se já houver outro `notify`, não troca.

use crate::db::{Erro, Res};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const EVENTOS_CLAUDE: [(&str, &str); 3] = [("UserPromptSubmit", "trabalhando"), ("Notification", "esperando"), ("Stop", "terminou")];
const MATCHER_PRE_TOOL_CLAUDE: &str = "Bash|PowerShell";
/// Antigravity: não há evento de "esperando você"; PreInvocation (antes de cada chamada ao modelo) = trabalhando.
/// O hook do Antigravity tem de responder JSON (o Stop exige `decision`): o `antigravity` no fim do comando faz o
/// atelier-mcp responder. Os nossos ficam num hook com nome próprio, "atelier", no topo do hooks.json.
/// PreToolUse no Antigravity usa estrutura agrupada (`matcher` + `hooks`) sobre `run_command`.
const EVENTOS_ANTIGRAVITY: [(&str, &str); 2] = [("PreInvocation", "trabalhando"), ("Stop", "terminou")];
const MATCHER_PRE_TOOL_ANTIGRAVITY: &str = "run_command";

fn casa() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).unwrap_or_default())
}

fn arquivo(id: &str) -> Option<PathBuf> {
    match id {
        "claude-code" => Some(casa().join(".claude").join("settings.json")),
        "codex" => Some(std::env::var("CODEX_HOME").map(PathBuf::from).unwrap_or(casa().join(".codex")).join("config.toml")),
        // hooks globais do Antigravity (app, CLI `agy` e IDE): https://antigravity.google/docs/hooks
        "antigravity" => Some(casa().join(".gemini").join("config").join("hooks.json")),
        _ => None,
    }
}

/// O comando do hook, com o caminho do `atelier-mcp` ao lado do app.
fn comando(evento: &str) -> String {
    format!("\"{}\" hook {evento}", crate::integracoes::caminho_servidor().display())
}

/// É um hook nosso? (o comando chama o atelier-mcp com "hook": `"…/atelier-mcp" hook terminou` no Claude Code, ou a
/// lista `["…/atelier-mcp", "hook", "terminou"]` no `notify` do Codex; até a 0.2.36 a lista não era reconhecida e o
/// atelier dizia que o Codex tinha "outro notify")
fn nosso(cmd: &str) -> bool {
    cmd.contains("atelier-mcp") && (cmd.contains(" hook ") || cmd.contains("\"hook\""))
}

fn ler_json(p: &Path) -> Res<Value> {
    match std::fs::read_to_string(p) {
        Err(_) => Ok(json!({})),
        Ok(s) if s.trim().is_empty() => Ok(json!({})),
        Ok(s) => serde_json::from_str(&s).map_err(|e| Erro::Invalido(format!("{} não é JSON válido ({e}): arrume ou mexa à mão", p.display()))),
    }
}

fn gravar(p: &Path, conteudo: &str) -> Res<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| Erro::Invalido(format!("não criei {d:?}: {e}")))?;
    }
    if p.exists() {
        let mut b = p.as_os_str().to_owned();
        b.push(".bak-atelier");
        std::fs::copy(p, PathBuf::from(b)).map_err(|e| Erro::Invalido(format!("não fiz backup de {p:?}: {e}")))?;
    }
    std::fs::write(p, conteudo).map_err(|e| Erro::Invalido(format!("não gravei {p:?}: {e}")))
}

/// Tira os hooks nossos de um evento do Claude Code (e os grupos que ficarem vazios).
fn sem_os_nossos(grupos: &Value) -> Vec<Value> {
    grupos
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let hooks: Vec<Value> = g["hooks"].as_array().into_iter().flatten().filter(|h| !nosso(h["command"].as_str().unwrap_or(""))).cloned().collect();
            if hooks.is_empty() {
                None
            } else {
                let mut g = g.clone();
                g["hooks"] = json!(hooks);
                Some(g)
            }
        })
        .collect()
}

fn tem_nosso_agrupado(grupos: &Value, contem: Option<&str>) -> bool {
    grupos.as_array().into_iter().flatten().any(|g| {
        g["hooks"].as_array().into_iter().flatten().any(|h| {
            let cmd = h["command"].as_str().unwrap_or("");
            nosso(cmd) && contem.is_none_or(|c| cmd.contains(c))
        })
    })
}

fn instalado_claude(v: &Value) -> bool {
    EVENTOS_CLAUDE.iter().all(|(ev, _)| tem_nosso_agrupado(&v["hooks"][ev], None))
        && tem_nosso_agrupado(&v["hooks"]["PreToolUse"], Some("pre-tool"))
}

fn notify_codex(s: &str) -> Option<&str> {
    // só o `notify` do topo (antes da primeira [tabela])
    s.lines().take_while(|l| !l.trim_start().starts_with('[')).find(|l| l.trim_start().starts_with("notify") && l.contains('='))
}

/// Situação dos hooks em cada agente que tem hook: `{ id, nome, instalado, arquivo, eventos, aviso? }`.
pub fn listar() -> Value {
    let mut v = vec![];
    if let Some(p) = arquivo("claude-code") {
        let inst = ler_json(&p).map(|j| instalado_claude(&j)).unwrap_or(false);
        v.push(json!({ "id": "claude-code", "nome": "Claude Code", "instalado": inst, "arquivo": p, "eventos": "começou, esperando você, terminou, guarda do orquestrador" }));
    }
    if let Some(p) = arquivo("codex") {
        let s = std::fs::read_to_string(&p).unwrap_or_default();
        let linha = notify_codex(&s);
        let inst = linha.is_some_and(nosso);
        let mut x = json!({ "id": "codex", "nome": "Codex", "instalado": inst, "arquivo": p, "eventos": "terminou" });
        if let Some(l) = linha.filter(|_| !inst) {
            x["aviso"] = json!(format!("o Codex tem outro `notify` ({}); instalar troca pelo do atelier (o antigo fica comentado no arquivo)", l.trim()));
        }
        v.push(x);
    }
    if let Some(p) = arquivo("antigravity") {
        let inst = ler_json(&p).map(|j| instalado_antigravity(&j)).unwrap_or(false);
        v.push(json!({ "id": "antigravity", "nome": "Google Antigravity", "instalado": inst, "arquivo": p, "eventos": "começou, terminou, guarda do orquestrador" }));
    }
    json!(v)
}

fn instalado_antigravity(v: &Value) -> bool {
    EVENTOS_ANTIGRAVITY.iter().all(|(ev, _)| {
        v["atelier"][ev].as_array().into_iter().flatten().any(|h| nosso(h["command"].as_str().unwrap_or("")))
    }) && tem_nosso_agrupado(&v["atelier"]["PreToolUse"], Some("pre-tool"))
}

fn aplicar_json_claude(v: &mut Value, instalar: bool) -> Res<()> {
    if !v.is_object() {
        return Err(Erro::Invalido("o arquivo de configuração do Claude Code não é um objeto JSON".into()));
    }
    if !v["hooks"].is_object() {
        v["hooks"] = json!({});
    }
    for (ev, estado) in EVENTOS_CLAUDE {
        let mut grupos = sem_os_nossos(&v["hooks"][ev]);
        if instalar {
            grupos.push(json!({ "hooks": [{ "type": "command", "command": comando(estado), "timeout": 5 }] }));
        }
        if grupos.is_empty() {
            v["hooks"].as_object_mut().map(|h| h.remove(ev));
        } else {
            v["hooks"][ev] = json!(grupos);
        }
    }
    // PreToolUse: guarda leve do orquestrador sobre Bash/PowerShell
    let mut pre = sem_os_nossos(&v["hooks"]["PreToolUse"]);
    if instalar {
        pre.push(json!({
            "matcher": MATCHER_PRE_TOOL_CLAUDE,
            "hooks": [{ "type": "command", "command": comando("pre-tool claude"), "timeout": 5 }]
        }));
    }
    if pre.is_empty() {
        v["hooks"].as_object_mut().map(|h| h.remove("PreToolUse"));
    } else {
        v["hooks"]["PreToolUse"] = json!(pre);
    }
    if v["hooks"].as_object().is_some_and(|h| h.is_empty()) {
        v.as_object_mut().map(|o| o.remove("hooks"));
    }
    Ok(())
}

fn aplicar_json_antigravity(v: &mut Value, instalar: bool) -> Res<bool> {
    if !v.is_object() {
        return Err(Erro::Invalido("o arquivo hooks.json do Antigravity não é um objeto JSON".into()));
    }
    let o = v.as_object_mut().expect("é objeto");
    if instalar {
        let mut h = serde_json::Map::new();
        for (ev, estado) in EVENTOS_ANTIGRAVITY {
            h.insert(ev.into(), json!([{ "type": "command", "command": format!("{} antigravity", comando(estado)), "timeout": 5 }]));
        }
        h.insert(
            "PreToolUse".into(),
            json!([{
                "matcher": MATCHER_PRE_TOOL_ANTIGRAVITY,
                "hooks": [{ "type": "command", "command": comando("pre-tool antigravity"), "timeout": 5 }]
            }]),
        );
        o.insert("atelier".into(), Value::Object(h));
        Ok(true)
    } else {
        Ok(o.remove("atelier").is_some())
    }
}

/// Instala ou tira os hooks de um agente.
pub fn aplicar(id: &str, instalar: bool) -> Res<Value> {
    let p = arquivo(id).ok_or_else(|| Erro::Invalido(format!("o agente \"{id}\" não tem hook que o atelier saiba instalar")))?;
    match id {
        "claude-code" => {
            let mut v = ler_json(&p)?;
            aplicar_json_claude(&mut v, instalar)?;
            gravar(&p, &(serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"))?;
        }
        "codex" => {
            let s = std::fs::read_to_string(&p).unwrap_or_default();
            // outro `notify` no topo: o Codex aceita um só; instalar troca pelo nosso e deixa o antigo comentado
            let outro = notify_codex(&s).filter(|l| !nosso(l)).map(String::from);
            let mut topo = true;
            let mut linhas: Vec<String> = vec![];
            for l in s.lines() {
                if l.trim_start().starts_with('[') {
                    topo = false;
                }
                let eh_notify = topo && l.trim_start().starts_with("notify") && l.contains('=');
                if eh_notify && nosso(l) {
                    continue;
                }
                if eh_notify && instalar && outro.as_deref() == Some(l) {
                    linhas.push(format!("# notify anterior, trocado pelo do atelier: {}", l.trim()));
                    continue;
                }
                linhas.push(l.to_string());
            }
            if instalar {
                let exe = crate::integracoes::caminho_servidor().display().to_string().replace('\\', "\\\\");
                linhas.insert(0, format!("notify = [\"{exe}\", \"hook\", \"terminou\"]"));
            }
            gravar(&p, &(linhas.join("\n") + "\n"))?;
        }
        "antigravity" => {
            let mut v = ler_json(&p)?;
            if !aplicar_json_antigravity(&mut v, instalar)? {
                return Ok(json!({ "ok": true, "arquivo": p }));
            }
            gravar(&p, &(serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"))?;
        }
        _ => unreachable!(),
    }
    Ok(json!({ "ok": true, "arquivo": p }))
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn junta_com_os_hooks_do_usuario_e_tira_so_os_nossos() {
        let mut v = json!({
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo meu" }] }],
                "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "echo meu-pre" }] }]
            },
            "outra": 1
        });
        assert!(!instalado_claude(&v));
        aplicar_json_claude(&mut v, true).unwrap();
        assert!(instalado_claude(&v));
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        let nosso_pre = &v["hooks"]["PreToolUse"][1];
        assert_eq!(nosso_pre["matcher"], "Bash|PowerShell");
        assert!(nosso_pre["hooks"][0]["command"].as_str().unwrap().ends_with("hook pre-tool claude"));

        // idempotente: instalar de novo não duplica
        aplicar_json_claude(&mut v, true).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);

        // remover tira só os nossos e preserva os do usuário
        aplicar_json_claude(&mut v, false).unwrap();
        assert!(!instalado_claude(&v));
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], "echo meu");
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "echo meu-pre");
        assert_eq!(v["outra"], 1);
    }

    #[test]
    fn codex_reconhece_o_nosso_e_troca_o_de_outro() {
        assert!(nosso(r#"notify = ["/home/p/.local/share/atelier/atelier-mcp", "hook", "terminou"]"#));
        assert!(nosso(r#""/x/atelier-mcp" hook terminou"#));
        assert!(!nosso(r#"notify = ["notify-send", "Codex"]"#));
        let casa = std::env::temp_dir().join(format!("atelier-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&casa);
        std::fs::create_dir_all(&casa).unwrap();
        let p = casa.join("config.toml");
        std::fs::write(&p, "notify = [\"notify-send\", \"Codex\"]\nmodel = \"x\"\n[tui]\nnotify = true\n").unwrap();
        // SAFETY: teste isolado; o CODEX_HOME aponta para a pasta temporária
        unsafe { std::env::set_var("CODEX_HOME", &casa) };
        aplicar("codex", true).unwrap();
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(notify_codex(&s).is_some_and(nosso), "{s}");
        assert!(s.contains("# notify anterior, trocado pelo do atelier: notify = [\"notify-send\", \"Codex\"]"), "{s}");
        assert!(s.contains("[tui]\nnotify = true"), "o notify de dentro de uma tabela fica: {s}");
        assert_eq!(listar().as_array().unwrap().iter().find(|x| x["id"] == "codex").unwrap()["instalado"], true);
        aplicar("codex", true).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap().matches("atelier-mcp").count(), 1, "instalar de novo não duplica");
        aplicar("codex", false).unwrap();
        assert!(notify_codex(&std::fs::read_to_string(&p).unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&casa);
    }

    #[test]
    fn antigravity_ganha_um_hook_com_nome_proprio() {
        let mut v = json!({ "meu": { "Stop": [{ "command": "echo oi" }] } });
        assert!(!instalado_antigravity(&v));

        // instalar cria "atelier" com PreInvocation, PreToolUse (agrupado) e Stop
        assert!(aplicar_json_antigravity(&mut v, true).unwrap());
        assert!(instalado_antigravity(&v));
        assert!(v["atelier"]["Stop"][0]["command"].as_str().unwrap().ends_with("hook terminou antigravity"));
        assert_eq!(v["atelier"]["PreToolUse"][0]["matcher"], "run_command");
        assert!(
            v["atelier"]["PreToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with("hook pre-tool antigravity")
        );
        assert!(v["meu"]["Stop"].is_array(), "preserva hooks de terceiros");

        // instalar de novo é idempotente
        assert!(aplicar_json_antigravity(&mut v, true).unwrap());
        assert_eq!(v["atelier"]["PreToolUse"].as_array().unwrap().len(), 1);

        // remover apaga apenas "atelier"
        assert!(aplicar_json_antigravity(&mut v, false).unwrap());
        assert!(!instalado_antigravity(&v));
        assert!(v.get("atelier").is_none());
        assert!(v["meu"]["Stop"].is_array());
        // remover novamente é idempotente (retorna false)
        assert!(!aplicar_json_antigravity(&mut v, false).unwrap());
    }
}
