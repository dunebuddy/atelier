//! Desfazer o que o agente mudou nos arquivos, a partir dos diffs que ele mandou (eventos `ferramenta`).
//!
//! Cada diff tem `antes` (None = arquivo novo) e `depois`. Os agentes mandam o arquivo inteiro (Write, o Antigravity)
//! ou só o trecho (Edit do Claude Code): desfazendo de trás para frente, cada diff volta se o arquivo de hoje é o
//! `depois` inteiro (põe o `antes`) ou tem o `depois` uma vez só (troca pelo `antes`). Arquivo criado volta a não
//! existir se ainda está como o agente deixou. O que não bate (mudou por fora depois) fica como está e é contado.
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct Relatorio {
    pub voltaram: Vec<String>,
    pub apagados: Vec<String>,
    pub ficaram: Vec<String>,
}

struct Diff {
    caminho: PathBuf,
    antes: Option<String>,
    depois: String,
    /// o agente não disse o que havia antes (arquivo inteiro reescrito): não dá para desfazer
    incerto: bool,
}

fn caminho(c: &str, cwd: Option<&Path>) -> PathBuf {
    let p = PathBuf::from(c);
    match cwd {
        Some(d) if p.is_relative() => d.join(p),
        _ => p,
    }
}

/// O evento já teve este arquivo desfeito (`desfeitos`: os caminhos, como vieram do agente).
pub fn ja_desfeito(e: &Value, caminho: &str) -> bool {
    e["desfeitos"].as_array().is_some_and(|l| l.iter().any(|x| x == caminho))
}

/// Os diffs dos eventos `[desde, ate)`, na ordem, só do arquivo `so` (se dado).
fn diffs(eventos: &[Value], desde: usize, ate: usize, so: Option<&str>, cwd: Option<&Path>) -> Vec<Diff> {
    let mut l = vec![];
    for e in eventos.iter().take(ate).skip(desde) {
        if e["tipo"] != "ferramenta" {
            continue;
        }
        for d in e["diffs"].as_array().into_iter().flatten() {
            let Some(c) = d["caminho"].as_str() else { continue };
            if ja_desfeito(e, c) || so.is_some_and(|s| s != c) {
                continue;
            }
            l.push(Diff { caminho: caminho(c, cwd), antes: d["antes"].as_str().map(String::from), depois: d["depois"].as_str().unwrap_or("").to_string(), incerto: d["incerto"] == true });
        }
    }
    l
}

/// Os arquivos que os eventos `[desde, ate)` mudaram (para a tela perguntar antes).
pub fn arquivos(eventos: &[Value], desde: usize, ate: usize) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for e in eventos.iter().take(ate).skip(desde) {
        if e["tipo"] != "ferramenta" {
            continue;
        }
        for d in e["diffs"].as_array().into_iter().flatten() {
            if let Some(c) = d["caminho"].as_str() {
                if !ja_desfeito(e, c) && !v.iter().any(|x| x == c) {
                    v.push(c.to_string());
                }
            }
        }
    }
    v
}

/// Igual a menos dos espaços e quebras de linha do fim (os adaptadores às vezes comem o último "\n").
fn igual(a: &str, b: &str) -> bool {
    a.trim_end() == b.trim_end()
}

fn com_fim_de(novo: &str, modelo: &str) -> String {
    let fim = &modelo[modelo.trim_end().len()..];
    format!("{}{}", novo.trim_end(), fim)
}

/// Desfaz, de trás para frente, as mudanças de arquivo dos eventos `[desde, ate)` (só de `so`, se dado).
pub fn desfazer(eventos: &[Value], desde: usize, ate: usize, so: Option<&str>, cwd: Option<&Path>) -> Relatorio {
    let mut r = Relatorio { voltaram: vec![], apagados: vec![], ficaram: vec![] };
    let mut falhou: Vec<PathBuf> = vec![];
    let nome = |p: &Path| p.to_string_lossy().into_owned();
    for d in diffs(eventos, desde, ate, so, cwd).into_iter().rev() {
        // um arquivo que já não bateu fica como está (desfazer o resto dele estragaria)
        if falhou.contains(&d.caminho) {
            continue;
        }
        let atual = std::fs::read_to_string(&d.caminho).ok();
        let ok = !d.incerto && match (&d.antes, &atual) {
            // criado pelo agente: some, se ainda está como ele deixou
            (None, Some(a)) if igual(a, &d.depois) => std::fs::remove_file(&d.caminho).is_ok(),
            // criado e já apagado: nada a fazer
            (None, None) => true,
            (Some(antes), Some(a)) if igual(a, &d.depois) => std::fs::write(&d.caminho, com_fim_de(antes, a)).is_ok(),
            (Some(antes), Some(a)) if !d.depois.is_empty() && a.matches(d.depois.as_str()).count() == 1 => {
                std::fs::write(&d.caminho, a.replacen(d.depois.as_str(), antes, 1)).is_ok()
            }
            // o agente apagou o conteúdo todo (ou o arquivo): volta o que era
            (Some(antes), None) if d.depois.is_empty() => std::fs::write(&d.caminho, antes).is_ok(),
            _ => false,
        };
        if !ok {
            falhou.push(d.caminho.clone());
        }
    }
    let todos: Vec<PathBuf> = {
        let mut v: Vec<PathBuf> = vec![];
        for d in diffs(eventos, desde, ate, so, cwd) {
            if !v.contains(&d.caminho) {
                v.push(d.caminho);
            }
        }
        v
    };
    for p in todos {
        if falhou.contains(&p) {
            r.ficaram.push(nome(&p));
        } else if p.exists() {
            r.voltaram.push(nome(&p));
        } else {
            r.apagados.push(nome(&p));
        }
    }
    r
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    fn ev(caminho: &Path, antes: Option<&str>, depois: &str) -> Value {
        json!({ "tipo": "ferramenta", "diffs": [{ "caminho": caminho.to_string_lossy(), "antes": antes, "depois": depois }] })
    }

    #[test]
    fn desfaz_criacao_trecho_e_arquivo_inteiro() {
        let d = std::env::temp_dir().join(format!("atelier-desfazer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let novo = d.join("novo.md");
        let velho = d.join("velho.txt");
        let todo = d.join("todo.txt");
        std::fs::write(&novo, "# Olá\n").unwrap();
        // o Edit do Claude manda só o trecho; duas edições seguidas no mesmo arquivo
        std::fs::write(&velho, "a\nB2\nc\n").unwrap();
        // arquivo inteiro reescrito, com o "\n" do fim comido pelo adaptador no antes
        std::fs::write(&todo, "novo\n").unwrap();
        let eventos = vec![
            json!({ "tipo": "usuario" }),
            ev(&novo, None, "# Olá\n"),
            ev(&velho, Some("b"), "B"),
            ev(&velho, Some("B"), "B2"),
            ev(&todo, Some("velho"), "novo\n"),
        ];
        assert_eq!(arquivos(&eventos, 0, 5).len(), 3);
        let r = desfazer(&eventos, 1, 5, None, None);
        assert!(!novo.exists());
        assert_eq!(std::fs::read_to_string(&velho).unwrap(), "a\nb\nc\n");
        assert_eq!(std::fs::read_to_string(&todo).unwrap(), "velho\n");
        assert_eq!(r.apagados.len(), 1);
        assert_eq!(r.voltaram.len(), 2);
        assert!(r.ficaram.is_empty());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn mudou_por_fora_fica() {
        let d = std::env::temp_dir().join(format!("atelier-desfazer2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.txt");
        std::fs::write(&f, "outra coisa\n").unwrap();
        let r = desfazer(&[ev(&f, Some("a"), "b")], 0, 1, None, None);
        assert_eq!(r.ficaram.len(), 1);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "outra coisa\n");
        std::fs::remove_dir_all(&d).ok();
    }
}
