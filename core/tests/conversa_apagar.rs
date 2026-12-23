//! Apagar uma conversa limpa `<bancada>/conversas/<id>/` no disco, mas preserva arquivos que
//! ainda estejam referenciados em documentos ou em outras conversas (issue #116).

mod apoio;

use apoio::*;
use serde_json::{json, Value};
use std::path::PathBuf;

fn workspace_ativo() -> PathBuf {
    let chat = pedir("GET", "/api/chat", Value::Null);
    PathBuf::from(chat["bancada"].as_str().unwrap())
}

// PNG 1x1 válido em base64 (para anexo de imagem colada)
const PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
// Texto simples em base64 ("conteudo do anexo")
const ANEXO_BASE64: &str = "Y29udGV1ZG8gZG8gYW5leG8=";

/// Gera imagem, anexo colado e saída grande de ferramenta na conversa `c` e devolve
/// `(pasta_conversa, caminho_imagem, caminho_anexo, caminho_saida_ferramenta)`.
fn popular_pasta_da_conversa(c: &Conversa, pasta_trabalho: &std::path::Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let grande = json!({
        "itens": (0..3000).map(|i| json!({ "id": i, "nome": "registro" })).collect::<Vec<_>>()
    })
    .to_string();
    std::fs::write(pasta_trabalho.join("grande.json"), &grande).unwrap();

    let mut aba = c.aba();
    aba.manda(json!({
        "op": "enviar",
        "texto": "{{le Ler grande | grande.json}}",
        "anexos": [
            { "tipo": "imagem", "mime": "image/png", "base64": PNG_BASE64 },
            { "tipo": "arquivo", "nome": "meu anexo.txt", "base64": ANEXO_BASE64 },
        ],
    }));

    let ev_usuario = aba.espera("evento do usuário com anexos", |m| {
        m["op"] == "ev" && m["ev"]["tipo"] == "usuario" && m["ev"]["anexos"].as_array().is_some_and(|a| a.len() == 2)
    });
    let ev_ferr = aba.espera("leitura grande gravada em ferramentas/", |m| {
        m["op"] == "ev" && m["ev"]["titulo"] == "Ler grande" && m["ev"]["saida_arquivo"].is_string()
    });
    let _ = aba.espera("fim do turno", |m| m["op"] == "fim");

    let anexos = ev_usuario["ev"]["anexos"].as_array().unwrap();
    let imagem = PathBuf::from(anexos[0]["caminho"].as_str().unwrap());
    let anexo = PathBuf::from(anexos[1]["caminho"].as_str().unwrap());
    let saida = PathBuf::from(ev_ferr["ev"]["saida_arquivo"].as_str().unwrap());
    let pasta_conversa = imagem.parent().unwrap().to_path_buf();
    let chave_pasta = pasta_conversa.file_name().unwrap().to_string_lossy();
    assert_eq!(chave_pasta.len(), 36, "pasta da conversa deve usar UUID, veio {chave_pasta}");
    assert_eq!(pasta_conversa.parent().unwrap(), workspace_ativo().join("conversas"));

    assert!(pasta_conversa.is_dir(), "pasta da conversa deveria existir: {}", pasta_conversa.display());
    assert!(imagem.is_file(), "imagem deveria existir: {}", imagem.display());
    assert!(anexo.is_file(), "anexo deveria existir: {}", anexo.display());
    assert!(saida.is_file(), "saída de ferramenta deveria existir: {}", saida.display());

    (pasta_conversa, imagem, anexo, saida)
}

#[test]
fn apagar_conversa_remove_pasta_de_anexos_e_ferramentas() {
    let (c, pasta_trabalho) = Conversa::na_propria_pasta();
    let (pasta_conversa, imagem, anexo, saida) = popular_pasta_da_conversa(&c, &pasta_trabalho);

    pedir("DELETE", &format!("/api/conversas/{}", c.id), Value::Null);

    assert!(!imagem.exists(), "imagem deveria ter sido removida");
    assert!(!anexo.exists(), "anexo deveria ter sido removido");
    assert!(!saida.exists(), "saída em ferramentas/ deveria ter sido removida");
    assert!(!pasta_conversa.exists(), "pasta da conversa deveria ter sumido do disco");
}

#[test]
fn apagar_conversa_preserva_arquivo_referenciado_em_documento() {
    let (c, pasta_trabalho) = Conversa::na_propria_pasta();
    let (pasta_conversa, imagem, anexo, saida) = popular_pasta_da_conversa(&c, &pasta_trabalho);

    let nome_imagem = imagem.file_name().unwrap().to_string_lossy().into_owned();
    let chave_pasta = pasta_conversa.file_name().unwrap().to_string_lossy().into_owned();
    let corpo_doc = format!("Veja a captura:\n\n![captura](conversas/{chave_pasta}/{nome_imagem})\n");
    pedir("POST", "/api/itens", json!({ "titulo": "Doc com imagem", "tipo": "nota", "corpo": corpo_doc }));

    pedir("DELETE", &format!("/api/conversas/{}", c.id), Value::Null);

    assert!(imagem.is_file(), "imagem referenciada no documento deveria ser preservada");
    assert!(!anexo.exists(), "anexo não referenciado deveria ter sido removido");
    assert!(!saida.exists(), "saída em ferramentas/ não referenciada deveria ter sido removida");
    assert!(!pasta_conversa.join("ferramentas").exists(), "subpasta ferramentas/ vazia deveria ter sido removida");
    assert!(!pasta_conversa.join("anexos").exists(), "subpasta anexos/ vazia deveria ter sido removida");
}

#[test]
fn apagar_conversa_preserva_referencias_url_md_e_outra_conversa_e_aceita_sem_pasta() {
    // 1. Conversa sem pasta no disco: apagar não pode falhar
    let sem_pasta = Conversa::nova();
    assert!(!workspace_ativo().join("conversas").join(sem_pasta.id.to_string()).exists());
    pedir("DELETE", &format!("/api/conversas/{}", sem_pasta.id), Value::Null);

    // 2. Imagem referenciada via URL percent-encoded em outra conversa e anexo referenciado em .md na pasta de um documento
    let (c, pasta_trabalho) = Conversa::na_propria_pasta();
    let (pasta_conversa, imagem, anexo, saida) = popular_pasta_da_conversa(&c, &pasta_trabalho);

    let nome_imagem = imagem.file_name().unwrap().to_string_lossy().into_owned();
    let nome_anexo = anexo.file_name().unwrap().to_string_lossy().into_owned();
    let chave_pasta = pasta_conversa.file_name().unwrap().to_string_lossy().into_owned();

    // Outra conversa referencia a imagem via URL /api/arquivo com percent-encoding
    let outra = Conversa::nova();
    let mut aba_outra = outra.aba();
    let url_encoded = format!("/api/arquivo?caminho=%2Fbancada%2Fconversas%2F{chave_pasta}%2F{nome_imagem}");
    aba_outra.manda(json!({ "op": "enviar", "texto": format!("Confira {url_encoded}") }));
    let _ = aba_outra.espera("mensagem gravada na outra conversa", |m| m["op"] == "fim");

    // Documento com arquivo .md na pasta do documento referencia o anexo (com espaço como %20)
    let nome_anexo_encoded = nome_anexo.replace(' ', "%20");
    std::fs::write(
        pasta_trabalho.join("referencia.md"),
        format!("[anexo](/api/arquivo?caminho=conversas/{chave_pasta}/anexos/{nome_anexo_encoded})"),
    )
    .unwrap();

    pedir("DELETE", &format!("/api/conversas/{}", c.id), Value::Null);

    assert!(imagem.is_file(), "imagem referenciada por URL em outra conversa deveria ser preservada");
    assert!(anexo.is_file(), "anexo referenciado em .md de documento deveria ser preservado");
    assert!(!saida.exists(), "saída de ferramenta não referenciada deveria ter sido removida");
    assert!(!pasta_conversa.join("ferramentas").exists(), "ferramentas/ vazia deveria ter sido removida");
}
