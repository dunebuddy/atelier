//! Referências citadas pelo usuário ao responder uma mensagem, trecho ou imagem da conversa (#81).
//!
//! Armazenadas opcionalmente dentro do JSON `dados` do evento `usuario` em `conversa_eventos`
//! (campo `referencias`, omitido quando vazio), mantendo 100% de retrocompatibilidade sem novas
//! migrations de banco.

use super::agentes;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;

/// Limite de bytes ao embutir uma imagem referenciada em base64 no prompt ACP.
const MAX_IMAGEM_BYTES: u64 = 20 * 1024 * 1024;
/// Limite de caracteres de texto citado por referência enviado ao agente.
const MAX_TEXTO_REFERENCIA: usize = 16_000;

/// Uma referência a algo já presente na conversa: mensagem inteira, trecho selecionado ou imagem
/// (extensível para outros tipos futuros). Guarda uma cópia do conteúdo citado para sobreviver
/// a edições ou remoções da mensagem original.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Referencia {
    /// "mensagem" | "trecho" | "imagem" (extensível)
    pub tipo: String,
    /// Índice (`seq`) do evento original na conversa, para localizar e destacar no chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evento: Option<usize>,
    /// Quem disse/enviou: `"usuario"` (Paulo) ou o id do agente (`"claude"`, `"codex"`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autor: Option<String>,
    /// Data/hora ISO-8601 (RFC 3339) de quando o original foi dito/mostrado.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hora: Option<String>,
    /// Cópia preservada do texto citado (trecho selecionado ou mensagem inteira).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texto: Option<String>,
    /// Caminho do arquivo no disco (para `tipo == "imagem"` ou outros arquivos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caminho: Option<String>,
    /// Nome legível da imagem/item (ex.: `captura.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nome: Option<String>,
}

/// Estrutura auxiliar tipada para validar serialização/desserialização retrocompatível de eventos
/// do usuário sem o campo `referencias`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventoUsuarioPayload {
    pub tipo: String,
    #[serde(default)]
    pub texto: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anexos: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referencias: Vec<Referencia>,
}

/// Extrai e higieniza uma lista de referências a partir de um campo JSON (ex.: `d["referencias"]`
/// ou `ev["referencias"]`). Ignora entradas vazias e remove duplicatas idênticas mantendo a ordem.
pub fn extrair(valor: &Value) -> Vec<Referencia> {
    let Some(arr) = valor.as_array() else {
        return vec![];
    };
    let mut saida = Vec::new();
    for item in arr {
        let Ok(mut r) = serde_json::from_value::<Referencia>(item.clone()) else {
            continue;
        };
        r.tipo = r.tipo.trim().to_string();
        if r.tipo.is_empty() {
            continue;
        }
        r.autor = r.autor.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        r.hora = r.hora.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        r.texto = r.texto.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        r.caminho = r.caminho.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        r.nome = r.nome.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if r.texto.is_none() && r.caminho.is_none() && r.nome.is_none() {
            continue;
        }
        if !saida.iter().any(|x| mesma_referencia(x, &r)) {
            saida.push(r);
        }
    }
    saida
}

/// Lê as referências gravadas num evento JSON (devolve vazio para eventos antigos sem o campo).
pub fn do_evento(ev: &Value) -> Vec<Referencia> {
    ev.get("referencias").map(extrair).unwrap_or_default()
}

/// Junta duas listas de referências sem duplicatas (usado ao mesclar mensagens da fila).
pub fn juntar(base: &mut Vec<Referencia>, mais: Vec<Referencia>) {
    for r in mais {
        if !base.iter().any(|x| mesma_referencia(x, &r)) {
            base.push(r);
        }
    }
}

fn mesma_referencia(a: &Referencia, b: &Referencia) -> bool {
    a.tipo == b.tipo && a.evento == b.evento && a.caminho == b.caminho && a.texto == b.texto
}

/// Rótulo legível de quem disse/enviou a referência.
fn rotulo_autor(autor: Option<&str>) -> Option<String> {
    let a = autor?.trim();
    if a.is_empty() {
        return None;
    }
    match a.to_lowercase().as_str() {
        "usuario" | "paulo" => Some("Paulo".into()),
        _ => {
            if agentes::AGENTES.iter().any(|x| x.0 == a) {
                Some(agentes::nome(a).into())
            } else {
                Some(a.to_string())
            }
        }
    }
}

/// Formata data/hora ISO-8601 (RFC 3339) como `DD/MM/AAAA HH:MM`, determinístico (preserva o offset).
pub fn formatar_hora(iso: Option<&str>) -> Option<String> {
    let s = iso?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.format("%d/%m/%Y %H:%M").to_string());
    }
    Some(s.to_string())
}

fn cortar_texto(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}…", &s[..i])
}

fn em_citacao(texto: &str) -> String {
    cortar_texto(texto, MAX_TEXTO_REFERENCIA)
        .lines()
        .map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Descobre o MIME suportado pelo ACP para enviar uma imagem embutida em base64.
/// Retorna `None` para formatos não suportados por modelos de visão (ex.: SVG) ou desconhecidos.
pub fn mime_da_imagem(caminho: &Path) -> Option<&'static str> {
    let ext = caminho.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn uri_arquivo(caminho: &str) -> String {
    if cfg!(windows) {
        format!("file:///{}", caminho.replace('\\', "/"))
    } else {
        format!("file://{caminho}")
    }
}

/// Blocos extras do ACP (`image` ou `resource_link`) para as imagens referenciadas.
/// Devolve `(blocos, caminhos_anexados_como_imagem)` para que o texto de contexto saiba dizer
/// quando a imagem foi embutida no prompt.
pub fn blocos_de_imagens(
    referencias: &[Referencia],
    aceita_imagem: bool,
    ja_enviados: &HashSet<String>,
) -> (Vec<Value>, HashSet<String>) {
    let mut blocos = Vec::new();
    let mut anexadas = HashSet::new();
    let mut vistos = ja_enviados.clone();

    for r in referencias {
        if r.tipo != "imagem" {
            continue;
        }
        let Some(caminho) = r.caminho.as_deref() else {
            continue;
        };
        if caminho.starts_with("http://") || caminho.starts_with("https://") {
            continue;
        }
        let p = Path::new(caminho);
        if !p.is_file() {
            continue;
        }
        if !vistos.insert(caminho.to_string()) {
            if aceita_imagem && mime_da_imagem(p).is_some() {
                anexadas.insert(caminho.to_string());
            }
            continue;
        }

        let nome = r
            .nome
            .as_deref()
            .or_else(|| p.file_name().and_then(|n| n.to_str()))
            .unwrap_or(caminho);

        if aceita_imagem {
            if let Some(mime) = mime_da_imagem(p) {
                if let Ok(meta) = std::fs::metadata(p) {
                    if meta.len() <= MAX_IMAGEM_BYTES {
                        if let Ok(bytes) = std::fs::read(p) {
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                            blocos.push(json!({
                                "type": "image",
                                "data": b64,
                                "mimeType": mime,
                            }));
                            anexadas.insert(caminho.to_string());
                            continue;
                        }
                    }
                }
            }
        }

        // Quando o agente não aceita imagem (ou formato/tamanho não permite embutir), envia link para o arquivo.
        blocos.push(json!({
            "type": "resource_link",
            "uri": uri_arquivo(caminho),
            "name": nome,
        }));
    }

    (blocos, anexadas)
}

fn formatar_item(r: &Referencia, indice: usize, anexadas: &HashSet<String>) -> String {
    let quem = rotulo_autor(r.autor.as_deref());
    let quando = formatar_hora(r.hora.as_deref());
    let meta = match (&quem, &quando) {
        (Some(a), Some(h)) => format!("de {a} ({h})"),
        (Some(a), None) => format!("de {a}"),
        (None, Some(h)) => format!("({h})"),
        (None, None) => String::new(),
    };
    let sep = if meta.is_empty() { "" } else { " " };

    match r.tipo.as_str() {
        "trecho" => {
            let corpo = r.texto.as_deref().unwrap_or("");
            format!("{indice}. Trecho da mensagem{sep}{meta}:\n{}", em_citacao(corpo))
        }
        "mensagem" => {
            let corpo = r.texto.as_deref().unwrap_or("");
            format!("{indice}. Mensagem{sep}{meta}:\n{}", em_citacao(corpo))
        }
        "imagem" => {
            let caminho = r.caminho.as_deref().unwrap_or("");
            let nome = r
                .nome
                .as_deref()
                .or_else(|| Path::new(caminho).file_name().and_then(|n| n.to_str()))
                .unwrap_or("imagem");
            let nota_anexo = if !caminho.is_empty() && anexadas.contains(caminho) {
                ", imagem anexada neste prompt"
            } else {
                ""
            };
            if caminho.is_empty() {
                format!("{indice}. Imagem{sep}{meta}: {nome}")
            } else {
                format!("{indice}. Imagem{sep}{meta}: {nome} (caminho: `{caminho}`{nota_anexo})")
            }
        }
        outro => {
            let det = r
                .texto
                .as_deref()
                .or(r.caminho.as_deref())
                .or(r.nome.as_deref())
                .unwrap_or("");
            if det.contains('\n') {
                format!("{indice}. Referência ({outro}){sep}{meta}:\n{}", em_citacao(det))
            } else {
                format!("{indice}. Referência ({outro}){sep}{meta}: {det}")
            }
        }
    }
}

/// Formata a mensagem enviada ao agente no turno atual, prefixando o bloco de referências quando existir.
/// Sem referências, devolve `texto` exatamente como veio.
pub fn formatar_prompt(texto: &str, referencias: &[Referencia], imagens_anexadas: &HashSet<String>) -> String {
    if referencias.is_empty() {
        return texto.to_string();
    }
    let itens: Vec<String> = referencias
        .iter()
        .enumerate()
        .map(|(idx, r)| formatar_item(r, idx + 1, imagens_anexadas))
        .collect();
    let bloco = format!("[Referências citadas pelo Paulo]\n{}", itens.join("\n\n"));
    let t = texto.trim();
    if t.is_empty() {
        bloco
    } else {
        format!("{bloco}\n\n{texto}")
    }
}

/// Formata as referências de uma mensagem anterior para a transcrição da conversa (troca de agente,
/// `ler_conversa` e exportação em markdown).
pub fn formatar_para_transcricao(referencias: &[Referencia]) -> String {
    if referencias.is_empty() {
        return String::new();
    }
    let sem_anexo = HashSet::new();
    let itens: Vec<String> = referencias
        .iter()
        .enumerate()
        .map(|(idx, r)| formatar_item(r, idx + 1, &sem_anexo))
        .collect();
    format!("[Em referência a]\n{}", itens.join("\n\n"))
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::conversa::transcricao;

    #[test]
    fn retrocompatibilidade_evento_sem_referencias() {
        // Evento gravado antes da issue #81 (sem o campo `referencias`)
        let antigo = json!({
            "tipo": "usuario",
            "texto": "Olá",
            "anexos": []
        });
        let p: EventoUsuarioPayload = serde_json::from_value(antigo).unwrap();
        assert_eq!(p.texto, "Olá");
        assert!(p.referencias.is_empty());

        // Ao serializar novamente sem referências, o campo é omitido
        let serializado = serde_json::to_value(&p).unwrap();
        assert!(serializado.get("referencias").is_none());

        // Com referências, o campo é preservado e round-trippa
        let com_ref = EventoUsuarioPayload {
            tipo: "usuario".into(),
            texto: "Muda isto".into(),
            anexos: vec![],
            referencias: vec![Referencia {
                tipo: "trecho".into(),
                evento: Some(2),
                autor: Some("claude".into()),
                hora: Some("2026-12-18T14:32:00-03:00".into()),
                texto: Some("linha importante".into()),
                caminho: None,
                nome: None,
            }],
        };
        let j = serde_json::to_value(&com_ref).unwrap();
        assert_eq!(j["referencias"].as_array().unwrap().len(), 1);
        let volta: EventoUsuarioPayload = serde_json::from_value(j).unwrap();
        assert_eq!(volta, com_ref);
    }

    #[test]
    fn extrair_higieniza_e_evita_duplicatas() {
        let bruto = json!([
            { "tipo": "trecho", "evento": 1, "autor": "claude", "texto": "  oi  " },
            { "tipo": "trecho", "evento": 1, "autor": "claude", "texto": "oi" },
            { "tipo": "mensagem", "evento": 2, "texto": "   " },
            { "tipo": "", "texto": "ignorado" },
            { "tipo": "imagem", "evento": 3, "caminho": "/tmp/a.png", "nome": "a.png" }
        ]);
        let r = extrair(&bruto);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].texto.as_deref(), Some("oi"));
        assert_eq!(r[1].caminho.as_deref(), Some("/tmp/a.png"));
    }

    #[test]
    fn formatar_prompt_texto_e_imagem() {
        let refs = vec![
            Referencia {
                tipo: "trecho".into(),
                evento: Some(1),
                autor: Some("claude".into()),
                hora: Some("2026-12-18T14:32:10-03:00".into()),
                texto: Some("linha 1\nlinha 2".into()),
                caminho: None,
                nome: None,
            },
            Referencia {
                tipo: "imagem".into(),
                evento: Some(2),
                autor: Some("usuario".into()),
                hora: Some("2026-12-18T14:35:00-03:00".into()),
                texto: None,
                caminho: Some("/tmp/tela.png".into()),
                nome: Some("tela.png".into()),
            },
        ];
        let mut anexadas = HashSet::new();
        anexadas.insert("/tmp/tela.png".into());

        let prompt = formatar_prompt("Ajuste a cor do botão", &refs, &anexadas);
        assert!(prompt.starts_with("[Referências citadas pelo Paulo]\n"));
        assert!(prompt.contains("1. Trecho da mensagem de Claude Code (18/12/2026 14:32):\n> linha 1\n> linha 2"));
        assert!(prompt.contains("2. Imagem de Paulo (18/12/2026 14:35): tela.png (caminho: `/tmp/tela.png`, imagem anexada neste prompt)"));
        assert!(prompt.ends_with("\n\nAjuste a cor do botão"));

        // Sem referências, devolve intacto
        assert_eq!(formatar_prompt("Oi", &[], &HashSet::new()), "Oi");
    }

    #[test]
    fn blocos_de_imagens_respeita_capacidade_do_agente() {
        let dir = std::env::temp_dir().join(format!("atelier-ref-teste-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let img = dir.join("exemplo.png");
        let bytes = [137u8, 80, 78, 71, 13, 10, 26, 10];
        std::fs::write(&img, &bytes).unwrap();
        let caminho = img.to_string_lossy().into_owned();

        let refs = vec![Referencia {
            tipo: "imagem".into(),
            evento: Some(0),
            autor: Some("claude".into()),
            hora: None,
            texto: None,
            caminho: Some(caminho.clone()),
            nome: Some("exemplo.png".into()),
        }];

        // Agente que aceita imagem recebe bloco `image` em base64
        let (blocos_com, anexadas_com) = blocos_de_imagens(&refs, true, &HashSet::new());
        assert_eq!(blocos_com.len(), 1);
        assert_eq!(blocos_com[0]["type"], "image");
        assert_eq!(blocos_com[0]["mimeType"], "image/png");
        assert!(anexadas_com.contains(&caminho));

        // Agente que NÃO aceita imagem recebe `resource_link` apontando para o arquivo
        let (blocos_sem, anexadas_sem) = blocos_de_imagens(&refs, false, &HashSet::new());
        assert_eq!(blocos_sem.len(), 1);
        assert_eq!(blocos_sem[0]["type"], "resource_link");
        assert_eq!(blocos_sem[0]["name"], "exemplo.png");
        assert!(anexadas_sem.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcricao_na_troca_de_agente_preserva_referencias() {
        let eventos = vec![
            json!({
                "tipo": "texto",
                "agente": "claude",
                "hora": "2026-12-18T10:00:00-03:00",
                "texto": "Criei a tela com botão azul."
            }),
            json!({
                "tipo": "usuario",
                "hora": "2026-12-18T10:05:00-03:00",
                "texto": "Troque para verde.",
                "anexos": [],
                "referencias": [
                    {
                        "tipo": "trecho",
                        "evento": 0,
                        "autor": "claude",
                        "hora": "2026-12-18T10:00:00-03:00",
                        "texto": "botão azul"
                    },
                    {
                        "tipo": "imagem",
                        "evento": 0,
                        "autor": "claude",
                        "hora": "2026-12-18T10:01:00-03:00",
                        "caminho": "/tmp/captura.png",
                        "nome": "captura.png"
                    }
                ]
            }),
            json!({
                "tipo": "troca",
                "de": "claude",
                "para": "codex"
            }),
        ];

        let t = transcricao(&eventos);
        assert!(t.contains("[Em referência a]"));
        assert!(t.contains("Trecho da mensagem de Claude Code (18/12/2026 10:00):\n> botão azul"));
        assert!(t.contains("Imagem de Claude Code (18/12/2026 10:01): captura.png (caminho: `/tmp/captura.png`)"));
        assert!(t.contains("Troque para verde."));
        assert!(t.contains("a conversa passou de Claude Code para Codex"));
    }

    #[test]
    fn transcricao_de_eventos_antigos_sem_referencias_continua_identica() {
        let eventos = vec![
            json!({ "tipo": "usuario", "texto": "Oi", "anexos": [] }),
            json!({ "tipo": "texto", "agente": "claude", "texto": "Olá!" }),
        ];
        let t = transcricao(&eventos);
        assert_eq!(t, "\n### Paulo\nOi\n\n### Claude Code\nOlá!\n");
    }
}
