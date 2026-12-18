//! Verifica se um site proíbe ser aberto dentro de um `<iframe>` (aba de site, `Site.tsx`): `X-Frame-Options` e
//! `Content-Security-Policy: frame-ancestors`. Sem cliente HTTP novo: usa o `curl` (como o ditado e os adaptadores),
//! que já fala TLS em qualquer sistema. Regra de ouro: na dúvida (rede, timeout, TLS, sem cabeçalho) NÃO bloqueia,
//! para o `<iframe>` tentar normalmente.

use serde_json::{json, Value};

const MAX_TEMPO: &str = "4";
const MAX_REDIRECIONAMENTOS: &str = "5";
const MARCA_URL: &str = "\n@@URL-FINAL@@";

/// Só `http://` e `https://`, sem caractere de controle nem espaço (nada de `file://`, `javascript:`, `-opção`...).
pub fn url_valida(url: &str) -> bool {
    let m = url.trim().to_ascii_lowercase();
    (m.starts_with("http://") || m.starts_with("https://")) && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Resposta já lida: status e cabeçalhos (nomes em minúsculas).
#[derive(Debug, Default, PartialEq)]
pub struct Resposta {
    pub status: u16,
    pub cabecalhos: Vec<(String, String)>,
}

/// Separa a saída do curl (`-I`/`-D -`, com `-L` vêm vários blocos) e fica com o último bloco HTTP: a resposta final.
/// Devolve também o endereço final, se o curl o informou (`@@URL-FINAL@@`).
pub fn ler_saida(saida: &str) -> (Resposta, Option<String>) {
    let (cab, url_final) = match saida.split_once(MARCA_URL) {
        Some((c, u)) => (c, Some(u.trim().to_string()).filter(|u| !u.is_empty())),
        None => (saida, None),
    };
    let bloco = cab.replace("\r\n", "\n").split("\n\n").map(str::trim).filter(|b| b.starts_with("HTTP/")).last().map(str::to_string);
    let Some(bloco) = bloco else { return (Resposta::default(), url_final) };
    let mut linhas = bloco.lines();
    let status = linhas.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let cabecalhos = linhas
        .filter_map(|l| l.split_once(':').map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string())))
        .collect();
    (Resposta { status, cabecalhos }, url_final)
}

/// O `frame-ancestors` deixa o atelier (Tauri: `tauri://localhost`, `http(s)://tauri.localhost`; no navegador de teste,
/// `localhost`/`127.0.0.1`) embutir o site?
fn fonte_libera_atelier(fonte: &str) -> bool {
    let f = fonte.trim().to_ascii_lowercase();
    if f == "*" || ["http:", "https:", "tauri:"].contains(&f.as_str()) {
        return true;
    }
    let host = f.split_once("://").map(|(_, r)| r).unwrap_or(&f);
    let host = host.split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit() || c == '*')).map(|(h, _)| h).unwrap_or(host);
    ["tauri.localhost", "localhost", "127.0.0.1", "*.localhost"].contains(&host)
}

/// Motivo do bloqueio, ou `None` se o site pode ser embutido (ou se não dá para saber).
/// Como os navegadores: havendo `frame-ancestors` em algum CSP, ele manda e o `X-Frame-Options` é ignorado; várias
/// políticas valem todas ao mesmo tempo (basta uma proibir).
pub fn motivo_do_bloqueio(cabecalhos: &[(String, String)]) -> Option<String> {
    let mut viu_frame_ancestors = false;
    let mut motivo_csp: Option<String> = None;
    for (nome, valor) in cabecalhos {
        if nome.eq_ignore_ascii_case("content-security-policy") {
            for diretiva in valor.split(';') {
                let mut partes = diretiva.split_whitespace();
                if !partes.next().is_some_and(|d| d.eq_ignore_ascii_case("frame-ancestors")) {
                    continue;
                }
                viu_frame_ancestors = true;
                let fontes: Vec<&str> = partes.collect();
                if !fontes.iter().any(|f| fonte_libera_atelier(f)) && motivo_csp.is_none() {
                    motivo_csp = Some(if fontes.is_empty() || fontes.iter().any(|f| f.eq_ignore_ascii_case("'none'")) {
                        "o site proíbe ser aberto dentro de outro (Content-Security-Policy: frame-ancestors 'none')".to_string()
                    } else {
                        format!("o site só deixa certos endereços o incorporarem (Content-Security-Policy: frame-ancestors {})", fontes.join(" "))
                    });
                }
            }
        }
    }
    if viu_frame_ancestors {
        return motivo_csp;
    }
    for (nome, valor) in cabecalhos {
        if nome.eq_ignore_ascii_case("x-frame-options") {
            for v in valor.split(',').map(|v| v.trim().to_ascii_uppercase()) {
                match v.as_str() {
                    "DENY" => return Some("o site proíbe ser aberto dentro de outro (X-Frame-Options: DENY)".into()),
                    "SAMEORIGIN" => return Some("o site só deixa ser aberto dentro dele mesmo (X-Frame-Options: SAMEORIGIN)".into()),
                    _ => {}
                }
            }
        }
    }
    None
}

fn curl() -> std::process::Command {
    let mut c = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    crate::sistema::ambiente_limpo(&mut c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// Uma chamada ao curl: `HEAD`, ou `GET` de 1 byte só para ler os cabeçalhos (o corpo vai para o lixo e o tempo é curto).
fn buscar(url: &str, head: bool) -> Option<(Resposta, Option<String>)> {
    let mut c = curl();
    c.args(["-sS", "-L", "--max-redirs", MAX_REDIRECIONAMENTOS, "--max-time", MAX_TEMPO, "--connect-timeout", MAX_TEMPO])
        .args(["--proto", "=http,https", "--proto-redir", "=http,https", "--max-filesize", "1048576"])
        .args(["-A", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124 Safari/537.36"]);
    if head {
        c.arg("-I");
    } else {
        c.args(["-r", "0-0", "-D", "-", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }]);
    }
    c.args(["-w", &format!("{MARCA_URL}%{{url_effective}}")]).arg("--").arg(url);
    // mesmo que o curl termine com erro (timeout no meio do corpo, arquivo grande), o que ele já imprimiu serve
    let saida = c.output().ok()?;
    let r = ler_saida(&String::from_utf8_lossy(&saida.stdout));
    (r.0.status != 0).then_some(r)
}

/// Verifica o endereço. Nunca falha: erro de rede, timeout ou TLS viram `bloqueado: false`.
pub fn verificar(url: &str) -> Value {
    let url = url.trim();
    let mut achado = buscar(url, true);
    if achado.as_ref().is_some_and(|(r, _)| [400, 403, 405, 501].contains(&r.status)) {
        achado = buscar(url, false).or(achado);
    }
    let Some((resposta, url_final)) = achado else {
        return json!({ "bloqueado": false, "motivo": null, "url_final": null });
    };
    let motivo = motivo_do_bloqueio(&resposta.cabecalhos);
    json!({ "bloqueado": motivo.is_some(), "motivo": motivo, "url_final": url_final })
}

#[cfg(test)]
mod testes {
    use super::*;

    fn h(pares: &[(&str, &str)]) -> Vec<(String, String)> {
        pares.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    #[test]
    fn x_frame_options() {
        assert!(motivo_do_bloqueio(&h(&[("x-frame-options", "DENY")])).is_some());
        assert!(motivo_do_bloqueio(&h(&[("X-Frame-Options", "deny")])).is_some());
        assert!(motivo_do_bloqueio(&h(&[("X-FRAME-OPTIONS", "SameOrigin")])).is_some());
        assert!(motivo_do_bloqueio(&h(&[("x-frame-options", "DENY, SAMEORIGIN")])).is_some());
        assert!(motivo_do_bloqueio(&h(&[("x-frame-options", "ALLOW-FROM https://a.com")])).is_none());
    }

    #[test]
    fn csp_frame_ancestors() {
        let csp = |v: &str| motivo_do_bloqueio(&h(&[("Content-Security-Policy", v)]));
        assert!(csp("frame-ancestors 'none'").is_some());
        assert!(csp("default-src 'self'; Frame-Ancestors 'self'").is_some());
        assert!(csp("frame-ancestors https://outro.com").is_some());
        assert!(csp("frame-ancestors *").is_none());
        assert!(csp("frame-ancestors 'self' tauri://localhost").is_none());
        assert!(csp("frame-ancestors http://localhost:1420").is_none());
        assert!(csp("default-src 'self'; script-src 'none'").is_none());
    }

    #[test]
    fn varios_csp() {
        let v = h(&[("content-security-policy", "default-src 'self'"), ("content-security-policy", "frame-ancestors 'none'")]);
        assert!(motivo_do_bloqueio(&v).is_some());
        let v = h(&[("content-security-policy", "frame-ancestors *"), ("content-security-policy", "frame-ancestors 'self'")]);
        assert!(motivo_do_bloqueio(&v).is_some());
    }

    #[test]
    fn combinacoes() {
        assert!(motivo_do_bloqueio(&h(&[("content-type", "text/html"), ("server", "x")])).is_none());
        assert!(motivo_do_bloqueio(&[]).is_none());
        // frame-ancestors presente manda; X-Frame-Options é ignorado (como no navegador)
        assert!(motivo_do_bloqueio(&h(&[("x-frame-options", "DENY"), ("content-security-policy", "frame-ancestors *")])).is_none());
        assert!(motivo_do_bloqueio(&h(&[("x-frame-options", "DENY"), ("content-security-policy", "img-src *")])).is_some());
    }

    #[test]
    fn esquemas() {
        assert!(url_valida("https://exemplo.com/a?b=1"));
        assert!(url_valida("HTTP://localhost:3000"));
        for ruim in ["file:///etc/passwd", "javascript:alert(1)", "ftp://x.com", "-o/etc/x", "https://a.com/ b", "", "data:text/html,x"] {
            assert!(!url_valida(ruim), "{ruim}");
        }
    }

    #[test]
    fn le_saida_do_curl_com_redirecionamento() {
        let s = "HTTP/1.1 301 Moved\r\nLocation: https://b.com/\r\n\r\nHTTP/2 200\r\nX-Frame-Options: DENY\r\nContent-Type: text/html\r\n\r\n\n@@URL-FINAL@@https://b.com/";
        let (r, u) = ler_saida(s);
        assert_eq!(r.status, 200);
        assert_eq!(u.as_deref(), Some("https://b.com/"));
        assert!(motivo_do_bloqueio(&r.cabecalhos).is_some());
        assert_eq!(ler_saida("").0.status, 0);
    }
}
