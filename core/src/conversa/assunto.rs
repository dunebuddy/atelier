//! Motor puro de divisão de conversa por assunto (issue #72).
//!
//! Convenção de eventos em `conversa_eventos` (compatível com Sync P2P por `revisao` + `evento_uuid`):
//! - Divisor: `{ "tipo": "assunto", "nome": "<nome>", "hora": "...", "desfeito": false }`
//!   (ao desfazer, marca `desfeito: true` via `mudar_evento`, nunca remove o evento).
//! - Sugestão do agente: `{ "tipo": "sugestao_assunto", "agente": "...", "nome": "<nome>",
//!   "motivo": "...", "estado": "aberta" | "aceita" | "recusada", "hora": "..." }`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Limite máximo de caracteres (Unicode) para o nome de um assunto.
pub const MAX_CHARS_NOME_ASSUNTO: usize = 80;

/// Nome padrão atribuído ao trecho anterior ao primeiro divisor ativo.
pub const NOME_ASSUNTO_INICIAL: &str = "Assunto inicial";

/// Metadados de um assunto ativo na conversa.
///
/// O intervalo `inicio_seq..fim_seq` é semiaberto e delimita os eventos pertencentes
/// a este assunto (excluindo o próprio evento divisor).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoAssunto {
    /// Índice 1-based do assunto (`1` = assunto inicial, `2` = primeiro divisor, etc.).
    pub indice: usize,
    /// Nome normalizado do assunto.
    pub nome: String,
    /// Índice (`seq`) do primeiro evento dentro deste assunto.
    pub inicio_seq: usize,
    /// Índice (`seq`) exclusivo do fim deste assunto (próximo divisor ativo ou `eventos.len()`).
    pub fim_seq: usize,
    /// Índice (`seq`) do evento `"assunto"` que abriu este assunto (`None` no assunto inicial).
    pub divisor_seq: Option<usize>,
}

/// Normaliza o nome de um assunto: remove espaços nas pontas, colapsa espaços internos
/// em um único espaço e trunca para no máximo 80 caracteres Unicode.
pub fn normalizar_nome(nome: &str) -> String {
    let colapsado = nome.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncado: String = colapsado.chars().take(MAX_CHARS_NOME_ASSUNTO).collect();
    truncado.trim_end().to_string()
}

/// Chave normalizada em minúsculas para comparação e deduplicação em `estado["assuntos_recusados"]`.
pub fn chave_normalizada(nome: &str) -> String {
    normalizar_nome(nome).to_lowercase()
}

/// `true` quando o evento é um divisor de assunto ativo (não desfeito).
fn eh_divisor_ativo(ev: &Value) -> bool {
    ev["tipo"].as_str() == Some("assunto") && ev["desfeito"].as_bool() != Some(true)
}

/// Lista todos os assuntos ativos da conversa, ignorando divisores com `desfeito == true`.
///
/// Se não houver nenhum divisor ativo, retorna `vec![]` (conversa sem divisão mantém
/// o comportamento tradicional). Quando há divisores ativos, o assunto 1 cobre
/// `0..primeiro_divisor` (`"Assunto inicial"`), e cada divisor ativo abre o assunto
/// seguinte até o próximo divisor ativo ou o fim da lista de eventos.
pub fn listar_assuntos(eventos: &[Value]) -> Vec<InfoAssunto> {
    let divisores: Vec<usize> = eventos
        .iter()
        .enumerate()
        .filter_map(|(idx, ev)| eh_divisor_ativo(ev).then_some(idx))
        .collect();

    if divisores.is_empty() {
        return Vec::new();
    }

    let mut assuntos = Vec::with_capacity(divisores.len() + 1);
    assuntos.push(InfoAssunto {
        indice: 1,
        nome: NOME_ASSUNTO_INICIAL.to_string(),
        inicio_seq: 0,
        fim_seq: divisores[0],
        divisor_seq: None,
    });

    for (pos, &div_seq) in divisores.iter().enumerate() {
        let indice = pos + 2;
        let nome_bruto = eventos[div_seq]["nome"].as_str().unwrap_or("");
        let nome = {
            let n = normalizar_nome(nome_bruto);
            if n.is_empty() {
                format!("Assunto {indice}")
            } else {
                n
            }
        };
        let fim_seq = divisores.get(pos + 1).copied().unwrap_or(eventos.len());
        assuntos.push(InfoAssunto {
            indice,
            nome,
            inicio_seq: div_seq + 1,
            fim_seq,
            divisor_seq: Some(div_seq),
        });
    }

    assuntos
}

/// Retorna o assunto ativo atual (último da conversa), ou `None` se não houver divisores ativos.
///
/// Útil para `Quadro::resumo()` expor o assunto atual mesmo quando a UI estiver paginada
/// com `baseSeq > 0`.
pub fn assunto_atual(eventos: &[Value]) -> Option<InfoAssunto> {
    listar_assuntos(eventos).pop()
}

/// Retorna `(seq_inicio_atual, assuntos_anteriores)` para montar a transcrição apenas
/// do assunto atual acompanhada da lista enxuta dos assuntos anteriores.
///
/// Se não houver divisão ativa, devolve `(0, vec![])`.
pub fn intervalo_assunto_atual(eventos: &[Value]) -> (usize, Vec<InfoAssunto>) {
    let mut todos = listar_assuntos(eventos);
    match todos.pop() {
        Some(atual) => (atual.inicio_seq, todos),
        None => (0, Vec::new()),
    }
}

/// Resolve um filtro de assunto (`ler_conversa(assunto: ...)`) para o [`InfoAssunto`] correspondente.
///
/// Aceita:
/// - número inteiro 1-based (`1`, `2`, ...) ou string numérica (`"1"`, `"2"`, ...);
/// - nome ou trecho do nome (case-insensitive, com prioridade: correspondência exata,
///   prefixo, depois trecho contido).
pub fn resolver_assunto(eventos: &[Value], filtro: &Value) -> Option<InfoAssunto> {
    let assuntos = listar_assuntos(eventos);
    if assuntos.is_empty() {
        return None;
    }

    if let Some(n) = filtro.as_u64() {
        let idx = usize::try_from(n).ok()?;
        return assuntos.into_iter().find(|a| a.indice == idx);
    }

    let texto = filtro.as_str()?;
    let chave = chave_normalizada(texto);
    if chave.is_empty() {
        return None;
    }

    if let Ok(idx) = chave.parse::<usize>() {
        if let Some(encontrado) = assuntos.iter().find(|a| a.indice == idx) {
            return Some(encontrado.clone());
        }
    }

    // 1) Correspondência exata (case-insensitive)
    if let Some(encontrado) = assuntos.iter().find(|a| chave_normalizada(&a.nome) == chave) {
        return Some(encontrado.clone());
    }
    // 2) Prefixo
    if let Some(encontrado) = assuntos
        .iter()
        .find(|a| chave_normalizada(&a.nome).starts_with(&chave))
    {
        return Some(encontrado.clone());
    }
    // 3) Trecho contido
    assuntos
        .into_iter()
        .find(|a| chave_normalizada(&a.nome).contains(&chave))
}

/// Valida se o agente pode emitir uma sugestão de divisão de assunto com `nome`.
///
/// Impede:
/// - nome vazio após normalização;
/// - nome já presente em `assuntos_recusados` (após o usuário clicar em "Continuar junto");
/// - sugestão duplicada já `"aberta"` no assunto atual.
pub fn pode_sugerir(
    eventos: &[Value],
    assuntos_recusados: &[String],
    nome: &str,
) -> Result<(), &'static str> {
    let chave = chave_normalizada(nome);
    if chave.is_empty() {
        return Err("O nome do assunto sugerido não pode ser vazio.");
    }

    if assuntos_recusados
        .iter()
        .any(|recusado| chave_normalizada(recusado) == chave)
    {
        return Err("Este assunto já foi recusado pelo usuário nesta conversa.");
    }

    let (inicio_atual, _) = intervalo_assunto_atual(eventos);
    let ja_aberta = eventos[inicio_atual..].iter().any(|ev| {
        ev["tipo"].as_str() == Some("sugestao_assunto")
            && ev["estado"].as_str() == Some("aberta")
            && ev["nome"]
                .as_str()
                .is_some_and(|n| chave_normalizada(n) == chave)
    });

    if ja_aberta {
        return Err("Já existe uma sugestão aberta para este assunto.");
    }

    Ok(())
}

/// Formata o bloco enxuto com os assuntos anteriores da conversa para injetar
/// no prompt da sessão limpa após uma divisão de assunto.
///
/// Retorna string vazia se não houver assuntos anteriores.
pub fn resumo_assuntos_anteriores_prompt(anteriores: &[InfoAssunto]) -> String {
    if anteriores.is_empty() {
        return String::new();
    }

    let mut out = String::from(
        "Assuntos anteriores desta mesma conversa (use `ler_conversa` com `assunto` se precisar de algum detalhe):\n",
    );
    for a in anteriores {
        out.push_str(&format!("- {}: {}\n", a.indice, a.nome));
    }
    out.trim_end().to_string()
}

/// Instrução curta de prompt orientando o agente sobre quando usar `sugerir_assunto`.
pub fn regra_prompt_sugerir_assunto() -> &'static str {
    "Use `sugerir_assunto` apenas quando houver mudança clara de frente ou tema independente do assunto atual. Nunca sugira para correções, dúvidas pontuais, esclarecimentos ou desvios rápidos. Respeite assuntos já recusados pelo usuário e não volte a sugeri-los."
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev_usuario(texto: &str) -> Value {
        json!({ "tipo": "usuario", "texto": texto })
    }

    fn ev_texto(texto: &str) -> Value {
        json!({ "tipo": "texto", "texto": texto })
    }

    fn ev_assunto(nome: &str, desfeito: bool) -> Value {
        json!({
            "tipo": "assunto",
            "nome": nome,
            "hora": "2026-12-25T15:00:00Z",
            "desfeito": desfeito
        })
    }

    fn ev_sugestao(nome: &str, estado: &str) -> Value {
        json!({
            "tipo": "sugestao_assunto",
            "agente": "claude",
            "nome": nome,
            "motivo": "Nova frente independente",
            "estado": estado,
            "hora": "2026-12-25T15:00:00Z"
        })
    }

    #[test]
    fn normalizar_nome_e_chave() {
        assert_eq!(normalizar_nome("   Migração   do\t\n banco  "), "Migração do banco");
        assert_eq!(normalizar_nome("   "), "");
        assert_eq!(chave_normalizada("  Autenticação   OAuth "), "autenticação oauth");

        let longo = "á".repeat(100);
        let norm = normalizar_nome(&longo);
        assert_eq!(norm.chars().count(), MAX_CHARS_NOME_ASSUNTO);

        // Garante que não sobra espaço no final se o corte cair em espaço
        let com_espaco_no_limite = format!("{} resto", "a".repeat(79));
        let norm_espaco = normalizar_nome(&com_espaco_no_limite);
        assert_eq!(norm_espaco.chars().count(), 79);
        assert!(!norm_espaco.ends_with(' '));
    }

    #[test]
    fn conversa_sem_divisao_retorna_vazio_e_intervalo_zero() {
        let eventos = vec![ev_usuario("oi"), ev_texto("olá")];
        assert!(listar_assuntos(&eventos).is_empty());
        assert_eq!(assunto_atual(&eventos), None);
        assert_eq!(intervalo_assunto_atual(&eventos), (0, vec![]));
        assert_eq!(resolver_assunto(&eventos, &json!(1)), None);
        assert_eq!(resumo_assuntos_anteriores_prompt(&[]), "");
    }

    #[test]
    fn conversa_com_dois_e_tres_assuntos() {
        // 0: usuario, 1: texto, 2: divisor "Auth", 3: usuario, 4: texto
        let mut eventos = vec![
            ev_usuario("primeira pergunta"),
            ev_texto("primeira resposta"),
            ev_assunto("  Auth   OAuth ", false),
            ev_usuario("vamos mexer no oauth"),
            ev_texto("claro"),
        ];

        let lista = listar_assuntos(&eventos);
        assert_eq!(lista.len(), 2);
        assert_eq!(
            lista[0],
            InfoAssunto {
                indice: 1,
                nome: "Assunto inicial".to_string(),
                inicio_seq: 0,
                fim_seq: 2,
                divisor_seq: None,
            }
        );
        assert_eq!(
            lista[1],
            InfoAssunto {
                indice: 2,
                nome: "Auth OAuth".to_string(),
                inicio_seq: 3,
                fim_seq: 5,
                divisor_seq: Some(2),
            }
        );
        assert_eq!(assunto_atual(&eventos), Some(lista[1].clone()));
        assert_eq!(intervalo_assunto_atual(&eventos), (3, vec![lista[0].clone()]));

        // Adiciona terceiro assunto: 5: divisor "Deploy CI", 6: usuario
        eventos.push(ev_assunto("Deploy CI", false));
        eventos.push(ev_usuario("ajustar workflow"));

        let lista3 = listar_assuntos(&eventos);
        assert_eq!(lista3.len(), 3);
        assert_eq!(lista3[1].fim_seq, 5);
        assert_eq!(
            lista3[2],
            InfoAssunto {
                indice: 3,
                nome: "Deploy CI".to_string(),
                inicio_seq: 6,
                fim_seq: 7,
                divisor_seq: Some(5),
            }
        );
        let (inicio, anteriores) = intervalo_assunto_atual(&eventos);
        assert_eq!(inicio, 6);
        assert_eq!(anteriores.len(), 2);
        assert_eq!(anteriores[0].nome, "Assunto inicial");
        assert_eq!(anteriores[1].nome, "Auth OAuth");

        let prompt = resumo_assuntos_anteriores_prompt(&anteriores);
        assert!(prompt.contains("ler_conversa"));
        assert!(prompt.contains("- 1: Assunto inicial"));
        assert!(prompt.contains("- 2: Auth OAuth"));
    }

    #[test]
    fn desfazer_divisao_restaura_contexto_anterior() {
        let mut eventos = vec![
            ev_usuario("inicio"),
            ev_assunto("Segundo tema", false),
            ev_usuario("no segundo"),
            ev_assunto("Terceiro tema", true), // desfeito!
            ev_usuario("continuacao do segundo"),
        ];

        let lista = listar_assuntos(&eventos);
        assert_eq!(lista.len(), 2);
        assert_eq!(lista[1].nome, "Segundo tema");
        assert_eq!(lista[1].inicio_seq, 2);
        assert_eq!(lista[1].fim_seq, 5);
        assert_eq!(intervalo_assunto_atual(&eventos).0, 2);

        // Desfaz também o único divisor restante: volta a conversa inteira (sem divisão)
        eventos[1]["desfeito"] = json!(true);
        assert!(listar_assuntos(&eventos).is_empty());
        assert_eq!(assunto_atual(&eventos), None);
        assert_eq!(intervalo_assunto_atual(&eventos), (0, vec![]));
    }

    #[test]
    fn resolver_assunto_por_indice_e_nome() {
        let eventos = vec![
            ev_usuario("a"),
            ev_assunto("Refatoração do Sync", false),
            ev_usuario("b"),
            ev_assunto("Sync Companion Android", false),
            ev_usuario("c"),
        ];

        // Por número 1-based (inteiro e string)
        assert_eq!(resolver_assunto(&eventos, &json!(1)).unwrap().nome, "Assunto inicial");
        assert_eq!(resolver_assunto(&eventos, &json!(2)).unwrap().nome, "Refatoração do Sync");
        assert_eq!(resolver_assunto(&eventos, &json!("3")).unwrap().nome, "Sync Companion Android");
        assert_eq!(resolver_assunto(&eventos, &json!(0)), None);
        assert_eq!(resolver_assunto(&eventos, &json!(4)), None);

        // Por nome exato, prefixo e trecho (case-insensitive)
        assert_eq!(
            resolver_assunto(&eventos, &json!("refatoração do sync")).unwrap().indice,
            2
        );
        assert_eq!(
            resolver_assunto(&eventos, &json!("sync companion")).unwrap().indice,
            3
        );
        assert_eq!(
            resolver_assunto(&eventos, &json!("android")).unwrap().indice,
            3
        );
        assert_eq!(resolver_assunto(&eventos, &json!("inexistente")), None);
        assert_eq!(resolver_assunto(&eventos, &json!("   ")), None);
        assert_eq!(resolver_assunto(&eventos, &Value::Null), None);
    }

    #[test]
    fn pode_sugerir_bloqueia_vazio_recusados_e_abertas() {
        let eventos = vec![
            ev_usuario("a"),
            ev_sugestao("Tema Antigo", "aberta"),
            ev_assunto("Novo Assunto", false),
            ev_usuario("b"),
            ev_sugestao("Migração DB", "aberta"),
            ev_sugestao("Testes E2E", "recusada"),
        ];
        let recusados = vec!["testes e2e".to_string(), "  Refatoração CSS ".to_string()];

        // Vazio
        assert!(pode_sugerir(&eventos, &recusados, "   ").is_err());

        // Já recusado (case-insensitive e espaços)
        assert!(pode_sugerir(&eventos, &recusados, "Testes E2E").is_err());
        assert!(pode_sugerir(&eventos, &recusados, "refatoração   css").is_err());

        // Já existe sugestão aberta no assunto atual
        assert!(pode_sugerir(&eventos, &recusados, "migração db").is_err());

        // Sugestão aberta em assunto anterior NÃO bloqueia no assunto atual
        assert!(pode_sugerir(&eventos, &recusados, "Tema Antigo").is_ok());

        // Sugestão nova válida
        assert!(pode_sugerir(&eventos, &recusados, "Empacotamento Windows").is_ok());
    }

    #[test]
    fn regra_prompt_contem_orientacoes_essenciais() {
        let regra = regra_prompt_sugerir_assunto();
        assert!(regra.contains("sugerir_assunto"));
        assert!(regra.contains("recusados"));
    }
}
