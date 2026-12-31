//! Documentação sob demanda do Code Mode (`api_doc`): as assinaturas TypeScript das operações do objeto `atelier`
//! que um script de `executar` enxerga.
//!
//! A tabela [`OPERACOES`] é a fonte única da allowlist do sandbox: o que não está aqui não existe em `atelier.*`.
//! `segredo` e `segredos` ficam de fora de propósito (são ferramentas MCP diretas, nunca passam pelo JS). A descrição
//! e o `inputSchema` completos de cada função vêm do próprio `ferramentas()` de `main.rs`, para não duplicar texto.

use serde_json::{json, Value};

/// Uma operação de `atelier.*`: nome (o mesmo da ferramenta clássica), tópico e assinatura TypeScript de uma linha.
pub(crate) struct Operacao {
    pub nome: &'static str,
    pub topico: &'static str,
    pub assinatura: &'static str,
}

const fn op(nome: &'static str, topico: &'static str, assinatura: &'static str) -> Operacao {
    Operacao { nome, topico, assinatura }
}

/// As 39 operações do objeto `atelier` (todas as ferramentas clássicas menos `segredo` e `segredos`).
pub(crate) const OPERACOES: &[Operacao] = &[
    // documentos
    op("buscar", "documentos", "buscar(a?: { texto?: string; tipo?: string; filtros?: Props; livres?: string[]; incluir_concluidos?: boolean; limite?: number }): { encontrados: number; total_com_concluidos: number; itens: Documento[] }"),
    op("ler_documento", "documentos", "ler_documento(a: { id: Codigo; so_notas?: boolean }): Documento & { corpo?: string; linha_do_tempo?: Nota[]; checklists?: unknown[]; mapas?: unknown[] }"),
    op("criar_documento", "documentos", "criar_documento(a: { titulo: string; tipo?: string; modelo?: string; corpo?: string; propriedades?: Props; criar_opcoes?: boolean; criar_pasta?: boolean; pasta?: string }): Documento"),
    op("atualizar_documento", "documentos", "atualizar_documento(a: { id: Codigo; titulo?: string; tipo?: string; corpo?: string; propriedades?: Props; criar_opcoes?: boolean; pasta?: string | null; favorito?: boolean }): Documento"),
    op("editar_trecho", "documentos", "editar_trecho(a: { id: Codigo; de?: string; para?: string; todas?: boolean; trocas?: { de: string; para: string; todas?: boolean }[] }): { ok: true; trocas: number; linha_do_tempo: string }"),
    op("em_lote", "documentos", "em_lote(a: { operacoes: { ferramenta: \"criar_documento\" | \"atualizar_documento\" | \"editar_trecho\" | \"anotar\" | \"relacionar\"; argumentos: object }[] }): { ok: boolean; feitas: unknown[]; parou_em?: number; erro?: string }"),
    op("anotar", "documentos", "anotar(a: { id: Codigo; texto: string }): { ok: true; item: number; autor: string }"),
    op("relacionar", "documentos", "relacionar(a: { id: Codigo; para: Codigo; propriedade: string; remover?: boolean }): Documento"),
    op("apagar_documento", "documentos", "apagar_documento(a: { id: Codigo }): { ok: true; na_lixeira: true }"),
    op("restaurar_documento", "documentos", "restaurar_documento(a: { id: Codigo }): Documento"),
    op("linha_do_tempo", "documentos", "linha_do_tempo(a?: { de?: string /* AAAA-MM-DD */; ate?: string; tipo?: string; filtros?: Props; so_notas?: boolean }): unknown"),
    op("consultar", "documentos", "consultar(a: { sql?: string; nome?: string; salvar_como?: string }): { colunas: string[]; linhas: unknown[][] } // SQL só leitura na tabela `documentos`"),
    op("consultas", "documentos", "consultas(): { nome: string; sql: string }[]"),
    // esquema
    op("esquema", "esquema", "esquema(): { workspace: unknown; tipos: unknown[]; propriedades: unknown[]; modelos: unknown[] }"),
    op("criar_tipo", "esquema", "criar_tipo(a: { nome: string; icone?: string }): { ok: true; id: number; nome: string }"),
    op("mudar_tipo", "esquema", "mudar_tipo(a: { tipo: string; novo_nome?: string; icone?: string }): { ok: true }"),
    op("apagar_tipo", "esquema", "apagar_tipo(a: { tipo: string; confirmado?: boolean }): unknown // sem confirmado só conta os documentos"),
    op("criar_propriedade", "esquema", "criar_propriedade(a: { nome: string; especie: Especie; opcoes?: string[]; inverso?: string; lista?: boolean; inteiro?: boolean; casas?: number; formato?: \"numero\" | \"percentual\" | \"moeda\"; hora?: boolean; um_so?: boolean; outro_lado?: boolean; lista_tipos?: string[]; lista_relacao?: string; lista_ordenar?: string; expressao?: string; tipos?: string[] }): { ok: true; id: number }"),
    op("ligar_propriedade", "esquema", "ligar_propriedade(a: { propriedade: string; tipo: string; remover?: boolean }): { ok: true }"),
    op("mudar_propriedade", "esquema", "mudar_propriedade(a: { propriedade: string; novo_nome?: string; config?: Record<string, unknown> }): { ok: true }"),
    op("apagar_propriedade", "esquema", "apagar_propriedade(a: { propriedade: string; confirmado?: boolean }): unknown // sem confirmado só conta os valores"),
    op("mudar_opcao", "esquema", "mudar_opcao(a: { propriedade: string; opcao: string; tipo?: string; novo_nome?: string; cor?: Cor; concluido?: boolean; apagar?: boolean }): { ok: true }"),
    // visões
    op("visoes", "visoes", "visoes(): { nome: string; layout: string; filtro: unknown }[]"),
    op("criar_visao", "visoes", "criar_visao(a: Visao & { nome: string }): unknown"),
    op("atualizar_visao", "visoes", "atualizar_visao(a: Visao & { nome: string; novo_nome?: string }): unknown"),
    op("apagar_visao", "visoes", "apagar_visao(a: { nome: string }): { ok: true } // confirme com o usuário antes"),
    // checklists e mapa
    op("checklist", "checklists", "checklist(a: { acao: \"formato\" | \"ler\" | \"marcar\" | \"valor\"; id?: Codigo; arquivo?: string; passo?: string; feito?: boolean; pulado?: boolean; obs?: string; chave?: string; valor?: string }): unknown"),
    op("mapa", "mapa", "mapa(a: { acao: \"formato\" | \"ler\" | \"criar\" | \"adicionar_no\" | \"editar_no\" | \"remover_no\" | \"adicionar_seta\" | \"editar_seta\" | \"remover_seta\" | \"aplicar\" | \"importar_canvas\" | \"exportar_canvas\"; id?: Codigo; arquivo?: string; titulo?: string; no?: object; seta?: object; nos?: object[]; setas?: object[]; no_id?: string; seta_id?: string; destino?: string; operacoes?: object[]; sobrescrever?: boolean }): unknown"),
    // arquivos
    op("criar_pasta", "arquivos", "criar_pasta(a: { id: Codigo }): { pasta: string; ... }"),
    op("trazer_arquivos", "arquivos", "trazer_arquivos(a: { id: Codigo; caminhos: string[]; destino?: \"insumos\" | \"artefatos\" | \"rascunho\" }): unknown"),
    op("comentarios", "arquivos", "comentarios(a: { acao: \"ler\" | \"resolver\" | \"responder\" | \"reabrir\"; arquivo?: string; pasta?: string; id?: Codigo | number; resposta?: string; todos?: boolean }): unknown"),
    op("espaco_em_disco", "arquivos", "espaco_em_disco(a?: { id?: Codigo }): unknown"),
    op("buscar_aposentados", "arquivos", "buscar_aposentados(a: { texto: string; limite?: number }): unknown"),
    // tela
    op("tela", "tela", "tela(a: { acao: AcaoTela; codigo?: string; visao?: string; tipo?: string; pasta?: string; arquivo?: string; url?: string; lixeira?: boolean; lista?: object; painel?: number; lado?: \"esquerda\" | \"direita\"; ao_lado?: boolean; nome?: string; janela?: string; modo?: \"abas\" | \"tile\" | \"fita\"; raiz?: boolean; programa?: string; shell?: string; app?: string; mostrar?: boolean; tema?: string; zoom?: number; secao?: string; texto?: string }): unknown // precisa do app aberto"),
    // workspaces
    op("workspaces", "workspaces", "workspaces(): { workspaces: { nome: string; pasta: string; aberta: boolean }[] }"),
    op("trocar_workspace", "workspaces", "trocar_workspace(a: { nome: string }): unknown // só pede: o usuário aceita na tela"),
    op("criar_workspace", "workspaces", "criar_workspace(a: { nome: string; pasta?: string; abrir?: boolean }): { ok: true; workspace: unknown; aberta: boolean }"),
    // geral
    op("como_funciona", "geral", "como_funciona(a?: { assunto?: string }): { assunto: string; texto: string } | { assuntos: string[] }"),
    op("nao_consigo", "geral", "nao_consigo(a: { pedido: string; motivo?: string }): { ok: true; anotado_em: string; diga_ao_usuario: string }"),
];

/// Os tópicos, na ordem do índice.
pub(crate) const TOPICOS: &[&str] = &["documentos", "esquema", "visoes", "checklists", "mapa", "arquivos", "tela", "workspaces", "geral"];

/// Os tipos auxiliares citados nas assinaturas.
const TIPOS: &str = "type Codigo = string /* 7 hexadecimais, ex.: \"a3f9c21\" (aparece como #a3f9c21) */; \
type Props = Record<string, unknown> /* pelo NOME da propriedade, ex.: { Status: \"Em andamento\", Tags: [\"aws\"] }; null apaga */; \
type Documento = { id: number; codigo: Codigo; titulo: string; tipo: string | null; propriedades: Props; pasta: string | null; criado_em: string; atualizado_em: string; favorito: boolean; itens_apontados?: string[]; apontado_por?: unknown[]; listas?: Record<string, string[]>; mencionado_em?: string[] }; \
type Nota = { texto: string; autor: string; criado_em: string }; \
type Especie = \"texto\" | \"numero\" | \"data\" | \"checkbox\" | \"url\" | \"email\" | \"telefone\" | \"selecao\" | \"multisselecao\" | \"status\" | \"links\" | \"relacao\" | \"lista\" | \"formula\" | \"criado_em\" | \"atualizado_em\"; \
type Cor = \"gray\" | \"brown\" | \"orange\" | \"yellow\" | \"green\" | \"blue\" | \"purple\" | \"pink\" | \"red\"; \
type Visao = { layout?: \"tabela\" | \"lista\" | \"kanban\" | \"linha\"; tipos?: string[]; filtros?: Props; livres?: string[]; sem_tipo?: boolean; texto?: string; agrupar_por?: string; secoes?: object[]; grupo?: string; icone?: string; ordenar?: { propriedade: string; crescente?: boolean } | null; colunas?: string[]; larguras?: Record<string, number> }; \
type AcaoTela = \"abrir\" | \"bancada\" | \"fechar_bancada\" | \"renomear_bancada\" | \"visao_geral\" | \"dividir\" | \"esconder_direita\" | \"mostrar_direita\" | \"juntar\" | \"modo\" | \"fechar\" | \"fixar\" | \"desafixar\" | \"expandir\" | \"focar\" | \"terminal\" | \"explorador_sistema\" | \"barra_lateral\" | \"tema\" | \"zoom\" | \"configuracoes\" | \"busca\" | \"recarregar\" | \"filtrar\" | \"destacar\" | \"estado\"";

/// A nota que explica por que os segredos não estão em `atelier.*`.
pub(crate) const NOTA_SEGREDOS: &str = "Segredos do cofre são ferramentas MCP diretas (`segredo` / `segredos`), fora do sandbox JS.";

const REGRAS: &str = "Cada operação é síncrona: `atelier.<nome>(args)` devolve o JSON da ferramenta ou lança Error (capture com try/catch). \
args omitido vale {}. Termine o script com `return valor`. Limites por execução: 5 s de CPU, 32 MiB de memória, 200 operações.";

/// Um exemplo curto de `executar` por tópico.
fn exemplo(topico: &str) -> &'static str {
    match topico {
        "documentos" => "const r = atelier.buscar({ texto: \"deploy\", tipo: \"Task\", limite: 5 });\nfor (const d of r.itens) atelier.anotar({ id: d.codigo, texto: \"revisado\" });\nreturn r.itens.map(d => `#${d.codigo} ${d.titulo}`);",
        "esquema" => "const e = atelier.esquema();\nif (!e.tipos.some(t => t.nome === \"Fatia\")) atelier.criar_tipo({ nome: \"Fatia\", icone: \"🍰\" });\natelier.criar_propriedade({ nome: \"Capacidade\", especie: \"relacao\", inverso: \"Fatias\", um_so: true, tipos: [\"Fatia\"] });\nreturn atelier.esquema().tipos.map(t => t.nome);",
        "visoes" => "const v = atelier.visoes();\nreturn v.map(x => x.nome);",
        "checklists" => "const fmt = atelier.checklist({ acao: \"formato\" });\nconst ck = atelier.checklist({ acao: \"ler\", id: \"a3f9c21\" });\nreturn { fmt, ck };",
        "mapa" => "const arquivo = \"/caminho/absoluto/itens/a3f9c21-x/artefatos/mapa.map.json\";\natelier.mapa({ acao: \"aplicar\", arquivo, operacoes: [\n  { acao: \"adicionar_no\", no: { id: \"a\", type: \"text\", text: \"Início\" } },\n  { acao: \"adicionar_no\", no: { id: \"b\", type: \"text\", text: \"Fim\" } },\n  { acao: \"adicionar_seta\", seta: { fromNode: \"a\", toNode: \"b\" } },\n] });\nreturn atelier.mapa({ acao: \"ler\", arquivo });",
        "arquivos" => "const p = atelier.criar_pasta({ id: \"a3f9c21\" });\natelier.trazer_arquivos({ id: \"a3f9c21\", caminhos: [\"/home/eu/Downloads/planilha.xlsx\"] });\nreturn p;",
        "tela" => "atelier.tela({ acao: \"abrir\", codigo: \"a3f9c21\", painel: 1 });\nreturn atelier.tela({ acao: \"estado\" });",
        "workspaces" => "return atelier.workspaces().workspaces.filter(w => w.aberta);",
        "geral" => "return atelier.como_funciona({ assunto: \"pastas\" });",
        _ => "return atelier.esquema();",
    }
}

fn por_nome(nome: &str) -> Option<&'static Operacao> {
    OPERACOES.iter().find(|o| o.nome == nome)
}

/// Os nomes das 39 operações (a allowlist do sandbox).
pub(crate) fn nomes() -> Vec<&'static str> {
    OPERACOES.iter().map(|o| o.nome).collect()
}

/// `api_doc({ topico? })`. `ferramentas` é o `tools/list` clássico (de onde saem descrição e schema completos).
pub(crate) fn api_doc(topico: Option<&str>, ferramentas: &Value) -> Result<Value, String> {
    let t = topico.map(|t| t.trim().trim_start_matches("atelier.").trim().to_lowercase()).unwrap_or_default();
    // sinônimos curtos para o tópico
    let t = match t.as_str() {
        "" | "tudo" | "todos" | "indice" | "índice" => String::new(),
        "documento" | "docs" => "documentos".into(),
        "visao" | "visão" | "visões" => "visoes".into(),
        "mapas" => "mapa".into(),
        "arquivo" | "pastas" => "arquivos".into(),
        "workspace" => "workspaces".into(),
        "tipos" | "propriedades" => "esquema".into(),
        outro => outro.to_string(),
    };
    if t.is_empty() {
        let mut topicos = serde_json::Map::new();
        for top in TOPICOS {
            let l: Vec<&str> = OPERACOES.iter().filter(|o| o.topico == *top).map(|o| o.assinatura).collect();
            topicos.insert((*top).to_string(), json!(l));
        }
        return Ok(json!({
            "regras": REGRAS,
            "tipos": TIPOS,
            "topicos": topicos,
            "total": OPERACOES.len(),
            "segredos": NOTA_SEGREDOS,
            "dica": "api_doc com topico (ex.: \"esquema\") traz descrições e um exemplo; com o nome de uma função (ex.: \"criar_propriedade\"), o schema completo dela.",
        }));
    }
    if matches!(t.as_str(), "segredo" | "segredos" | "cofre") {
        return Ok(json!({ "nome": t, "nota": NOTA_SEGREDOS, "em_atelier": false }));
    }
    let tool = |nome: &str| ferramentas.as_array().into_iter().flatten().find(|x| x["name"] == nome).cloned().unwrap_or(Value::Null);
    if TOPICOS.contains(&t.as_str()) {
        let funcoes: Vec<Value> = OPERACOES
            .iter()
            .filter(|o| o.topico == t)
            .map(|o| json!({ "nome": o.nome, "assinatura": o.assinatura, "descricao": tool(o.nome)["description"] }))
            .collect();
        let mut r = json!({ "topico": t, "regras": REGRAS, "tipos": TIPOS, "funcoes": funcoes, "exemplo": exemplo(&t) });
        // `tela` e `mapa` são ao mesmo tempo tópico e função: o tópico já traz o schema completo dela
        if let Some(o) = por_nome(&t) {
            r["parametros"] = tool(o.nome)["inputSchema"].clone();
        }
        return Ok(r);
    }
    // função pelo nome (ex.: "checklist", a função do tópico "checklists")
    if let Some(o) = por_nome(&t) {
        let f = tool(o.nome);
        return Ok(json!({
            "nome": o.nome,
            "topico": o.topico,
            "assinatura": o.assinatura,
            "descricao": f["description"],
            "parametros": f["inputSchema"],
            "tipos": TIPOS,
            "exemplo": exemplo(o.topico),
        }));
    }
    Err(format!(
        "tópico desconhecido: \"{t}\". Tópicos: {}, ou tudo; ou o nome exato de uma função (ex.: criar_propriedade).",
        TOPICOS.join(", ")
    ))
}
