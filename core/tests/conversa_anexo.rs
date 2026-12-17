//! Texto grande colado na conversa: rota `POST /api/conversas/{id}/anexo`, nomeação sequencial,
//! leitura no explorador (.har reconhecido como texto) e preservação de metadados ao enviar.
mod apoio;

use apoio::{pedir, CASA, TELA};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;

fn post_texto(caminho: &str, corpo: &str) -> (u16, Value) {
    let porta = CASA.porta;
    let mut s = TcpStream::connect(("127.0.0.1", porta)).unwrap();
    write!(
        s,
        "POST {caminho} HTTP/1.1\r\nHost: 127.0.0.1:{porta}\r\nOrigin: {TELA}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}",
        corpo.len()
    )
    .unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let (cab, body) = r.split_once("\r\n\r\n").unwrap();
    let status: u16 = cab[9..12].parse().unwrap();
    (status, serde_json::from_str(body).unwrap())
}

#[test]
fn salvar_anexo_texto_grande_e_abrir_como_texto() {
    let _ = &*CASA;
    let conv = pedir("POST", "/api/conversas", json!({ "agente": "claude" }));
    let id = conv["id"].as_i64().unwrap();

    // 1. HAR grande (> 50 KB)
    let entrada = r#"{"startedDateTime":"2026-12-17T10:00:00Z","request":{"method":"GET","url":"https://exemplo.test/api"},"response":{"status":200}}"#;
    let entries: Vec<&str> = (0..450).map(|_| entrada).collect();
    let har = format!("{{\n  \"log\": {{\n    \"version\": \"1.2\",\n    \"entries\": [\n      {}\n    ]\n  }}\n}}\n", entries.join(",\n      "));
    assert!(har.len() > 50_000, "HAR de teste deve ter mais de 50 KB");

    let (st, a1) = post_texto(&format!("/api/conversas/{id}/anexo?ext=har"), &har);
    assert_eq!(st, 200, "resposta: {a1}");
    assert_eq!(a1["nome"], "colado-1.har");
    assert_eq!(a1["tamanho"], har.len() as u64);
    assert_eq!(a1["linhas"], 457);
    let caminho1 = a1["caminho"].as_str().unwrap();
    assert!(caminho1.contains(&format!("conversas/{id}/anexos/colado-1.har")) || caminho1.contains(&format!("conversas\\{id}\\anexos\\colado-1.har")));
    assert_eq!(std::fs::read_to_string(caminho1).unwrap(), har);

    // Explorador reconhece .har como texto (para o VisorDados abrir estruturado)
    let enc = caminho1.replace('/', "%2F").replace(' ', "%20");
    let info = pedir("GET", &format!("/api/arquivo/info?caminho={enc}"), json!({}));
    assert_eq!(info["especie"], "texto");
    assert_eq!(info["tamanho"], har.len() as u64);

    // 2. Segundo colado (500 linhas de texto): numera sequencialmente colado-2.txt sem sobrescrever
    let texto_500: String = (1..=500).map(|i| format!("linha {i}\n")).collect();
    let (st2, a2) = post_texto(&format!("/api/conversas/{id}/anexo?ext=txt"), &texto_500);
    assert_eq!(st2, 200, "resposta: {a2}");
    assert_eq!(a2["nome"], "colado-2.txt");
    assert_eq!(a2["tamanho"], texto_500.len() as u64);
    assert_eq!(a2["linhas"], 500);

    // 3. Extensão inválida cai em .txt
    let (st3, a3) = post_texto(&format!("/api/conversas/{id}/anexo?ext=../../etc"), "abc");
    assert_eq!(st3, 200, "resposta: {a3}");
    assert_eq!(a3["nome"], "colado-3.txt");
    assert_eq!(a3["linhas"], 1);

    // 4. Conversa inexistente devolve 404
    let (st4, _) = post_texto("/api/conversas/999999/anexo?ext=txt", "abc");
    assert_eq!(st4, 404);
}
