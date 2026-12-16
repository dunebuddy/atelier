//! O app morre no meio de uma troca e abre de novo: o servidor é outro processo, derrubado sem aviso.

mod apoio;

use apoio::*;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Child, Command};

struct Servidor {
    processo: Child,
    porta: u16,
}

impl Servidor {
    fn abrir(casa: &Path, porta: u16) -> Servidor {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("examples").join(if cfg!(windows) { "servidor.exe" } else { "servidor" });
        let processo = Command::new(exe).envs(ambiente(casa, porta)).env("ATELIER_ORIGEM", TELA).spawn().unwrap();
        esperar("o servidor subir", || std::net::TcpStream::connect(("127.0.0.1", porta)).ok());
        Servidor { processo, porta }
    }

    #[track_caller]
    fn pedir(&self, metodo: &str, caminho: &str, corpo: Value) -> Value {
        let (s, r) = http_na(self.porta, "", metodo, caminho, Some(TELA), &corpo);
        assert_eq!(s, 200, "{metodo} {caminho}: {r}");
        serde_json::from_str(&r).unwrap()
    }

    fn canal(&self, id: &Value) -> Value {
        self.pedir("GET", "/api/chat", Value::Null)["canais"].as_array().unwrap().iter().find(|k| k["id"] == *id).unwrap().clone()
    }

    fn mensagem(&self, canal: &Value, trecho: &str) -> Option<Value> {
        self.pedir("GET", &format!("/api/chat/canais/{canal}/mensagens"), Value::Null).as_array().unwrap().iter().find(|m| m["texto"].as_str().unwrap().contains(trecho)).cloned()
    }

    /// Morre na hora, sem gravar nada nem avisar ninguém.
    fn matar(mut self) {
        self.processo.kill().unwrap();
        self.processo.wait().unwrap();
    }
}

impl Drop for Servidor {
    fn drop(&mut self) {
        let _ = self.processo.kill();
        let _ = self.processo.wait();
    }
}

#[test]
fn o_app_fecha_no_meio_e_ninguem_acorda_sozinho() {
    // a casa de teste monta os agentes falsos; este servidor tem os dados dele
    let casa = CASA.pasta.join("queda");
    for p in ["acp/claude", "bin"] {
        std::fs::create_dir_all(casa.join(p)).unwrap();
        for f in std::fs::read_dir(CASA.pasta.join(p)).unwrap().flatten() {
            std::fs::copy(f.path(), casa.join(p).join(f.file_name())).unwrap();
        }
    }
    let s = Servidor::abrir(&casa, porta_livre());
    let novo = |s: &Servidor| {
        let id = s.pedir("POST", "/api/conversas", json!({ "agente": "claude" }))["id"].as_i64().unwrap();
        let chat = s.pedir("GET", "/api/chat", Value::Null);
        (id, chat["agentes"].as_array().unwrap().iter().find(|a| a["conversa"] == id).unwrap()["id"].as_str().unwrap().to_string())
    };
    let [a, b, c] = [novo(&s), novo(&s), novo(&s)];
    let recebeu = |id: i64| {
        let mut l = vec![];
        for d in std::fs::read_dir(casa.join("log")).into_iter().flatten().flatten() {
            let t = std::fs::read_to_string(d.path().join(format!("{id}.jsonl"))).unwrap_or_default();
            l.extend(t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["oque"] == "prompt").map(|v| v["texto"].as_str().unwrap().to_string()));
        }
        l
    };
    let canal = |nome: &str| s.pedir("POST", "/api/chat/canais", json!({ "nome": nome, "membros": [a.1, b.1, c.1] }))["id"].clone();
    let (troca, travado) = (canal("troca"), canal("travado"));
    let fala = |s: &Servidor, k: &Value, texto: &str, para: &[&str]| s.pedir("POST", &format!("/api/chat/canais/{k}/mensagens"), json!({ "texto": texto, "para": para }));

    // c espera o Paulo num canal; no outro, b chamou a, que está no meio do trabalho
    fala(&s, &travado, "resolva {{pergunta Qual caminho? | Um | Outro}}", &[&c.1]);
    esperar("o pedido de ajuda", || s.mensagem(&travado, "Qual caminho?"));
    fala(&s, &troca, "{{lento 60}}", &[&a.1]);
    esperar("a pronto", || s.mensagem(&troca, "entendido"));
    let r = s.pedir("POST", &format!("/api/conversas/{}/ferramenta", b.0), json!({ "nome": "falar", "args": { "onde": troca, "texto": format!("@{} pode ver?", a.1) } }));
    assert_eq!(r["ok"], true, "{r}");
    esperar("a trabalhando", || recebeu(a.0).iter().any(|p| p.contains("pode ver?")).then_some(()));
    let porta = s.porta;
    s.matar();

    let s = Servidor::abrir(&casa, porta);
    let antes = [recebeu(a.0).len(), recebeu(b.0).len(), recebeu(c.0).len()];
    let aviso = s.mensagem(&troca, &format!("O app fechou antes da resposta de @{}", a.1)).expect("o canal conta");
    assert_eq!((&aviso["de_novo"], &aviso["tipo"]), (&json!(true), &json!("aviso")));
    assert_eq!((&s.canal(&troca)["trabalhando"], &s.canal(&troca)["na_fila"]), (&json!([]), &json!([])));
    assert_eq!(s.canal(&travado)["ajudas"].as_array().unwrap().len(), 1, "o pedido de ajuda continua esperando");
    folga();
    assert_eq!([recebeu(a.0).len(), recebeu(b.0).len(), recebeu(c.0).len()], antes, "ninguém acorda sozinho");

    // o Paulo chama de novo: a resposta vem, e quem tinha chamado acorda com ela
    let rota = format!("/api/chat/canais/{troca}");
    s.pedir("POST", &rota, json!({ "acao": "de_novo", "mensagem": aviso["id"] }));
    esperar("a de novo", || (recebeu(a.0).iter().filter(|p| p.contains("pode ver?")).count() == 2).then_some(()));
    esperar("b acordar com a resposta", || recebeu(b.0).iter().any(|p| p.contains("> entendido")).then_some(()));
    assert_eq!(s.mensagem(&troca, "O app fechou").unwrap()["de_novo"], Value::Null, "o botão some");
    assert_eq!(http_na(porta, "", "POST", &rota, Some(TELA), &json!({ "acao": "de_novo", "mensagem": aviso["id"] })).0, 400);

    // e responder ao pedido de ajuda acorda quem pediu
    fala(&s, &travado, "Um", &[]);
    esperar("c acordar", || recebeu(c.0).iter().any(|p| p.contains("O PAULO respondeu ao seu pedido de ajuda")).then_some(()));
}
