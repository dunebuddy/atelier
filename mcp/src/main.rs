//! atelier-mcp — servidor MCP (stdio, JSON-RPC por linha) do atelier.
//!
//! Fala direto com o banco do workspace aberto (o "ativo" do `~/atelier/config.toml`), então funciona com o app
//! aberto ou fechado. Reabre o workspace a cada chamada: se o Paulo trocar de workspace no app, o agente acompanha.
//! Vocabulário (v0.8.0): workspace é o contêiner de fora (banco/projeto); bancada é a mesa interna de abas.
//! Tipos e propriedades são tratados pelo **nome** (o agente não precisa saber ids).

// a lista de ferramentas é um json! grande demais para o limite padrão da macro
#![recursion_limit = "256"]

use atelier_core::{db, workspace as ws};
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use std::io::{BufRead, Write};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const VERSAO_PROTOCOLO: &str = "2025-06-18";

mod api_doc;
mod code_mode;
mod conversa;
mod guarda;

/// `atelier-mcp hook <trabalhando|esperando|terminou>`: o hook dos agentes (instalado em Integrações). Só age dentro
/// de um terminal do atelier (`ATELIER_SESSAO`); avisa a API e sai sempre com sucesso, rápido, para nunca travar o
/// agente (com o app fechado, não faz nada). Da entrada do agente só se olha o `notification_type` do "esperando";
/// nada dela é enviado.
fn hook(evento: &str) {
    let Some(sessao) = std::env::var("ATELIER_SESSAO").ok().and_then(|s| s.parse::<u64>().ok()) else { return };
    let estado = match evento {
        "trabalhando" | "esperando" | "terminou" => evento,
        _ => return,
    };
    // o Claude Code manda Notification de novo ~60 s depois ("idle_prompt", ainda parado): é a mesma espera (ou o
    // fim de turno, que o Stop já avisou), e virava um segundo toast
    if estado == "esperando" && tipo_da_notificacao().as_deref() == Some("idle_prompt") {
        return;
    }
    let corpo = json!({ "sessao": sessao, "estado": estado }).to_string();
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], atelier_core::api::porta())), std::time::Duration::from_millis(500)) else { return };
    s.set_write_timeout(Some(std::time::Duration::from_millis(500))).ok();
    s.set_read_timeout(Some(std::time::Duration::from_millis(1000))).ok();
    let req = format!("POST /api/agente/evento HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{corpo}", corpo.len());
    let _ = s.write_all(req.as_bytes());
    let mut lixo = [0u8; 256];
    let _ = std::io::Read::read(&mut s, &mut lixo);
}

/// O `notification_type` do JSON que o Claude Code manda pela entrada do hook (lê no máximo 64 KB).
fn tipo_da_notificacao() -> Option<String> {
    let mut texto = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(std::io::stdin(), 65_536), &mut texto).ok()?;
    let v: Value = serde_json::from_str(&texto).ok()?;
    v.get("notification_type")?.as_str().map(String::from)
}

fn main() {
    // antes de criar qualquer thread/Tokio: limita arenas do glibc para bibliotecas C (SQLite, transcribe.cpp)
    atelier_core::sistema::poupar_memoria();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("hook") {
        let evento = args.get(2).map(String::as_str).unwrap_or("");
        if evento == "pre-tool" {
            guarda::executar_hook(args.get(3).map(String::as_str));
            return;
        }
        // Antigravity: manda o JSON do evento pela entrada e espera JSON de volta (o Stop exige `decision`; qualquer
        // valor que não seja "continue" deixa o agente parar)
        let antigravity = args.get(3).map(String::as_str) == Some("antigravity");
        // o `PreInvocation` (evento `trabalhando`) também empurra de leve o orquestrador que acumulou execução direta:
        // a guarda lê a entrada do agente (e a esgota); `{}` em qualquer dúvida
        let mut resposta_antigravity = "{}".to_string();
        if antigravity {
            if evento == "trabalhando" {
                resposta_antigravity = guarda::avaliar_pre_invocation_antigravity();
            } else {
                let mut lixo = Vec::new();
                let _ = std::io::Read::read_to_end(&mut std::io::Read::take(std::io::stdin(), 4 << 20), &mut lixo);
            }
        }
        hook(evento);
        if antigravity {
            println!("{}", if evento == "terminou" { r#"{"decision":"stop"}"#.to_string() } else { resposta_antigravity });
        }
        return;
    }
    // o motor do ditado na placa de vídeo, num processo à parte (o app abre e fecha)
    if args.get(1).map(String::as_str) == Some("voz") {
        atelier_core::voz::servir(&args[2..]);
        return;
    }
    // o servidor de uma conversa do atelier (injetado pelo app na sessão ACP): só as ferramentas da conversa
    if args.get(1).map(String::as_str) == Some("conversa") {
        let id = args.get(2).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        conversa::servir(id);
        return;
    }
    let mut autor = String::from("Agente");
    // Code Mode (padrão) ou clássico: lido uma vez, na partida (`ATELIER_MCP_MODO`)
    let modo = modo_do_ambiente();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for linha in stdin.lock().lines() {
        let Ok(linha) = linha else { break };
        if linha.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&linha) {
            Ok(v) => v,
            Err(e) => {
                responder(&mut out, json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("JSON inválido: {e}")}}));
                continue;
            }
        };
        let id = msg.get("id").cloned();
        let metodo = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));

        // notificação (sem id): não responde
        let Some(id) = id else { continue };

        let resultado = processar(metodo, &params, modo, &mut autor);
        let resposta = match resultado {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        };
        responder(&mut out, resposta);
    }
}

/// Uma requisição JSON-RPC (com id) do servidor principal: `initialize`, `tools/list`, `tools/call`...
fn processar(metodo: &str, params: &Value, modo: Modo, autor: &mut String) -> Result<Value, (i64, String)> {
    match metodo {
        "initialize" => {
            *autor = nome_do_agente(params);
            let versao = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or(VERSAO_PROTOCOLO);
            Ok(json!({
                "protocolVersion": versao,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "atelier", "version": env!("CARGO_PKG_VERSION") },
                "instructions": instrucoes(modo),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": ferramentas_do_modo(modo) })),
        "tools/call" => {
            let nome = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            // nos dois modos qualquer ferramenta é aceita pelo nome (compatibilidade com clientes antigos que
            // chamam `buscar`, `tela`... direto, mesmo em Code Mode)
            Ok(match executar_ferramenta(nome, &args, autor) {
                Ok(v) => json!({ "content": [{ "type": "text", "text": texto(&v) }] }),
                Err(e) => json!({ "content": [{ "type": "text", "text": format!("Erro: {e}") }], "isError": true }),
            })
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        outro => Err((-32601, format!("método desconhecido: {outro}"))),
    }
}

fn responder(out: &mut impl Write, v: Value) {
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn texto(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Quem assina as notas: "Claude", "Codex"... a partir do clientInfo do agente.
fn nome_do_agente(params: &Value) -> String {
    let n = params.pointer("/clientInfo/name").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
    for (chave, nome) in [
        ("claude", "Claude"), ("codex", "Codex"), ("gemini", "Gemini"), ("antigravity", "Antigravity"),
        ("opencode", "OpenCode"), ("kiro", "Kiro"), ("copilot", "Copilot"), ("visual studio code", "Copilot"),
        ("cursor", "Cursor"), ("windsurf", "Windsurf"), ("zed", "Zed"), ("pi", "Pi"),
    ] {
        if n.contains(chave) {
            return nome.into();
        }
    }
    if n.is_empty() { "Agente".into() } else { n }
}

const INSTRUCOES: &str = "atelier é o sistema de gestão pessoal do usuário (frentes, tasks, dívidas, pendências, \
desejos, notas). Tudo é um documento com tipo e propriedades; tipos e propriedades são criados à vontade. \
Ligações entre documentos (pai, bloqueio...) não são fixas: são propriedades da espécie relacao, criadas pelo usuário. Antes de criar, \
use `buscar` para ver se já existe. Use `esquema` para conhecer os tipos, propriedades e opções. Registre o que \
acontece com `anotar` (vira a linha do tempo do documento). Os dados ficam no workspace aberto no app. \
Cada documento tem um código de 7 hexadecimais (ex.: #a3f9c21); use esse código para se referir a ele. \
PADRÃO DE PASTAS: nunca crie pasta de trabalho por conta própria. Quando o trabalho precisar de arquivos, peça ao \
atelier: `criar_pasta` (ou `criar_documento` com `criar_pasta: true`). Ele cria `itens/<código>-<título>/` dentro do \
workspace, com `insumos/` (o que entra), `artefatos/` (o que sai), `rascunho/` e um CLAUDE.md, e liga a pasta ao documento. \
Guarde os arquivos nessas subpastas e registre o andamento no documento com `anotar`, não em arquivos soltos. Arquivo \
de fora do workspace entra com `trazer_arquivos` (copia para insumos/, artefatos/ ou rascunho/ do documento). \
TELA: com o app aberto, `tela` mostra as coisas para o usuário (abrir documento, visão, pasta, arquivo; metade esquerda ou \
direita; bancadas; terminal; tema...); `tela` com acao \"estado\" diz o que está aberto agora. Vindo de um terminal do \
atelier, a tela abre na SUA bancada (não na que o usuário está vendo); `tela` nunca troca de workspace. ARQUIVOS: o atelier mostra dentro do app HTML, \
PDF, imagem (png, jpg, svg, gif, webp), markdown, texto/código, JSON, CSV, planilha (xlsx), Word (docx), vídeo e áudio: \
para mostrar um desses ao usuário use `tela` acao \"abrir\" com `arquivo` (caminho absoluto), NUNCA o navegador, `start`, \
`explorer` ou `Invoke-Item`. O que você gera (HTML, slides, relatório) abre SEMPRE no atelier, como `arquivo`. SITES \
também abrem dentro do atelier: `tela` acao \"abrir\" com `url` (http/https); a aba tem um botão para o usuário levar ao \
navegador do sistema quando ele quiser; nunca abra o navegador por conta própria. Se o arquivo já está aberto, a tela só traz a janela para a frente e recarrega: depois de \
mudar um HTML, peça abrir de novo para atualizar, sem medo de abas repetidas. \
COMENTÁRIOS: o usuário pode selecionar trechos de um arquivo aberto no atelier e comentar (como numa revisão). Quando ele \
disser que comentou/respondeu lá: `comentarios` ler, ajuste o arquivo, `comentarios` resolver cada um com uma resposta \
curta, e abra o arquivo de novo. MANUAL: `como_funciona` com um assunto (tela, arquivos, sites, pastas, checklist, cofre, \
comentarios...) traz o detalhe; consulte antes de improvisar. \
QUANDO NÃO DER: se o usuário pedir algo que estas ferramentas não fazem, NÃO improvise por fora (arquivos, comandos, \
banco): chame `nao_consigo` com o pedido e o que faltou, e diga a ele que ficou anotado. Antes, confira se a tela já faz (ver e copiar segredo no Cofre, por exemplo, já existe): `nao_consigo` é para o que falta mesmo. CHECKLIST: roteiro de execução com muitos passos (sessão, implantação, migração) não vira um monte de documentos nem um app HTML: é um arquivo <nome>.checklist.json na pasta do documento, que o atelier mostra como checklist e onde grava o progresso; leia o formato com `checklist` acao \"formato\" antes de criar. MAPA: quadro livre de nós e setas (personagens e cenas, módulos, fluxos, ideias ligadas) é um arquivo <nome>.map.json na pasta do documento, que o atelier mostra como mapa; leia o formato com `mapa` acao \"formato\" e mude SEMPRE por ações pontuais (adicionar_no, editar_seta...), nunca reescrevendo o arquivo, porque o usuário também mexe nele na tela. LINKS: para o usuário abrir um documento com um clique (de fora do atelier, numa mensagem), escreva atelier://doc/<código> (também atelier://visao/<nome> e atelier://workspace/<nome>; o antigo atelier://bancada/<nome> continua abrindo workspace; arquivo da pasta de um documento: atelier://doc/<código>/<caminho>). SEGREDOS: senha, secret, token ou chave que o usuário passar NUNCA fica em texto (documento, nota, checklist, arquivo): guarde no cofre com `segredo` acao \"guardar\" (ligado ao documento) e cite pelo nome; num checklist, o valor fica `cofre:<uuid>` (portável entre máquinas; `cofre:<id>` legado continua aceito). Para usar um valor, `segredo` acao \"ler\" (aceita uuid, `cofre:<uuid>`, id, nome ou chave; o usuário permite na tela); use só no comando, sem repetir na conversa. `segredos` lista sem os valores (com `uuid` e `id`). WORKSPACE E BANCADA: workspace é o contêiner de fora (banco/projeto: `workspaces`, `trocar_workspace`, `criar_workspace`); bancada é a mesa interna de abas de um documento ou do workspace (`tela` com acao \"bancada\"). Você trabalha no workspace em que nasceu (o do terminal do atelier, ou o da pasta onde está); `trocar_workspace` só pede, o usuário aceita na tela. \
Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos.";

/// Como o servidor se apresenta: Code Mode (4 ferramentas: `api_doc`, `executar`, `segredo`, `segredos`) ou o
/// clássico (todas as ferramentas direto no `tools/list`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Modo {
    Classico,
    Code,
}

/// `ATELIER_MCP_MODO`: "classico" (ou "clássico", "classic", "0", "false") liga o modo clássico; omitido ou qualquer
/// outro valor é Code Mode.
pub(crate) fn modo_de(valor: Option<&str>) -> Modo {
    match valor.map(|v| v.trim().to_lowercase()).as_deref() {
        Some("classico" | "clássico" | "classic" | "0" | "false") => Modo::Classico,
        _ => Modo::Code,
    }
}

/// Resolve o modo: a env `ATELIER_MCP_MODO` (definida e não vazia) manda; ausente, vale a preferência das
/// Configurações (`config.toml`), lida só nesse caso — o Codex não repassa env customizada ao processo.
pub(crate) fn resolver_modo(env: Option<&str>, da_config: impl FnOnce() -> &'static str) -> Modo {
    match env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => modo_de(Some(v)),
        None => modo_de(Some(da_config())),
    }
}

fn modo_do_ambiente() -> Modo {
    let env = std::env::var("ATELIER_MCP_MODO").ok();
    resolver_modo(env.as_deref(), || atelier_core::workspace::carregar().preferencias.modo_mcp())
}

/// As instruções do `initialize` para o modo.
fn instrucoes(modo: Modo) -> &'static str {
    match modo {
        Modo::Classico => INSTRUCOES,
        Modo::Code => INSTRUCOES_CODE,
    }
}

const INSTRUCOES_CODE: &str = "atelier é o sistema de gestão pessoal do usuário: tudo é um documento com tipo e \
propriedades (pelo NOME), com código de 7 hexadecimais (#a3f9c21). CODE MODE: as operações do workspace rodam num script \
JavaScript em `executar`, pelo objeto `atelier` (ex.: `const r = atelier.buscar({ texto: \"x\" }); return r.itens;`), \
várias de uma vez, com try/catch; a descrição de `executar` traz as mais usadas e `api_doc` (por tópico ou nome) documenta \
as outras (esquema, visões, checklist, mapa, arquivos, tela, workspaces). Antes de criar, busque; registre o andamento \
com `atelier.anotar`; pasta de trabalho só pelo atelier (`criar_pasta`); arquivos e sites abrem SEMPRE no atelier \
(`tela` abrir), nunca no navegador; o que as ferramentas não fazem vai para `nao_consigo`. Detalhes: \
`atelier.como_funciona({ assunto })`. SEGREDOS: senha, token ou chave NUNCA ficam em texto (documento, nota, checklist, \
arquivo, script): guarde no cofre com a ferramenta `segredo` acao \"guardar\" e cite pelo nome; para usar, `segredo` acao \
\"ler\" (o usuário permite na tela), só no comando, sem repetir na conversa; `segredos` lista sem valores. Segredos são \
ferramentas MCP diretas, fora do sandbox: não existem em `atelier`. WORKSPACE E BANCADA: workspace é o contêiner de fora \
(banco/projeto: `workspaces`, `trocar_workspace`, `criar_workspace`); bancada é a mesa interna de abas de um documento ou \
do workspace (`tela` com acao \"bancada\"). Você trabalha no workspace em que nasceu. \
Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram \
invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos.";

/// O `tools/list` do modo. Em Code Mode, `segredo` e `segredos` saem com o schema clássico, sem mudar nada.
pub(crate) fn ferramentas_do_modo(modo: Modo) -> Value {
    let todas = ferramentas();
    if modo == Modo::Classico {
        return todas;
    }
    let pega = |nome: &str| todas.as_array().into_iter().flatten().find(|t| t["name"] == nome).cloned().unwrap_or(Value::Null);
    json!([
        {
            "name": "api_doc",
            "description": "Assinaturas TypeScript das operações de `atelier` usadas em `executar`. topico: documentos, esquema, visoes, checklists, mapa, arquivos, tela, workspaces, geral, tudo (padrão) ou o nome de uma função (ex.: criar_propriedade).",
            "inputSchema": { "type": "object", "properties": { "topico": { "type": "string" } } }
        },
        {
            "name": "executar",
            "description": "Roda JavaScript (ES2023, QuickJS; sem rede nem disco) com o objeto `atelier`: `atelier.<nome>(args)` é síncrona, devolve o JSON da ferramenta ou lança Error (try/catch). Termine com `return`. Devolve {resultado, operacoes, log, ms}. Mais usadas: buscar({texto?, tipo?, filtros?, limite?}) · ler_documento({id}) · criar_documento({titulo, tipo?, corpo?, propriedades?}) · atualizar_documento({id, titulo?, corpo?, propriedades?}) · relacionar({id, para, propriedade}) · anotar({id, texto}) · consultar({sql}) · checklist({acao, id?, arquivo?}). Outras: `api_doc`. Teto: 5 s, 32 MiB, 200 operações.",
            "inputSchema": { "type": "object", "properties": { "codigo": { "type": "string", "description": "corpo de função JS; use return" } }, "required": ["codigo"] }
        },
        pega("segredo"),
        pega("segredos"),
    ])
}

/// Executa uma ferramenta pelo nome, em qualquer modo: `api_doc` e `executar` (Code Mode) ou qualquer uma das
/// clássicas (`chamar`).
pub(crate) fn executar_ferramenta(nome: &str, a: &Value, autor: &str) -> Result<Value, String> {
    match nome {
        "api_doc" => api_doc::api_doc(s(a, "topico"), &ferramentas()),
        "executar" => {
            let codigo = s(a, "codigo").filter(|c| !c.trim().is_empty()).ok_or("mande codigo: o corpo do script JavaScript (termine com return)")?;
            code_mode::executar(codigo, &api_doc::nomes(), despachante(autor), code_mode::Limites::default())
        }
        outro => chamar(outro, a, autor),
    }
}

/// O dispatcher que o sandbox usa para cada `atelier.<nome>(args)`: a mesma `chamar` das ferramentas clássicas.
pub(crate) fn despachante(autor: &str) -> code_mode::Despachar {
    let autor = autor.to_string();
    std::sync::Arc::new(move |nome: &str, a: &Value| chamar(nome, a, &autor))
}

fn ferramentas() -> Value {
    #[allow(non_snake_case)]
    let ID = json!({ "type": ["string", "integer"], "description": "código do documento, sempre como texto, ex.: \"a3f9c21\" ou \"5585351\" (aparece como #a3f9c21)" });
    let props = json!({
        "type": "object",
        "description": "Propriedades pelo NOME, ex.: {\"Status\": \"Em andamento\", \"Frente\": \"F2\", \"Tags\": [\"aws\"]}. Valor null apaga. Opção nova de seleção é criada sozinha; de status, não (use as opções do `esquema`, ou criar_opcoes: true se o usuário pediu uma nova).",
        "additionalProperties": true
    });
    json!([
        {
            "name": "esquema",
            "description": "Mostra o workspace aberto, os tipos (com suas propriedades e opções de status), todas as propriedades e os modelos. Chame antes de criar ou filtrar. Em cada propriedade, `concluidos` lista as opções que contam como concluído (o nome da opção é só o que está em `opcoes`).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "buscar",
            "description": "Busca documentos por texto (título e corpo), tipo e propriedades. Por padrão esconde os documentos concluídos (em status que conta como concluído).",
            "inputSchema": { "type": "object", "properties": {
                "texto": { "type": "string" },
                "tipo": { "type": "string", "description": "nome do tipo, ex.: Dívida" },
                "filtros": { "type": "object", "description": "propriedade → valor, ex.: {\"Frente\": \"F2\"}", "additionalProperties": true },
                "livres": { "type": "array", "items": { "type": "string" }, "description": "relações em que tudo o que está ligado já foi concluído (ou nada): [\"Bloqueado por\"] = o que pode andar agora" },
                "incluir_concluidos": { "type": "boolean" },
                "limite": { "type": "integer", "description": "padrão 50" }
            } }
        },
        {
            "name": "ler_documento",
            "description": "Lê um documento inteiro: propriedades, corpo em markdown, pasta e linha do tempo. so_notas: true deixa na linha do tempo só o que alguém escreveu (sem as mudanças automáticas).",
            "inputSchema": { "type": "object", "properties": { "id": ID, "so_notas": { "type": "boolean" } }, "required": ["id"] }
        },
        {
            "name": "criar_documento",
            "description": "Cria um documento. Sem `modelo`, usa o modelo padrão do tipo (que já traz propriedades e texto). Passe `modelo: \"\"` para criar em branco.",
            "inputSchema": { "type": "object", "properties": {
                "titulo": { "type": "string" },
                "tipo": { "type": "string" },
                "modelo": { "type": "string", "description": "nome do modelo do tipo" },
                "corpo": { "type": "string", "description": "markdown" },
                "propriedades": props,
                "criar_opcoes": { "type": "boolean", "description": "true = pode criar opção nova de status (só se o usuário pediu)" },
                "criar_pasta": { "type": "boolean", "description": "true = o atelier já cria a pasta de trabalho no padrão (preferível a passar `pasta`)" },
                "pasta": { "type": "string", "description": "só para ligar uma pasta que JÁ existe fora do padrão" }
            }, "required": ["titulo"] }
        },
        {
            "name": "atualizar_documento",
            "description": "Atualiza só o que vier: título, tipo (o documento pode mudar de tipo sem perder valores), corpo (substitui o markdown inteiro), propriedades, pasta, favorito (a estrela: campo fixo de todo documento; marcar não conta como mudança). Mudança de status ou tipo vai sozinha para a linha do tempo.",
            "inputSchema": { "type": "object", "properties": {
                "id": ID,
                "titulo": { "type": "string" },
                "tipo": { "type": "string" },
                "corpo": { "type": "string" },
                "propriedades": props,
                "criar_opcoes": { "type": "boolean", "description": "true = pode criar opção nova de status (só se o usuário pediu)" },
                "pasta": { "type": ["string", "null"] },
                "favorito": { "type": "boolean" }
            }, "required": ["id"] }
        },
        {
            "name": "editar_trecho",
            "description": "Troca só um pedaço do corpo (markdown) de um documento, sem reenviar o texto inteiro: `de` é o trecho exato que existe hoje, `para` o texto novo. Falha se `de` não estiver no texto (ele pode ter mudado: leia de novo) ou se aparecer mais de uma vez (mande um pedaço maior, ou todas: true). Para várias trocas de uma vez, `trocas: [{de, para, todas?}]`: ou entram todas, ou nenhuma. A linha do tempo registra o que mudou. Prefira esta a atualizar_documento com corpo para mudanças pequenas (marcar um passo, corrigir uma linha).",
            "inputSchema": { "type": "object", "properties": {
                "id": ID,
                "de": { "type": "string" },
                "para": { "type": "string" },
                "todas": { "type": "boolean" },
                "trocas": { "type": "array", "items": { "type": "object", "properties": {
                    "de": { "type": "string" }, "para": { "type": "string" }, "todas": { "type": "boolean" }
                }, "required": ["de", "para"] } }
            }, "required": ["id"] }
        },
        {
            "name": "em_lote",
            "description": "Várias chamadas numa só (criar vários documentos, marcar vários passos...): `operacoes: [{ferramenta, argumentos}]`, com as ferramentas de escrever documentos (criar_documento, atualizar_documento, editar_trecho, anotar, relacionar). Roda em ordem e para na primeira que falhar; a resposta diz o resultado de cada uma e onde parou (as anteriores ficam feitas).",
            "inputSchema": { "type": "object", "properties": {
                "operacoes": { "type": "array", "items": { "type": "object", "properties": {
                    "ferramenta": { "type": "string", "enum": ["criar_documento", "atualizar_documento", "editar_trecho", "anotar", "relacionar"] },
                    "argumentos": { "type": "object" }
                }, "required": ["ferramenta", "argumentos"] } }
            }, "required": ["operacoes"] }
        },
        {
            "name": "consultar",
            "description": "Roda um SQL só de leitura no workspace (SQLite). Use a tabela `documentos`: uma linha por documento, com codigo, titulo, tipo, corpo, criado_em, atualizado_em e uma coluna por propriedade, pelo nome entre aspas duplas (ex.: SELECT codigo, titulo, \"Status\" FROM documentos WHERE tipo = 'Task' AND \"Status\" <> 'Feito'). Relação vem como lista JSON de códigos. Devolve colunas e até 1000 linhas. `nome` roda uma consulta salva; `salvar_como` guarda esta com um nome (aparece em Consultas no app; com a coluna codigo, vira visão).",
            "inputSchema": { "type": "object", "properties": {
                "sql": { "type": "string" },
                "nome": { "type": "string", "description": "nome de uma consulta salva para rodar" },
                "salvar_como": { "type": "string" }
            } }
        },
        {
            "name": "consultas",
            "description": "Lista as consultas salvas do workspace (nome e SQL).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "anotar",
            "description": "Acrescenta uma nota datada na linha do tempo do documento (acompanhamento, decisão, o que foi feito).",
            "inputSchema": { "type": "object", "properties": {
                "id": ID, "texto": { "type": "string" }
            }, "required": ["id", "texto"] }
        },
        {
            "name": "relacionar",
            "description": "Liga o documento `id` ao documento `para` numa propriedade de RELAÇÃO (espécie relacao, criada pelo usuário; veja em esquema quais existem, ex.: \"Pai\", \"Bloqueado por\"). O valor fica no documento `id`; do lado do `para` aparece pelo nome inverso da propriedade. remover: true desliga. Também dá para mandar a lista inteira em atualizar_item: {\"Bloqueado por\": [\"#a3f9c21\"]}. Para só citar um documento no texto ou numa nota, escreva o código com # (ex.: #a3f9c21): vira link e aparece em \"mencionado em\".",
            "inputSchema": { "type": "object", "properties": {
                "id": ID, "para": ID,
                "propriedade": { "type": "string", "description": "nome da propriedade de relação" },
                "remover": { "type": "boolean" }
            }, "required": ["id", "para", "propriedade"] }
        },
        {
            "name": "tela",
            "description": "Mexe na tela do app atelier (precisa estar aberto). O painel de trabalho tem um ou mais painéis (grupos de janelas) arrumados em colunas e linhas (o usuário arrasta as abas para as bordas e cria quantos quiser), numerados 0, 1, 2... na ordem de leitura (de cima para baixo, da esquerda para a direita); cada um com janelas em abas, tile ou fita; cada documento tem uma bancada (um painel só dele) e o workspace tem a sua. `tela` age só nas bancadas: nunca troca de workspace (para isso, `trocar_workspace`). Ações: abrir (codigo = documento; visao = nome; lista = lista temporária, sem salvar; tipo = configuração do tipo; pasta = código do documento, abre a árvore da pasta dele; arquivo = caminho absoluto; url = site http/https, numa aba do atelier; lixeira: true) · bancada (codigo = do documento; sem codigo = a do workspace) · fechar_bancada · renomear_bancada (codigo = a do documento, sem codigo = a do workspace; nome; nome vazio volta ao título do documento; a bancada já acompanha sozinha o título do documento) · visao_geral (mostra todas as bancadas) · dividir (com um painel só, cria outro à direita; com os outros escondidos, mostra) · esconder_direita / mostrar_direita (todos os painéis menos o 0 somem da tela sem fechar nada, como o Ctrl+barra invertida do Paulo) · juntar (passa as janelas de todos os painéis para o 0; só se ele pedir) · modo (modo: abas|tile|fita) · fechar (janela: id do estado|atual|todas|parte do título; janela fixada nunca fecha por aqui) · fixar / desafixar (janela: id do estado|atual; fixada = alfinete: nada troca o que ela mostra, o que se abre nela vai para uma janela nova, e só o Paulo fecha) · expandir (janela: id|atual; liga/desliga: ela fica com 85% do painel e o resto à vista) · focar (janela: id do estado, ou painel) · terminal (codigo = na pasta do documento; raiz: true = abre o terminal na pasta raiz do workspace, em vez da pasta do documento; programa = id do agente, ex.: claude-code; shell = pwsh|cmd|wsl...) · explorador_sistema (abre a pasta no Explorer: codigo ou o workspace; app = claude|codex|deepseek|cursor|goose|opencode abre esse agente com janela própria na pasta, em vez do Explorer) · barra_lateral (mostrar) · tema (tema) · zoom (80-160) · configuracoes (secao: aparencia, workspaces, integracoes, editor, atalhos, automacao, workspace, tipos; os nomes antigos bancadas e bancada ainda valem) · busca (texto: abre a busca rápida) · recarregar (depois de mudar coisas) · filtrar (texto, na visão aberta) · destacar (codigo) · estado (o que está aberto agora: a «Aba atual», que é a que o usuário está vendo, para «esse aqui»; os painéis numerados 0, 1, 2..., onde cada um fica e cada janela com id, posição e o que mostra; e o zoom atual). Em abrir e terminal, painel: 0, 1, 2... (ou lado: esquerda|direita = 0|1) escolhe o painel (pedir um número que não existe cria um painel novo à direita) e ao_lado: true abre numa janela nova. Para trocar uma janela por outra no mesmo lugar: leia o estado, feche pelo id e abra no mesmo painel.",
            "inputSchema": { "type": "object", "properties": {
                "acao": { "type": "string", "enum": ["abrir", "bancada", "fechar_bancada", "renomear_bancada", "visao_geral", "dividir", "esconder_direita", "mostrar_direita", "juntar", "modo", "fechar", "fixar", "desafixar", "expandir", "focar", "terminal", "explorador_sistema", "barra_lateral", "tema", "zoom", "configuracoes", "busca", "recarregar", "filtrar", "destacar", "estado"] },
                "codigo": { "type": "string", "description": "código do documento" },
                "visao": { "type": "string" },
                "tipo": { "type": "string" },
                "pasta": { "type": "string", "description": "abrir: código do documento cuja pasta abre em árvore" },
                "arquivo": { "type": "string", "description": "abrir: caminho absoluto de um arquivo" },
                "url": { "type": "string", "description": "abrir: um site (http/https), numa aba do atelier" },
                "lixeira": { "type": "boolean" },
                "nome": { "type": "string", "description": "renomear_bancada: o nome novo (vazio = volta ao do documento)" },
                "lista": { "type": "object", "additionalProperties": true, "description": "abrir: uma lista TEMPORÁRIA, que não fica salva em lugar nenhum (o jeito certo de mostrar algo ao usuário, ex.: os filhos de um documento). Os mesmos campos de criar_visao: nome (título da janela), layout, tipos, filtros ({\"Pai\": [\"#abc1234\"]}), ordenar, colunas..." },
                "lado": { "type": "string", "enum": ["esquerda", "direita"] },
                "painel": { "type": "integer", "description": "abrir, terminal, focar, fechar, modo: o painel pelo número que o estado mostra (0, 1, 2...); vale mais que lado" },
                "app": { "type": "string", "enum": ["claude", "codex", "deepseek", "cursor", "goose", "opencode"] },
                "ao_lado": { "type": "boolean" },
                "modo": { "type": "string", "enum": ["abas", "tile", "fita"] },
                "janela": { "type": "string", "description": "fechar: o id da janela (do estado), atual, todas ou parte do título; focar: o id da janela" },
                "raiz": { "type": "boolean", "description": "terminal: abre o terminal na pasta raiz do workspace, em vez da pasta do documento" },
                "programa": { "type": "string", "description": "terminal: id do agente (claude-code, codex...)" },
                "shell": { "type": "string" },
                "mostrar": { "type": "boolean" },
                "tema": { "type": "string" },
                "zoom": { "type": "integer" },
                "secao": { "type": "string" },
                "texto": { "type": "string" }
            }, "required": ["acao"] }
        },
        {
            "name": "workspaces",
            "description": "Lista os workspaces (cada um é uma base separada: trabalho, um projeto, uma campanha de RPG...) e diz qual está aberto.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "trocar_workspace",
            "description": "Abre outro workspace (pelo nome, sem diferenciar maiúsculas; serve parte do nome). Com o app aberto, a tela pergunta ao usuário e só troca se ele aceitar. Este agente continua no workspace em que nasceu.",
            "inputSchema": { "type": "object", "properties": { "nome": { "type": "string" } }, "required": ["nome"] }
        },
        {
            "name": "visoes",
            "description": "Lista as visões do workspace aberto (o menu da esquerda): nome, layout, filtro (com nomes de tipos e propriedades).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "criar_visao",
            "description": "Cria uma visão: uma lista SALVA, que fica para sempre no menu da esquerda. Só crie quando o usuário pedir uma visão nova; para mostrar uma lista a ele (filhos, passos, uma busca), use tela abrir com lista, que é temporária. Campos: nome, layout (tabela, lista, kanban, linha), tipos (nomes), filtros (propriedade → valores aceitos; numa relação, o código do documento: {\"Pai\": [\"#abc1234\"]} = filhos dele), livres (relações em que tudo o que está ligado já foi concluído, ou não há nada: livres [\"Bloqueado por\"] = pode andar agora), sem_tipo (só documentos sem tipo), texto, agrupar_por (kanban: nome da propriedade), grupo (pasta no menu), icone (emoji), ordenar ({propriedade, crescente}; null volta à ordem padrão), colunas (nomes das propriedades na ordem em que aparecem na tabela; [] volta ao padrão), secoes (blocos um embaixo do outro na tabela/lista, cada um {titulo, tipos?, filtros?, sem_tipo? (como os da visão, por cima do filtro dela), favoritos?: true, recentes_dias?: N, abertos?: true, limite?: N (padrão 10, 0 = todos)}; a visão nasce sem seções; só crie se o usuário pedir; [] volta a uma lista só), larguras (coluna → px; Título, Tipo e Atualizado também; {} volta ao automático).",
            "inputSchema": { "type": "object", "properties": {
                "nome": { "type": "string" },
                "layout": { "type": "string", "enum": ["tabela", "lista", "kanban", "linha"] },
                "tipos": { "type": "array", "items": { "type": "string" } },
                "filtros": { "type": "object", "additionalProperties": true },
                "livres": { "type": "array", "items": { "type": "string" } },
                "sem_tipo": { "type": "boolean" },
                "texto": { "type": "string" },
                "agrupar_por": { "type": "string" }, "secoes": { "type": "array", "items": { "type": "object", "additionalProperties": true } },
                "grupo": { "type": "string" },
                "icone": { "type": "string" },
                "ordenar": { "type": ["object", "null"], "properties": { "propriedade": { "type": "string" }, "crescente": { "type": "boolean" } } },
                "colunas": { "type": "array", "items": { "type": "string" } },
                "larguras": { "type": "object", "additionalProperties": { "type": "number" } }
            }, "required": ["nome"] }
        },
        {
            "name": "atualizar_visao",
            "description": "Muda uma visão (pelo nome): os mesmos campos de criar_visao, mais novo_nome. O filtro vindo substitui o antigo; agrupar_por, ordenar, colunas e larguras mudam só o que vier. A visão Todos os documentos não aceita filtro.",
            "inputSchema": { "type": "object", "properties": {
                "nome": { "type": "string" }, "novo_nome": { "type": "string" },
                "layout": { "type": "string", "enum": ["tabela", "lista", "kanban", "linha"] },
                "tipos": { "type": "array", "items": { "type": "string" } },
                "filtros": { "type": "object", "additionalProperties": true },
                "livres": { "type": "array", "items": { "type": "string" } },
                "sem_tipo": { "type": "boolean" }, "texto": { "type": "string" },
                "agrupar_por": { "type": "string" }, "secoes": { "type": "array", "items": { "type": "object", "additionalProperties": true } }, "grupo": { "type": "string" }, "icone": { "type": "string" },
                "ordenar": { "type": ["object", "null"], "properties": { "propriedade": { "type": "string" }, "crescente": { "type": "boolean" } } },
                "colunas": { "type": "array", "items": { "type": "string" } },
                "larguras": { "type": "object", "additionalProperties": { "type": "number" } }
            }, "required": ["nome"] }
        },
        {
            "name": "apagar_visao",
            "description": "Tira uma visão do menu (os documentos não são tocados). Confirme com o usuário antes.",
            "inputSchema": { "type": "object", "properties": { "nome": { "type": "string" } }, "required": ["nome"] }
        },
        {
            "name": "apagar_documento",
            "description": "Move o documento para a lixeira (dá para restaurar). Confirme com o usuário antes.",
            "inputSchema": { "type": "object", "properties": { "id": ID }, "required": ["id"] }
        },
        {
            "name": "restaurar_documento",
            "description": "Tira o documento da lixeira.",
            "inputSchema": { "type": "object", "properties": { "id": ID }, "required": ["id"] }
        },
        {
            "name": "checklist",
            "description": "Checklist do atelier: arquivo <nome>.checklist.json na pasta do documento, que a tela mostra como checklist e onde ela grava o progresso. Use para roteiros de execução (muitos passos curtos); etapa com vida própria é documento. Ações: formato (o formato do arquivo, com exemplo: LEIA ANTES de criar um) · ler (com id = código do documento: o resumo dos checklists da pasta dele; com arquivo: só aquele) · marcar (arquivo, passo = id do passo, feito true/false, pulado, obs) · valor (arquivo, chave, valor: muda um valor do checklist, que aparece em todo lugar onde o texto usa {{chave}}, e registra no histórico). Para criar, escreva o arquivo (de costume em artefatos/) e mostre com `tela` abrir arquivo.",
            "inputSchema": { "type": "object", "properties": {
                "acao": { "type": "string", "enum": ["formato", "ler", "marcar", "valor"] },
                "chave": { "type": "string", "description": "valor: a chave do campo (a de {{chave}})" },
                "valor": { "type": "string", "description": "valor: o novo valor" },
                "id": ID,
                "arquivo": { "type": "string", "description": "caminho absoluto do .checklist.json" },
                "passo": { "type": "string", "description": "marcar: o id do passo" },
                "feito": { "type": "boolean", "description": "marcar: true marca, false desmarca (padrão true)" },
                "pulado": { "type": "boolean", "description": "marcar: feito como \"não se aplica\"" },
                "obs": { "type": "string", "description": "marcar: observação do passo (vazio apaga)" }
            }, "required": ["acao"] }
        },
        {
            "name": "mapa",
            "description": "Mapa do atelier: arquivo <nome>.map.json na pasta do documento, um quadro livre de nós (texto, grupo, arquivo, documento, link, forma/shape) ligados por setas, que a tela mostra e que o usuário também edita. Use quando a relação entre as coisas importa. NUNCA reescreva o arquivo de memória: use as ações abaixo, que leem o disco na hora, mudam só o pedido e gravam com segurança. Ações: formato (o formato do arquivo, com exemplo: LEIA ANTES de criar um) · ler (com id = código do documento: o resumo dos mapas da pasta dele; com arquivo: o mapa inteiro, nodes e edges com os ids, mais as contagens) · criar (arquivo, titulo, nos, setas, sobrescrever) · adicionar_no (arquivo, no; sem x/y ele acha um lugar livre) · editar_no (arquivo, no_id, no = só os campos a mudar; null limpa um opcional) · remover_no (arquivo, no_id; as setas ligadas saem junto) · adicionar_seta (arquivo, seta) · editar_seta (arquivo, seta_id, seta) · remover_seta (arquivo, seta_id) · aplicar (arquivo, operacoes: LOTE atômico de ações, lido e gravado uma vez só, tudo-ou-nada; use sempre que for adicionar ou alterar vários nós e setas, com id explícito nos nós novos para as setas do mesmo lote os referenciarem) · importar_canvas (arquivo = .canvas do Obsidian, destino opcional) · exportar_canvas (arquivo = .map.json, destino opcional, sobrescrever; gera JSON Canvas puro e recusa um .canvas já existente sem sobrescrever: true). Nó shape (rect, rounded, ellipse, diamond, plain; fill soft, solid, none) = caixas de diagrama/fluxo editáveis, com text, group e setas. SVG, ícone ou imagem no mapa: crie o .svg/.png/.jpg/.webp na pasta do documento (ex.: insumos/diagrama.svg) e use adicionar_no com type file e file = caminho relativo (a tela mostra ao vivo). Depois, mostre com `tela` abrir arquivo.",
            "inputSchema": { "type": "object", "properties": {
                "acao": { "type": "string", "enum": ["formato", "ler", "criar", "adicionar_no", "editar_no", "remover_no", "adicionar_seta", "editar_seta", "remover_seta", "aplicar", "importar_canvas", "exportar_canvas"] },
                "id": ID,
                "arquivo": { "type": "string", "description": "caminho absoluto do .map.json (importar_canvas: do .canvas)" },
                "titulo": { "type": "string", "description": "criar: título do mapa (opcional)" },
                "no": { "type": "object", "description": "adicionar_no: o nó (type text|group|file|doc|link|shape, id opcional, x, y, width, height, color, e text / label / file / subpath / doc / url / shape / fill conforme o tipo). editar_no: só os campos a mudar" },
                "seta": { "type": "object", "description": "adicionar_seta: a seta (fromNode e toNode obrigatórios; id, fromSide, toSide, fromEnd, toEnd, color, label, style, width, curve opcionais). editar_seta: só os campos a mudar" },
                "nos": { "type": "array", "items": { "type": "object" }, "description": "criar: os nós iniciais (mesmo formato de `no`)" },
                "setas": { "type": "array", "items": { "type": "object" }, "description": "criar: as setas iniciais (mesmo formato de `seta`; os nós têm de estar em `nos`)" },
                "no_id": { "type": "string", "description": "editar_no, remover_no: o id do nó" },
                "seta_id": { "type": "string", "description": "editar_seta, remover_seta: o id da seta" },
                "destino": { "type": "string", "description": "importar_canvas: o .map.json de saída; exportar_canvas: o .canvas de saída (padrão: mesmo nome, na mesma pasta)" },
                "operacoes": { "type": "array", "items": { "type": "object" }, "description": "aplicar: lista de operações atômicas ({ acao, no, no_id, seta, seta_id }) executadas numa única gravação" },
                "sobrescrever": { "type": "boolean", "description": "criar: troca o arquivo se já existir; exportar_canvas: substitui o .canvas existente (padrão false)" }
            }, "required": ["acao"] }
        },
        {
            "name": "comentarios",
            "description": "Comentários do usuário num arquivo (markdown, texto, HTML), feitos selecionando um trecho no atelier, como numa revisão. Quando ele disser que comentou: ler, ajustar o arquivo, resolver cada um com uma resposta curta e abrir o arquivo de novo com `tela`. Ações: ler (arquivo; ou pasta / id do documento = todos os arquivos com comentário aberto ali dentro; `todos`: true traz também os resolvidos) · resolver (arquivo, id do comentário, resposta: o que você fez) · responder (arquivo, id, resposta: responde sem resolver, ex.: uma dúvida de volta) · reabrir (arquivo, id).",
            "inputSchema": { "type": "object", "properties": {
                "acao": { "type": "string", "enum": ["ler", "resolver", "responder", "reabrir"] },
                "arquivo": { "type": "string", "description": "caminho absoluto do arquivo comentado (não o .comentarios.json)" },
                "pasta": { "type": "string", "description": "ler: pasta onde procurar arquivos com comentários abertos" },
                "id": { "description": "ler: o código do documento (procura na pasta dele); resolver/responder/reabrir: o número do comentário" },
                "resposta": { "type": "string" },
                "todos": { "type": "boolean" }
            }, "required": ["acao"] }
        },
        {
            "name": "como_funciona",
            "description": "Manual do atelier para o agente: como fazer cada coisa direito. Assuntos: tela, arquivos, sites, pastas, checklist, mapa, cofre, comentarios, relacoes, bancada (e workspace, que explica o vocabulário novo). Sem assunto, a lista. Consulte antes de improvisar.",
            "inputSchema": { "type": "object", "properties": {
                "assunto": { "type": "string" }
            } }
        },
        {
            "name": "espaco_em_disco",
            "description": "Quanto ocupa no disco: com id (código do documento), a pasta da bancada dele e a dele somada à dos descendentes (Pai → Filhos, a árvore inteira); sem id, a pasta do workspace inteiro. Pasta dentro de outra não conta duas vezes.",
            "inputSchema": { "type": "object", "properties": { "id": ID } }
        },
        {
            "name": "buscar_aposentados",
            "description": "Procura um texto no conteúdo APOSENTADO (cold storage): quando o usuário arquiva uma bancada, a pasta do documento vira um zip em <workspace>/aposentados/<código>-<título>.zip e sai de itens/. Procura no nome dos arquivos e dentro dos arquivos de texto (até 5 MB), sem descompactar; devolve zip, código do documento, arquivo, linha e trecho. Para trabalhar de novo na pasta, o usuário reabre a bancada (descompacta de volta).",
            "inputSchema": { "type": "object", "properties": {
                "texto": { "type": "string", "description": "o que procurar (sem diferenciar maiúsculas)" },
                "limite": { "type": "integer", "description": "máximo de achados (padrão 100)" }
            }, "required": ["texto"] }
        },
        {
            "name": "segredos",
            "description": "Cofre de segredos do workspace (criptografado): lista os segredos SEM o valor (id, uuid, nome, descrição, chave, documento). Filtros: documento (código: só os dele; com descendentes: true, também os dos filhos, netos...) e busca (no nome, descrição ou chave). Para usar o valor, `segredo` ação ler.",
            "inputSchema": { "type": "object", "properties": {
                "documento": { "type": "string", "description": "código do documento" },
                "descendentes": { "type": "boolean", "description": "com documento: inclui os segredos dos descendentes (Pai → Filhos)" },
                "busca": { "type": "string" }
            } }
        },
        {
            "name": "segredo",
            "description": "Um segredo do cofre. ler (segredo = uuid, cofre:<uuid>, id legado, nome ou chave; motivo): pede o VALOR ao Paulo, que permite na tela (por alguns minutos ou só desta vez); ESPERA a resposta (até 2 min). Use o valor só no comando que precisa dele, sem repetir na conversa nem gravar em arquivo. guardar (nome, descricao, chave, valor, documento): põe um segredo novo no cofre (devolve id, uuid e referencia `cofre:<uuid>` portável entre máquinas); depois NÃO deixe o valor em texto em nenhum documento: cite o segredo pelo nome.",
            "inputSchema": { "type": "object", "properties": {
                "acao": { "type": "string", "enum": ["ler", "guardar"] },
                "segredo": { "type": "string", "description": "ler: uuid, cofre:<uuid>, id legado, nome ou chave" },
                "uuid": { "type": "string", "description": "ler: uuid do segredo (alternativa portável a segredo/id)" },
                "motivo": { "type": "string", "description": "ler: para que você precisa (aparece para o Paulo ao pedir)" },
                "nome": { "type": "string", "description": "guardar: nome descritivo (ex.: Secret do app da API, DEV)" },
                "descricao": { "type": "string" },
                "chave": { "type": "string", "description": "guardar: o identificador (ex.: client_secret)" },
                "valor": { "type": "string", "description": "guardar: o valor" },
                "documento": { "type": "string", "description": "guardar: código do documento que gerou o segredo" }
            }, "required": ["acao"] }
        },
        {
            "name": "nao_consigo",
            "description": "Use quando o usuário pedir algo que as ferramentas do atelier não fazem: fica anotado num arquivo de pedidos (vira recurso novo) e a tela avisa. Diga o pedido como o usuário falou e o que faltou.",
            "inputSchema": { "type": "object", "properties": {
                "pedido": { "type": "string" }, "motivo": { "type": "string", "description": "o que faltou nas ferramentas" }
            }, "required": ["pedido"] }
        },
        {
            "name": "linha_do_tempo",
            "description": "O que aconteceu num período, com data e hora de cada coisa: documentos criados, notas, mudanças de status, propriedades, título, pasta e texto, com quem fez (Paulo ou o agente). Responde a \"no que trabalhei hoje/ontem/nesta semana?\". Sem datas = hoje.",
            "inputSchema": { "type": "object", "properties": {
                "de": { "type": "string", "description": "AAAA-MM-DD (padrão: hoje)" },
                "ate": { "type": "string", "description": "AAAA-MM-DD (padrão: igual a `de`)" },
                "tipo": { "type": "string" },
                "filtros": { "type": "object", "additionalProperties": true },
                "so_notas": { "type": "boolean", "description": "só o que alguém escreveu (anotar), sem as mudanças automáticas" }
            } }
        },
        {
            "name": "criar_pasta",
            "description": "Cria a pasta de trabalho do item dentro do workspace (itens/00042-titulo/ com insumos, artefatos, rascunho e um CLAUDE.md) e liga ao item. Se já existe, devolve a mesma. Use quando o trabalho precisar de arquivos.",
            "inputSchema": { "type": "object", "properties": { "id": ID }, "required": ["id"] }
        },
        {
            "name": "trazer_arquivos",
            "description": "Copia arquivos ou pastas de QUALQUER lugar do disco (fora do workspace também: outro projeto, Downloads, o posto antigo) para a pasta de trabalho do documento, em insumos/ (padrão), artefatos/ ou rascunho/. Cria a pasta no padrão se ele ainda não tiver. Nunca sobrescreve: se o nome já existe, o novo ganha um sufixo. Fica nota na linha do tempo. É o jeito certo de trazer arquivo de fora (não copie por conta própria).",
            "inputSchema": { "type": "object", "properties": {
                "id": ID,
                "caminhos": { "type": "array", "items": { "type": "string" }, "description": "caminhos absolutos dos arquivos ou pastas de origem" },
                "destino": { "type": "string", "enum": ["insumos", "artefatos", "rascunho"] }
            }, "required": ["id", "caminhos"] }
        },
        {
            "name": "criar_tipo",
            "description": "Cria um tipo novo (ex.: Demanda, Reunião). Nasce com a propriedade Status.",
            "inputSchema": { "type": "object", "properties": {
                "nome": { "type": "string" }, "icone": { "type": "string", "description": "um emoji" }
            }, "required": ["nome"] }
        },
        {
            "name": "criar_propriedade",
            "description": "Cria uma propriedade (compartilhada entre tipos) e, se quiser, já coloca em tipos. Espécies: texto, numero (inteiro, casas, formato), data (hora), checkbox (sim/não), url, email, telefone, selecao, multisselecao, status, links (vários links com rótulo), criado_em e atualizado_em (automáticas); texto/numero/data/email/telefone/url com lista: true guardam vários valores; relacao (aponta para outros documentos; `inverso` é como se lê do outro lado, ex.: \"Bloqueado por\" ↔ \"Bloqueia\"; `outro_lado`: false esconde essa lista do outro lado; `um_so` aceita um documento só, ex.: \"Pai\"); lista (lista dinâmica, calculada: os documentos dos tipos `lista_tipos` cuja relação `lista_relacao` aponta para o documento, na ordem de `lista_ordenar`, ex.: no tipo Task, \"Passos\" = tipo Passo com Pai = este, por Ordem; não se escreve nela); formula (valor calculado de outras propriedades: `expressao`; não se escreve nela). No texto de um documento, um bloco ```atelier-lista com linhas tipos: / relacao: / ordenar: / colunas: mostra a mesma lista ao vivo.",
            "inputSchema": { "type": "object", "properties": {
                "nome": { "type": "string" },
                "especie": { "type": "string" },
                "opcoes": { "type": "array", "items": { "type": "string" } },
                "inverso": { "type": "string", "description": "relacao: nome do outro lado" },
                "lista": { "type": "boolean", "description": "texto, numero, data, email, telefone, url: aceita vários valores" },
                "inteiro": { "type": "boolean", "description": "numero: só inteiros" },
                "casas": { "type": "integer", "description": "numero: casas decimais" },
                "formato": { "type": "string", "enum": ["numero", "percentual", "moeda"], "description": "numero: como mostrar" },
                "hora": { "type": "boolean", "description": "data: com hora (AAAA-MM-DDTHH:MM)" },
                "um_so": { "type": "boolean", "description": "relacao: aceita um documento só" },
                "outro_lado": { "type": "boolean", "description": "relacao: mostra a lista de quem aponta na página do documento apontado (padrão: não)" },
                "lista_tipos": { "type": "array", "items": { "type": "string" }, "description": "lista: tipos dos documentos listados (vazio = qualquer)" },
                "lista_relacao": { "type": "string", "description": "lista: a propriedade de relação que liga os documentos a este (ex.: Pai)" },
                "lista_ordenar": { "type": "string", "description": "lista: propriedade para ordenar (ou titulo, criado_em); com - na frente, decrescente" },
                "expressao": { "type": "string", "description": "formula: ex. {Horas} * {Valor}, {Título} + \" - \" + {Status}, conta({Passos}), soma({Passos}, \"Horas\"), se({Horas} > 8, \"longo\", \"curto\"); funções: conta, soma, media, min, max, arred, se" },
                "tipos": { "type": "array", "items": { "type": "string" }, "description": "nomes dos tipos que passam a ter a propriedade" }
            }, "required": ["nome", "especie"] }
        },
        {
            "name": "ligar_propriedade",
            "description": "Põe uma propriedade que já existe num tipo (ou tira, com remover: true; os valores ficam guardados).",
            "inputSchema": { "type": "object", "properties": {
                "propriedade": { "type": "string" }, "tipo": { "type": "string" }, "remover": { "type": "boolean" }
            }, "required": ["propriedade", "tipo"] }
        },
        {
            "name": "mudar_propriedade",
            "description": "Renomeia uma propriedade (novo_nome) ou muda a config dela (ex.: molde de link: {\"molde\": \"https://exemplo/{valor}\"} numa propriedade de texto ou número mostra o valor como link).",
            "inputSchema": { "type": "object", "properties": {
                "propriedade": { "type": "string" }, "novo_nome": { "type": "string" },
                "config": { "type": "object", "description": "chaves a mudar na config; null tira a chave" }
            }, "required": ["propriedade"] }
        },
        {
            "name": "apagar_propriedade",
            "description": "Apaga uma propriedade de vez (sai de todos os tipos e os valores dos documentos somem). Sem confirmado, só diz quantos documentos têm valor nela: mostre ao usuário e só chame de novo com confirmado: true se ele aceitar.",
            "inputSchema": { "type": "object", "properties": {
                "propriedade": { "type": "string" }, "confirmado": { "type": "boolean" }
            }, "required": ["propriedade"] }
        },
        {
            "name": "mudar_tipo",
            "description": "Renomeia um tipo (novo_nome) e/ou troca o ícone (emoji).",
            "inputSchema": { "type": "object", "properties": {
                "tipo": { "type": "string" }, "novo_nome": { "type": "string" }, "icone": { "type": "string" }
            }, "required": ["tipo"] }
        },
        {
            "name": "apagar_tipo",
            "description": "Apaga um tipo (os documentos dele ficam, sem tipo; a visão só dele some). Sem confirmado, só diz quantos documentos são do tipo: mostre ao usuário e só chame de novo com confirmado: true se ele aceitar.",
            "inputSchema": { "type": "object", "properties": {
                "tipo": { "type": "string" }, "confirmado": { "type": "boolean" }
            }, "required": ["tipo"] }
        },
        {
            "name": "mudar_opcao",
            "description": "Mexe numa opção de seleção ou status: novo_nome (os documentos com o nome antigo passam a ter o novo), cor, concluido (true = conta como concluído) ou apagar: true (os documentos perdem esse valor). Com tipo, mexe na lista daquele tipo (status é sempre por tipo).",
            "inputSchema": { "type": "object", "properties": {
                "propriedade": { "type": "string" }, "opcao": { "type": "string" }, "tipo": { "type": "string" },
                "novo_nome": { "type": "string" }, "cor": { "type": "string", "enum": ["gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red"] },
                "concluido": { "type": "boolean" }, "apagar": { "type": "boolean" }
            }, "required": ["propriedade", "opcao"] }
        },
        {
            "name": "criar_workspace",
            "description": "Cria um workspace novo, limpo (só a visão Todos os documentos). pasta padrão: ~/atelier/workspaces/<nome>. abrir: true já troca para ele.",
            "inputSchema": { "type": "object", "properties": {
                "nome": { "type": "string" }, "pasta": { "type": "string" }, "abrir": { "type": "boolean" }
            }, "required": ["nome"] }
        }
    ])
}

// ---------- execução ----------

/// O workspace pedido pelo ambiente: `ATELIER_WORKSPACE` (primário) e `ATELIER_BANCADA` (nome da v0.7.x, só de
/// reserva). Valores vazios não contam. Os dois definidos e apontando para pastas diferentes é erro: não dá para
/// adivinhar qual vale.
pub(crate) fn resolver_workspace_env(workspace: Option<&str>, legado: Option<&str>) -> Result<Option<String>, String> {
    let limpo = |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    match (limpo(workspace), limpo(legado)) {
        (Some(a), Some(b)) if !ws::mesmo_caminho(&a, &b) => Err(format!(
            "ATELIER_WORKSPACE (\"{a}\") e ATELIER_BANCADA (\"{b}\") apontam para workspaces diferentes: defina só ATELIER_WORKSPACE (ATELIER_BANCADA é o nome antigo da v0.7.x)"
        )),
        (Some(a), _) => Ok(Some(a)),
        (None, b) => Ok(b),
    }
}

/// O workspace do ambiente deste processo (ver [`resolver_workspace_env`]).
pub(crate) fn workspace_do_ambiente() -> Result<Option<String>, String> {
    resolver_workspace_env(std::env::var("ATELIER_WORKSPACE").ok().as_deref(), std::env::var("ATELIER_BANCADA").ok().as_deref())
}

/// O cabeçalho que diz ao núcleo de qual workspace é o pedido (vazio: vale o ativo).
pub(crate) fn cabecalho_workspace(caminho: &str) -> String {
    format!("x-atelier-workspace: {}\r\n", atelier_core::api::codificar_workspace(caminho))
}

/// O workspace deste agente: o do terminal do atelier em que ele nasceu (`ATELIER_WORKSPACE`); senão, o da pasta onde
/// ele está, se ela fica dentro de um workspace; senão, o ativo no app. Assim o agente não muda de workspace quando o
/// Paulo troca o da janela. (Conflito entre as variáveis de ambiente: `chamar` recusa antes de chegar aqui.)
fn workspace_do_agente(cfg: &ws::Config) -> Option<ws::Workspace> {
    if let Ok(Some(c)) = workspace_do_ambiente() {
        if let Some(b) = cfg.workspaces.iter().find(|b| ws::mesmo_caminho(&b.caminho, &c)) {
            return Some(b.clone());
        }
    }
    if let Ok(aqui) = std::env::current_dir() {
        let aqui = aqui.to_string_lossy().to_lowercase().replace('/', "\\");
        if let Some(b) = cfg.workspaces.iter().filter(|b| {
            let c = b.caminho.to_lowercase().replace('/', "\\");
            aqui == c || aqui.starts_with(&format!("{}\\", c.trim_end_matches('\\')))
        }).max_by_key(|b| b.caminho.len()) {
            return Some(b.clone());
        }
    }
    cfg.ativa().cloned()
}

fn abrir() -> Result<(Connection, ws::Workspace), String> {
    let cfg = ws::carregar();
    let b = workspace_do_agente(&cfg)
        .ok_or("nenhum workspace aberto: abra o app atelier uma vez para criar o primeiro")?;
    let conn = db::abrir(&ws::banco_da(&b.caminho)).map_err(|e| e.to_string())?;
    Ok((conn, b))
}

struct Mapa {
    esq: Value,
}

impl Mapa {
    fn carregar(conn: &Connection) -> Result<Self, String> {
        Ok(Mapa { esq: db::esquema(conn).map_err(|e| e.to_string())? })
    }
    fn tipos(&self) -> &Vec<Value> {
        self.esq["tipos"].as_array().expect("tipos")
    }
    fn props(&self) -> &Vec<Value> {
        self.esq["propriedades"].as_array().expect("propriedades")
    }
    fn tipo_id(&self, nome: &str) -> Result<i64, String> {
        if let Ok(id) = nome.trim().parse::<i64>() {
            return Ok(id);
        }
        self.tipos()
            .iter()
            .find(|t| t["nome"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(nome.trim()) || n.to_lowercase() == nome.trim().to_lowercase()))
            .and_then(|t| t["id"].as_i64())
            .ok_or_else(|| {
                let nomes: Vec<&str> = self.tipos().iter().filter_map(|t| t["nome"].as_str()).collect();
                format!("tipo \"{nome}\" não existe (tipos: {}). Crie com criar_tipo.", nomes.join(", "))
            })
    }
    fn tipo_nome(&self, id: Option<i64>) -> Value {
        id.and_then(|id| self.tipos().iter().find(|t| t["id"] == id))
            .map(|t| t["nome"].clone())
            .unwrap_or(Value::Null)
    }
    fn prop(&self, nome: &str) -> Result<&Value, String> {
        self.props()
            .iter()
            .find(|p| p["nome"].as_str().is_some_and(|n| n.to_lowercase() == nome.trim().to_lowercase()))
            .ok_or_else(|| {
                let nomes: Vec<&str> = self.props().iter().filter_map(|p| p["nome"].as_str()).collect();
                format!("propriedade \"{nome}\" não existe (propriedades: {}). Crie com criar_propriedade.", nomes.join(", "))
            })
    }
    fn prop_nome(&self, id: &str) -> String {
        self.props()
            .iter()
            .find(|p| p["id"].to_string() == id)
            .and_then(|p| p["nome"].as_str())
            .unwrap_or(id)
            .to_string()
    }
    /// `tipos`, `filtros` e `sem_tipo`, por nome → o filtro gravado (o da visão e o de cada seção).
    fn filtro_por_nome(&self, a: &Value) -> Result<Value, String> {
        let mut f = json!({});
        if let Some(l) = a.get("tipos").and_then(|v| v.as_array()) {
            f["tipos"] = json!(l.iter().filter_map(|t| t.as_str()).map(|t| self.tipo_id(t)).collect::<Result<Vec<_>, _>>()?);
        }
        if let Some(o) = a.get("filtros").and_then(|v| v.as_object()) {
            let mut props = Map::new();
            for (k, v) in o {
                let pid = self.prop(k)?["id"].as_i64().unwrap_or(0);
                let mut vals: Vec<Value> = match v {
                    Value::Array(l) => l.clone(),
                    outro => vec![outro.clone()],
                };
                // relação: o valor é o código do item ("#abc1234" ou "abc1234")
                if self.prop(k)?["especie"] == "relacao" {
                    vals = vals.iter().map(|x| json!(x.as_str().unwrap_or("").trim().trim_start_matches('#').to_lowercase())).collect();
                }
                props.insert(pid.to_string(), json!(vals));
            }
            f["props"] = Value::Object(props);
        }
        if a.get("sem_tipo").and_then(|v| v.as_bool()) == Some(true) {
            f["sem_tipo"] = json!(true);
        }
        Ok(f)
    }
    /// `{ tipos: [nomes], filtros: {prop: [valores]}, ... }` → o que `db::criar_visao`/`atualizar_visao` entendem.
    fn dados_visao(&self, a: &Value) -> Result<Value, String> {
        let mut d = json!({});
        for k in ["layout", "grupo", "icone"] {
            if let Some(v) = s(a, k) {
                d[k] = json!(v);
            }
        }
        let quer_filtro = ["tipos", "filtros", "sem_tipo", "texto", "livres"].iter().any(|k| a.get(*k).is_some());
        if quer_filtro {
            let mut f = self.filtro_por_nome(a)?;
            if let Some(t) = s(a, "texto") {
                f["texto"] = json!(t);
            }
            if let Some(l) = a.get("livres").and_then(|v| v.as_array()) {
                f["livres"] = json!(l.iter().filter_map(|x| x.as_str()).map(|x| Ok(self.prop(x)?["id"].clone())).collect::<Result<Vec<_>, String>>()?);
            }
            d["filtro"] = f;
        }
        // config: só as chaves que vieram; null tira a chave (volta ao padrão). Quem grava mescla com a de antes.
        let mut cfg = Map::new();
        if let Some(p) = s(a, "agrupar_por") {
            cfg.insert("agrupar_por".into(), self.prop(p)?["id"].clone());
        }
        match a.get("ordenar") {
            Some(Value::Null) => {
                cfg.insert("ordenar".into(), Value::Null);
            }
            Some(o) => {
                let nome = o.get("propriedade").and_then(|v| v.as_str()).or(o.as_str()).ok_or("ordenar: { propriedade, crescente }")?;
                let asc = o.get("crescente").and_then(|v| v.as_bool()).unwrap_or(true);
                // as colunas fixas da tabela também ordenam
                let prop = match nome.trim().to_lowercase().as_str() {
                    "título" | "titulo" => json!("titulo"),
                    "tipo" => json!("tipo"),
                    "atualizado" | "atualizado em" | "última atualização" => json!("atualizado"),
                    _ => self.prop(nome)?["id"].clone(),
                };
                cfg.insert("ordenar".into(), json!({ "prop": prop, "asc": asc }));
            }
            None => {}
        }
        // seções: blocos um embaixo do outro, cada um com o seu recorte ([] volta a uma lista só)
        if let Some(l) = a.get("secoes").and_then(|v| v.as_array()) {
            let mut secoes = vec![];
            for x in l {
                let titulo = s(x, "titulo").filter(|t| !t.trim().is_empty()).ok_or("secoes: cada uma precisa de titulo")?;
                let mut sec = json!({ "titulo": titulo });
                for (k, v) in x.as_object().into_iter().flatten() {
                    match k.as_str() {
                        "titulo" | "tipos" | "filtros" | "sem_tipo" => {}
                        "favoritos" | "recentes_dias" | "abertos" | "limite" => sec[k] = v.clone(),
                        outro => return Err(format!("secoes: \"{outro}\" não existe (titulo, tipos, filtros, sem_tipo, favoritos, recentes_dias, abertos, limite)")),
                    }
                }
                let f = self.filtro_por_nome(x)?;
                if f.as_object().is_some_and(|o| !o.is_empty()) {
                    sec["filtro"] = f;
                }
                secoes.push(sec);
            }
            cfg.insert("secoes".into(), if secoes.is_empty() { Value::Null } else { json!(secoes) });
        }
        if let Some(l) = a.get("colunas").and_then(|v| v.as_array()) {
            let ids = l.iter().filter_map(|c| c.as_str()).map(|c| Ok(self.prop(c)?["id"].clone())).collect::<Result<Vec<_>, String>>()?;
            cfg.insert("colunas".into(), if ids.is_empty() { Value::Null } else { json!(ids) });
        }
        if let Some(m) = a.get("larguras").and_then(|v| v.as_object()) {
            let mut l = Map::new();
            for (col, px) in m {
                let px = px.as_f64().ok_or_else(|| format!("larguras: {col} precisa de um número (px)"))?.clamp(60.0, 2000.0).round();
                let chave = match col.trim().to_lowercase().as_str() {
                    "título" | "titulo" => "titulo".to_string(),
                    "tipo" => "tipo".to_string(),
                    "atualizado" | "atualizado em" => "atualizado".to_string(),
                    _ => self.prop(col)?["id"].to_string(),
                };
                l.insert(chave, json!(px as i64));
            }
            cfg.insert("larguras".into(), if l.is_empty() { Value::Null } else { Value::Object(l) });
        }
        if !cfg.is_empty() {
            d["config"] = Value::Object(cfg);
        }
        Ok(d)
    }
    /// O filtro guardado (ids) lido com nomes.
    fn filtro_humano(&self, f: &Value) -> Value {
        let mut h = f.clone();
        if let Some(l) = f["tipos"].as_array() {
            h["tipos"] = json!(l.iter().map(|t| self.tipo_nome(t.as_i64())).collect::<Vec<_>>());
        }
        if let Some(o) = f["props"].as_object() {
            h["props"] = Value::Object(o.iter().map(|(k, v)| (self.prop_nome(k), v.clone())).collect());
        }
        if let Some(l) = f["livres"].as_array() {
            h["livres"] = json!(l.iter().map(|id| self.prop_nome(&id.to_string())).collect::<Vec<_>>());
        }
        h
    }
    /// Opções efetivas de uma propriedade num tipo.
    fn opcoes(&self, tipo_id: Option<i64>, prop_id: i64) -> Vec<Value> {
        let do_tipo = tipo_id
            .and_then(|t| self.tipos().iter().find(|x| x["id"] == t))
            .and_then(|t| t["propriedades"].as_array())
            .and_then(|l| l.iter().find(|tp| tp["propriedade_id"] == prop_id))
            .and_then(|tp| tp["opcoes"].as_array().cloned());
        do_tipo
            .or_else(|| self.props().iter().find(|p| p["id"] == prop_id).and_then(|p| p["opcoes"].as_array().cloned()))
            .unwrap_or_default()
    }
    fn eh_historico(&self, item: &db::Item) -> bool {
        self.props().iter().filter(|p| p["especie"] == "status").any(|p| {
            let pid = p["id"].as_i64().unwrap_or(0);
            let valor = item.props.get(pid.to_string()).and_then(|v| v.as_str());
            valor.is_some_and(|v| self.opcoes(item.tipo_id, pid).iter().any(|o| o["nome"] == v && o["historico"] == true))
        })
    }
    /// `{ "Status": "x" }` → `{ "1": "x" }`. Valor de opção casa com a opção que existe (sem olhar maiúsculas e sem o
    /// "(histórico)" que versões antigas do `esquema` mostravam). Opção nova de seleção nasce sozinha, como na tela;
    /// de status, só com `criar_opcoes` (status errado tira o documento das listas de pendentes ou de concluídos).
    fn props_por_id(&self, conn: &Connection, tipo_id: Option<i64>, por_nome: &Value, criar_opcoes: bool) -> Result<Value, String> {
        let mut saida = Map::new();
        if let Some(obj) = por_nome.as_object() {
            for (nome, valor) in obj {
                let p = self.prop(nome)?;
                let pid = p["id"].as_i64().unwrap_or(0);
                let especie = p["especie"].as_str().unwrap_or("");
                if !["selecao", "multisselecao", "status"].contains(&especie) {
                    saida.insert(pid.to_string(), valor.clone());
                    continue;
                }
                let existentes = self.opcoes(tipo_id, pid);
                let ajustar = |v: &str| -> Result<Value, String> {
                    let v = db::sem_marca_historico(v);
                    if let Some(o) = existentes.iter().find(|o| o["nome"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(v.trim()))) {
                        return Ok(o["nome"].clone());
                    }
                    if especie == "status" && !criar_opcoes && !v.trim().is_empty() {
                        let lista: Vec<&str> = existentes.iter().filter_map(|o| o["nome"].as_str()).collect();
                        return Err(format!(
                            "«{v}» não é opção de {}; as opções são: {}. Para criar uma opção nova de status, repita com criar_opcoes: true (só se o usuário pediu)",
                            p["nome"].as_str().unwrap_or(nome), lista.join(", ")
                        ));
                    }
                    db::garantir_opcao(conn, tipo_id, pid, v).map_err(|e| e.to_string())?;
                    Ok(json!(v))
                };
                let novo = match valor {
                    Value::String(s) => ajustar(s)?,
                    Value::Array(a) => Value::Array(
                        a.iter().map(|x| match x.as_str() { Some(s) => ajustar(s), None => Ok(x.clone()) }).collect::<Result<_, _>>()?,
                    ),
                    outro => outro.clone(),
                };
                saida.insert(pid.to_string(), novo);
            }
        }
        Ok(Value::Object(saida))
    }
    /// O status de um documento (o valor da propriedade de espécie status que ele tiver).
    fn status_de(&self, props: &Value) -> Option<Value> {
        let obj = props.as_object()?;
        self.props().iter().find(|p| p["especie"] == "status" && obj.contains_key(&p["id"].to_string())).map(|p| obj[&p["id"].to_string()].clone())
    }

    /// "#código título · tipo · Status · Ordem 2" de um documento de lista.
    fn resumo_curto(&self, i: &Value) -> String {
        let mut partes = vec![format!("#{} {}", i["codigo"].as_str().unwrap_or(""), i["titulo"].as_str().unwrap_or(""))];
        if let Value::String(t) = self.tipo_nome(i["tipo_id"].as_i64()) {
            partes.push(t);
        }
        if let Some(Value::String(st)) = self.status_de(&i["props"]) {
            partes.push(st);
        }
        if let Some(o) = self.props().iter().find(|p| p["nome"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("ordem"))) {
            if let Some(val) = i["props"].get(o["id"].to_string()).filter(|v| !v.is_null()) {
                partes.push(format!("Ordem {}", val.as_str().map(String::from).unwrap_or(val.to_string())));
            }
        }
        partes.join(" · ")
    }

    fn humano(&self, it: &db::Item) -> Value {
        let mut props = Map::new();
        if let Some(obj) = it.props.as_object() {
            for (k, v) in obj {
                props.insert(self.prop_nome(k), v.clone());
            }
        }
        let mut v = json!({
            "id": it.id,
            "codigo": it.codigo,
            "titulo": it.titulo,
            "tipo": self.tipo_nome(it.tipo_id),
            "propriedades": props,
            "pasta": it.pasta,
            "criado_em": it.criado_em,
            "atualizado_em": it.atualizado_em,
            "favorito": it.favorito,
        });
        if let Some(c) = &it.corpo {
            v["corpo"] = json!(c);
        }
        if let Some(n) = &it.notas {
            v["linha_do_tempo"] = json!(n);
        }
        if let Some(r) = &it.relacionados {
            v["itens_apontados"] = json!(r.as_array().into_iter().flatten().map(|r| format!("#{} {}", r["codigo"].as_str().unwrap_or(""), r["titulo"].as_str().unwrap_or(""))).collect::<Vec<_>>());
        }
        if let Some(r) = &it.referencias {
            v["apontado_por"] = json!(r.as_array().into_iter().flatten().map(|r| {
                let mut x = json!({
                    "como": r["rotulo"],
                    "item": format!("#{} {}", r["item"]["codigo"].as_str().unwrap_or(""), r["item"]["titulo"].as_str().unwrap_or("")),
                    "tipo": self.tipo_nome(r["item"]["tipo_id"].as_i64()),
                });
                if let Some(st) = self.status_de(&r["item"]["props"]) {
                    x["status"] = st;
                }
                x
            }).collect::<Vec<_>>());
        }
        // listas dinâmicas do tipo, já calculadas: { "Passos": ["#código título · Status · Ordem 2", ...] }
        if let Some(Value::Object(ls)) = &it.listas {
            let mut m = Map::new();
            for (pid, itens) in ls {
                m.insert(self.prop_nome(pid), json!(itens.as_array().into_iter().flatten().map(|i| self.resumo_curto(i)).collect::<Vec<_>>()));
            }
            if !m.is_empty() {
                v["listas"] = Value::Object(m);
            }
        }
        if let Some(m) = &it.mencionado_em {
            v["mencionado_em"] = json!(m.as_array().into_iter().flatten().map(|m| format!("#{} {}", m["codigo"].as_str().unwrap_or(""), m["titulo"].as_str().unwrap_or(""))).collect::<Vec<_>>());
        }
        v
    }
}

/// A config que veio (só as chaves mudadas, null = tirar) por cima da de antes; sem nada vindo, não mexe.
fn mesclar_config(d: &mut Value, antes: &Value) {
    let Some(novo) = d.get("config").and_then(|c| c.as_object()).cloned() else { return };
    let mut cfg = antes.as_object().cloned().unwrap_or_default();
    for (k, v) in novo {
        if v.is_null() {
            cfg.remove(&k);
        } else {
            cfg.insert(k, v);
        }
    }
    d["config"] = Value::Object(cfg);
}

/// POST na API local do app (127.0.0.1:7477), sem dependência de cliente HTTP.
fn post_api(caminho: &str, corpo: &Value) -> Result<Value, String> {
    use std::io::Read;
    use std::net::TcpStream;
    let mut s = TcpStream::connect(("127.0.0.1", atelier_core::api::porta())).map_err(|_| "o app atelier não está aberto".to_string())?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let b = corpo.to_string();
    let req = format!(
        "POST {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{b}",
        b.len(),
        // a tela que recebe é a do workspace deste agente
        workspace_do_agente(&ws::carregar()).map(|x| cabecalho_workspace(&x.caminho)).unwrap_or_default()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut resp = String::new();
    s.read_to_string(&mut resp).map_err(|e| e.to_string())?;
    let corpo = resp.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    serde_json::from_str(corpo.trim()).map_err(|_| format!("resposta inesperada do app: {}", resp.lines().next().unwrap_or("")))
}

/// Como `post_api`, mas esperando a resposta por mais tempo (o pedido ao cofre espera o Paulo responder na tela).
pub(crate) fn post_api_esperando(caminho: &str, corpo: &Value, segundos: u64) -> Result<Value, String> {
    use std::io::Read;
    use std::net::TcpStream;
    let mut s = TcpStream::connect(("127.0.0.1", atelier_core::api::porta())).map_err(|_| "o app atelier não está aberto (o valor de um segredo só sai com o Paulo permitindo na tela)".to_string())?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(segundos))).ok();
    let b = corpo.to_string();
    let req = format!(
        "POST {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n{b}",
        b.len(),
        workspace_do_agente(&ws::carregar()).map(|x| cabecalho_workspace(&x.caminho)).unwrap_or_default()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut resp = String::new();
    s.read_to_string(&mut resp).map_err(|e| e.to_string())?;
    let corpo = resp.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    serde_json::from_str(corpo.trim()).map_err(|_| format!("resposta inesperada do app: {}", resp.lines().next().unwrap_or("")))
}

/// Avisa o app em melhor esforço que o MCP gravou em `atelier.db` ou `cofre.db`,
/// acordando o sync P1 / cofre ao vivo conforme `escopo` (`"bancada" | "cofre" | "todos"`; "bancada" é o nome que
/// o núcleo ainda usa no protocolo para o banco do workspace).
fn notificar_sync_mcp_escopo(escopo: &str) {
    let _ = post_api(
        "/api/sync/notificar",
        &json!({ "origem": "mcp", "escopo": escopo }),
    );
}

/// Avisa o app em melhor esforço que o MCP gravou em `atelier.db`, acordando o sync P1 ao vivo.
fn notificar_sync_mcp() {
    notificar_sync_mcp_escopo("bancada");
}

/// POST na API local devolvendo `(status_http, json)`.
fn post_api_com_status(
    caminho: &str,
    workspace_caminho: Option<&str>,
    corpo: &Value,
    segundos: u64,
) -> Result<(u16, Value), String> {
    use std::io::Read;
    use std::net::TcpStream;
    let mut s = TcpStream::connect(("127.0.0.1", atelier_core::api::porta()))
        .map_err(|_| "o app atelier não está aberto".to_string())?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(segundos))).ok();
    let b = corpo.to_string();
    let cab_ws = workspace_caminho
        .map(cabecalho_workspace)
        .or_else(|| {
            workspace_do_agente(&ws::carregar())
                .map(|x| cabecalho_workspace(&x.caminho))
        })
        .unwrap_or_default();
    let req = format!(
        "POST {caminho} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{cab_ws}Connection: close\r\n\r\n{b}",
        b.len(),
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut resp = String::new();
    s.read_to_string(&mut resp).map_err(|e| e.to_string())?;
    let (cab, body) = resp.split_once("\r\n\r\n").unwrap_or((resp.as_str(), ""));
    let status = cab
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|n| n.parse::<u16>().ok())
        .ok_or_else(|| format!("resposta inesperada do app: {}", cab.lines().next().unwrap_or("")))?;
    let v = serde_json::from_str(body.trim())
        .map_err(|_| format!("resposta inesperada do app (HTTP {status})"))?;
    Ok((status, v))
}

fn formatar_tamanho_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn extrair_caminho_relativo_workspace(
    pasta_workspace: &std::path::Path,
    alvo: &std::path::Path,
) -> Option<String> {
    let base = pasta_workspace
        .canonicalize()
        .unwrap_or_else(|_| pasta_workspace.to_path_buf());
    let alvo_norm = if alvo.is_absolute() {
        alvo.to_path_buf()
    } else {
        base.join(alvo)
    };
    let rel = alvo_norm
        .strip_prefix(&base)
        .or_else(|_| alvo_norm.strip_prefix(pasta_workspace))
        .ok()?;
    let partes: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if partes.is_empty() {
        None
    } else {
        Some(partes.join("/"))
    }
}

/// Garante que um arquivo do workspace esteja disponível localmente antes de ser lido pelo `atelier-mcp`.
/// - Se já existe em disco, retorna imediatamente sem chamada HTTP;
/// - Se ausente em disco mas presente em `sync_arquivos` (`apagado_em IS NULL`), chama
///   `POST http://127.0.0.1:<porta>/api/sync/hidratar`;
/// - Em `200 OK`, retorna o caminho local pronto; em `202 Accepted` (ou app fechado), devolve
///   erro amigável informando status, tamanho e progresso da Rede Pessoal.
fn garantir_arquivo_local(
    pasta_workspace: &std::path::Path,
    chave_workspace: &str,
    conn: &Connection,
    caminho_rel_ou_abs: &str,
) -> Result<std::path::PathBuf, String> {
    garantir_arquivo_local_com_espera(
        pasta_workspace,
        chave_workspace,
        conn,
        caminho_rel_ou_abs,
        atelier_core::explorador::TIMEOUT_ESPERA_LAZY_SEGS * 1000,
    )
}

/// Variante de [`garantir_arquivo_local`] com orçamento explícito de espera em milissegundos
/// (usada em `ler_documento` para limitar o tempo acumulado de hidratação best-effort a no máximo 5s).
fn garantir_arquivo_local_com_espera(
    pasta_workspace: &std::path::Path,
    chave_workspace: &str,
    conn: &Connection,
    caminho_rel_ou_abs: &str,
    esperar_ms: u64,
) -> Result<std::path::PathBuf, String> {
    let entrada = std::path::Path::new(caminho_rel_ou_abs);
    let abs = if entrada.is_absolute() {
        entrada.to_path_buf()
    } else {
        pasta_workspace.join(caminho_rel_ou_abs.replace('/', std::path::MAIN_SEPARATOR_STR))
    };

    // Fast-path: já está no disco, zero HTTP.
    if abs.is_file() {
        return Ok(abs);
    }

    let Some(rel) = extrair_caminho_relativo_workspace(pasta_workspace, &abs) else {
        return Ok(abs);
    };
    if atelier_core::sync::arquivos::validar_caminho_relativo_arquivo(&rel).is_err()
        || !atelier_core::sync::arquivos::caminho_no_escopo_manifesto(&rel)
    {
        return Ok(abs);
    }

    let arq_opt = atelier_core::sync::arquivos::buscar_ativo_por_caminho(conn, &rel)
        .map_err(|e| e.to_string())?;
    let Some(arq) = arq_opt else {
        return Ok(abs);
    };

    let limite_ms = atelier_core::explorador::TIMEOUT_ESPERA_LAZY_SEGS * 1000;
    let esperar_efetivo = esperar_ms.min(limite_ms);
    let timeout_http_s = (esperar_efetivo.div_ceil(1000) + 2).clamp(2, 10);
    let payload = json!({
        "bancada": chave_workspace,
        "caminho_relativo": arq.caminho_relativo,
        "esperar_ms": esperar_efetivo,
    });
    match post_api_com_status("/api/sync/hidratar", Some(chave_workspace), &payload, timeout_http_s) {
        Ok((200, resp)) => {
            let final_path = resp
                .get("caminho")
                .and_then(|v| v.as_str())
                .map(std::path::PathBuf::from)
                .unwrap_or(abs);
            Ok(final_path)
        }
        Ok((202, resp)) => {
            let status = resp.get("status").and_then(|v| v.as_str()).unwrap_or("baixando");
            let tam = resp
                .get("tamanho_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(arq.tamanho_bytes);
            let pct = resp.get("progresso_pct").and_then(|v| v.as_u64()).unwrap_or(0);
            let tam_fmt = formatar_tamanho_bytes(tam);
            let msg = match status {
                "par_offline" => format!(
                    "o arquivo '{}' está remoto na Rede Pessoal ({tam_fmt}), mas nenhum par está online no momento",
                    arq.caminho_relativo
                ),
                "rede_inativa" => format!(
                    "o arquivo '{}' está remoto na Rede Pessoal ({tam_fmt}), mas a Rede Pessoal está desligada ou pausada no app",
                    arq.caminho_relativo
                ),
                _ => format!(
                    "o arquivo '{}' está sendo baixado da Rede Pessoal ({tam_fmt} — {pct}% concluído); tente novamente em instantes",
                    arq.caminho_relativo
                ),
            };
            Err(msg)
        }
        Ok((_, resp)) => {
            let err = resp
                .get("erro")
                .and_then(|v| v.as_str())
                .unwrap_or("não foi possível hidratar o arquivo remoto");
            Err(err.to_string())
        }
        Err(_) => Err(format!(
            "o arquivo '{}' está remoto na Rede Pessoal ({}) e o app atelier não está aberto para baixá-lo",
            arq.caminho_relativo,
            formatar_tamanho_bytes(arq.tamanho_bytes)
        )),
    }
}

fn chrono_hoje() -> String {
    db::agora()[..10].to_string()
}

/// O item pode vir pelo código ("a3f9c21", "#a3f9c21") ou pelo id interno (número).
fn id_de(conn: &Connection, a: &Value) -> Result<i64, String> {
    match a.get("id") {
        // código só com dígitos (#5585351) chega como número: id_por_numero tenta o id e, se não há, o código
        Some(Value::Number(n)) => db::id_por_numero(conn, n.as_i64().ok_or("id inválido")?).map_err(|e| e.to_string()),
        Some(Value::String(c)) => db::id_por_codigo(conn, c).map_err(|e| e.to_string()),
        _ => Err("informe o id (código do documento)".into()),
    }
}

fn s<'a>(a: &'a Value, campo: &str) -> Option<&'a str> {
    a.get(campo).and_then(|v| v.as_str())
}

/// A recusa dos nomes de contêiner da v0.7.x: nada de executar em silêncio, o agente precisa saber o que mudou.
fn erro_nome_antigo_conteiner(nome: &str) -> String {
    let novo = match nome {
        "bancadas" => "workspaces",
        "trocar_bancada" => "trocar_workspace",
        _ => "criar_workspace",
    };
    format!(
        "`{nome}` não existe mais. Na v0.8.0 os conceitos Workspace e Bancada foram invertidos: use `{novo}` (e `workspaces` / `trocar_workspace` / `criar_workspace`) para o contêiner externo (banco/projeto), ou `tela` com `acao: \"bancada\"` (ou `acao: \"estado\"`) para a mesa interna de abas."
    )
}

/// `tela` na v0.8.0: aceita em silêncio os nomes antigos de mesa interna (`workspace`, `fechar_workspace`,
/// `renomear_workspace`, que `tela` nunca usou para trocar de workspace) e recusa o `bancada: true` do terminal,
/// que mudou para `raiz: true` (agora `bancada` é a mesa de abas do documento, e a confusão sairia cara).
fn tela_v080(a: &Value) -> Result<Value, String> {
    let mut x = a.clone();
    let acao = s(a, "acao").unwrap_or("");
    if acao == "terminal" && a.get("bancada").is_some_and(|v| !v.is_null()) {
        return Err("em `tela` acao \"terminal\", o parâmetro `bancada` não existe mais (na v0.8.0 bancada é a mesa interna de abas). Para abrir o terminal na pasta raiz do workspace, use `raiz: true`; sem ele, abre na pasta do documento (`codigo`).".into());
    }
    let nova = match acao {
        "workspace" => "bancada",
        "fechar_workspace" => "fechar_bancada",
        "renomear_workspace" => "renomear_bancada",
        _ => return Ok(x),
    };
    x["acao"] = json!(nova);
    Ok(x)
}

fn chamar(nome: &str, a: &Value, autor: &str) -> Result<Value, String> {
    // 0.2.1: item virou "documento"; os nomes antigos das ferramentas continuam valendo (agentes com o nome guardado)
    let nome = match nome {
        "ler_item" => "ler_documento",
        "criar_item" => "criar_documento",
        "atualizar_item" => "atualizar_documento",
        "apagar_item" => "apagar_documento",
        "restaurar_item" => "restaurar_documento",
        outro => outro,
    };
    if matches!(nome, "bancadas" | "trocar_bancada" | "criar_bancada") {
        return Err(erro_nome_antigo_conteiner(nome));
    }
    let traduzida;
    let a = if nome == "tela" {
        traduzida = tela_v080(a)?;
        &traduzida
    } else {
        a
    };
    workspace_do_ambiente()?;
    match nome {
        "workspaces" => {
            let cfg = ws::carregar();
            let ativa = cfg.ativa().map(|b| b.caminho.clone());
            let l: Vec<Value> = cfg.workspaces.iter().map(|b| json!({ "nome": b.nome, "pasta": b.caminho, "aberta": Some(&b.caminho) == ativa.as_ref() })).collect();
            return Ok(json!({ "workspaces": l }));
        }
        "trocar_workspace" => {
            let nome = s(a, "nome").unwrap_or("").trim().to_lowercase();
            let mut cfg = ws::carregar();
            let achadas: Vec<ws::Workspace> = cfg.workspaces.iter().filter(|b| b.nome.to_lowercase() == nome).cloned().collect();
            let achadas = if achadas.is_empty() { cfg.workspaces.iter().filter(|b| b.nome.to_lowercase().contains(&nome)).cloned().collect() } else { achadas };
            let b = match achadas.as_slice() {
                [b] => b.clone(),
                [] => return Err(format!("workspace \"{nome}\" não existe (workspaces: {})", cfg.workspaces.iter().map(|b| b.nome.as_str()).collect::<Vec<_>>().join(", "))),
                v => return Err(format!("mais de um workspace com \"{nome}\": {}", v.iter().map(|b| b.nome.as_str()).collect::<Vec<_>>().join(", "))),
            };
            // trocar de workspace é sério: com o app aberto, a tela pergunta ao Paulo e só troca se ele aceitar;
            // fechado, muda direto o config.toml (vale quando ele abrir)
            match post_api("/api/tela", &json!({ "acao": "pedir_workspace", "caminho": b.caminho, "nome": b.nome })) {
                Ok(r) if r["ok"] == true => {
                    return Ok(json!({ "pedido": true, "workspace": b.nome,
                        "diga_ao_usuario": format!("pedi para trocar para o workspace {}: aceite na tela do atelier", b.nome),
                        "aviso": "a troca só acontece se o usuário aceitar; confira depois com a ferramenta workspaces. Este agente continua no workspace em que nasceu (o do terminal dele)." }));
                }
                Ok(r) if r.get("erro").is_some() => return Err(r["erro"].as_str().unwrap_or("o app recusou").to_string()),
                _ => {
                    cfg.ativa = Some(b.caminho.clone());
                    ws::salvar(&cfg).map_err(|e| e.to_string())?;
                }
            }
            return Ok(json!({ "ok": true, "aberta": b.nome }));
        }
        "criar_workspace" => {
            let nome = s(a, "nome").map(str::trim).filter(|n| !n.is_empty()).ok_or("informe o nome do workspace")?;
            let pasta = s(a, "pasta").map(String::from).unwrap_or_else(|| {
                ws::sugerir_caminho(nome, &ws::carregar()).to_string_lossy().to_string()
            });
            let abrir = a.get("abrir").and_then(|v| v.as_bool()).unwrap_or(false);
            // com o app aberto, pela API (a tela acompanha); fechado, direto na config
            if let Ok(r) = post_api("/api/v2/workspaces/abrir", &json!({ "nome": nome, "caminho": pasta, "ativar": abrir })) {
                if r.get("caminho").is_some() {
                    return Ok(json!({ "ok": true, "workspace": r, "aberta": abrir }));
                }
                if let Some(erro) = r.get("erro") {
                    return Err(erro.as_str().unwrap_or("não criei o workspace").to_string());
                }
            }
            let mut cfg = ws::carregar();
            let nova = cfg.acrescentar(nome, &pasta).map_err(|x| x.to_string())?;
            db::abrir(&ws::banco_da(&nova.caminho)).map_err(|x| x.to_string())?;
            if abrir {
                cfg.ativa = Some(nova.caminho.clone());
            }
            ws::salvar(&cfg).map_err(|x| x.to_string())?;
            return Ok(json!({ "ok": true, "workspace": { "nome": nova.nome, "caminho": nova.caminho }, "aberta": abrir }));
        }
        "segredo" if s(a, "acao") == Some("ler") => {
            let alvo = s(a, "uuid")
                .or_else(|| s(a, "referencia"))
                .or_else(|| s(a, "segredo"))
                .ok_or("informe o segredo (uuid, cofre:<uuid>, id, nome ou chave)")?;
            let mut corpo = json!({ "agente": autor, "motivo": s(a, "motivo").unwrap_or("") });
            let t = alvo.trim();
            if let Ok(id) = t.parse::<i64>() {
                corpo["id"] = json!(id);
            } else if t.len() >= 6 && t[..6].eq_ignore_ascii_case("cofre:") {
                corpo["referencia"] = json!(t);
            } else {
                corpo["segredo"] = json!(t);
            }
            let r = post_api_esperando("/api/cofre/pedir", &corpo, 150)?;
            if let Some(erro) = r.get("erro").and_then(|v| v.as_str()) {
                return Err(erro.to_string());
            }
            return Ok(r);
        }
        "nao_consigo" => {
            let pedido = s(a, "pedido").unwrap_or("");
            let motivo = s(a, "motivo").unwrap_or("");
            let arq = match post_api("/api/falta", &json!({ "pedido": pedido, "motivo": motivo, "agente": autor })) {
                Ok(r) if r["ok"] == true => r["arquivo"].as_str().unwrap_or("").to_string(),
                _ => ws::anotar_pedido(pedido, motivo, autor).map_err(|e| e.to_string())?,
            };
            return Ok(json!({ "ok": true, "anotado_em": arq, "diga_ao_usuario": "isso ainda não dá para fazer pelo atelier; ficou anotado, e o aviso na tela deixa mandar como issue para o GitHub (não mande por conta própria)" }));
        }
        _ => {}
    }
    let (conn, banc) = abrir()?;
    let e = |x: db::Erro| x.to_string();
    match nome {
        "segredos" => {
            let docs: Option<Vec<String>> = match s(a, "documento") {
                Some(c) => {
                    let id = db::id_por_codigo(&conn, c).map_err(e)?;
                    let mut l = vec![db::ler_item(&conn, id).map_err(e)?.codigo];
                    if a.get("descendentes").and_then(|v| v.as_bool()).unwrap_or(false) {
                        l.extend(db::codigos_descendentes(&conn, id).map_err(e)?);
                    }
                    Some(l)
                }
                None => None,
            };
            let l = atelier_core::cofre::listar(&banc.caminho, docs.as_deref(), s(a, "busca")).map_err(e)?;
            return Ok(json!({ "segredos": l, "obs": "sem os valores; para usar um, `segredo` ação ler (o Paulo permite na tela)" }));
        }
        "segredo" => {
            if s(a, "acao") != Some("guardar") {
                return Err("ação: ler ou guardar".into());
            }
            let nome_s = s(a, "nome").ok_or("informe o nome")?;
            let valor = s(a, "valor").ok_or("informe o valor")?;
            let doc = s(a, "documento").map(|c| c.trim().trim_start_matches('#').to_lowercase());
            if let Some(c) = &doc {
                db::id_por_codigo(&conn, c).map_err(e)?;
            }
            let id = atelier_core::cofre::criar(&banc.caminho, nome_s, s(a, "descricao").unwrap_or(""), s(a, "chave").unwrap_or(""), valor, doc.as_deref()).map_err(e)?;
            let seg = atelier_core::cofre::ler(&banc.caminho, id).map_err(e)?;
            if let Some(c) = &doc {
                let item = db::id_por_codigo(&conn, c).map_err(e)?;
                db::anotar(&conn, item, "🔒 Segredo guardado no cofre.", autor).map_err(e)?;
            }
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp_escopo(if doc.is_some() { "todos" } else { "cofre" });
            return Ok(json!({ "ok": true, "id": seg.id, "uuid": seg.uuid, "referencia": format!("cofre:{}", seg.uuid), "diga_ao_usuario": format!("o segredo «{nome_s}» está no cofre; cite-o pelo nome, sem o valor") }));
        }
        _ => {}
    }
    let mapa = Mapa::carregar(&conn)?;
    match nome {
        "esquema" => {
            let tipos: Vec<Value> = mapa
                .tipos()
                .iter()
                .map(|t| {
                    let tid = t["id"].as_i64();
                    let props: Vec<Value> = t["propriedades"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|tp| {
                            let pid = tp["propriedade_id"].as_i64()?;
                            let p = mapa.props().iter().find(|p| p["id"] == pid)?;
                            let todas = mapa.opcoes(tid, pid);
                            let opcoes: Vec<Value> = todas.iter().map(|o| o["nome"].clone()).collect();
                            let mut d = json!({ "nome": p["nome"], "especie": p["especie"], "opcoes": opcoes });
                            // as que contam como concluído vão à parte: o nome da opção é só o nome
                            let historico: Vec<Value> = todas.iter().filter(|o| o["historico"] == true).map(|o| o["nome"].clone()).collect();
                            if !historico.is_empty() {
                                d["concluidos"] = json!(historico);
                            }
                            if p["config"].as_object().is_some_and(|c| !c.is_empty()) {
                                d["config"] = p["config"].clone();
                            }
                            Some(d)
                        })
                        .collect();
                    let modelos: Vec<Value> = mapa.esq["modelos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|m| m["tipo_id"] == t["id"])
                        .map(|m| json!({ "nome": m["nome"], "padrao": m["padrao"] }))
                        .collect();
                    json!({ "nome": t["nome"], "icone": t["icone"], "propriedades": props, "modelos": modelos })
                })
                .collect();
            Ok(json!({ "workspace": banc, "tipos": tipos }))
        }
        "buscar" => {
            let mut filtros = vec![];
            if let Some(obj) = a.get("filtros").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    let pid = mapa.prop(k)?["id"].as_i64().unwrap_or(0);
                    let valores: Vec<String> = match v {
                        Value::Array(l) => l.iter().map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).collect(),
                        outro => vec![outro.as_str().map(String::from).unwrap_or_else(|| outro.to_string())],
                    };
                    let valores = if mapa.prop(k)?["especie"] == "relacao" {
                        valores.iter().map(|x| x.trim().trim_start_matches('#').to_lowercase()).collect()
                    } else {
                        valores
                    };
                    filtros.push((pid, valores));
                }
            }
            let filtro = db::Filtro {
                tipo_id: s(a, "tipo").map(|t| mapa.tipo_id(t)).transpose()?,
                texto: s(a, "texto").map(String::from),
                props: filtros,
                livres: a
                    .get("livres")
                    .and_then(|v| v.as_array())
                    .map(|l| l.iter().filter_map(|x| x.as_str()).map(|x| mapa.prop(x).map(|p| p["id"].as_i64().unwrap_or(0))).collect::<Result<Vec<_>, _>>())
                    .transpose()?
                    .unwrap_or_default(),
                ..Default::default()
            };
            let historico = a.get("incluir_concluidos").or(a.get("incluir_historico")).and_then(|v| v.as_bool()).unwrap_or(false);
            let limite = a.get("limite").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            let todos = db::listar_itens(&conn, &filtro).map_err(e)?;
            let total = todos.len();
            let itens: Vec<Value> = todos
                .iter()
                .filter(|it| historico || !mapa.eh_historico(it))
                .take(limite)
                .map(|it| mapa.humano(it))
                .collect();
            Ok(json!({ "encontrados": itens.len(), "total_com_concluidos": total, "itens": itens }))
        }
        "ler_documento" => {
            let id = id_de(&conn, a)?;
            let mut it = db::ler_item(&conn, id).map_err(e)?;
            if a.get("so_notas").and_then(|v| v.as_bool()) == Some(true) {
                if let Some(n) = it.notas.as_mut() {
                    n.retain(|x| !db::nota_automatica(&x.texto));
                }
            }
            let mut v = mapa.humano(&it);
            // as listas ao vivo do texto (blocos atelier-lista), calculadas: o agente vê o que o Paulo vê
            let blocos: Vec<Value> = db::blocos_de_lista(it.corpo.as_deref().unwrap_or(""))
                .iter()
                .map(|b| match db::config_de_lista(&conn, b).and_then(|cfg| db::lista_dinamica(&conn, &it.codigo, &cfg)) {
                    Ok(itens) => json!({ "bloco": b, "documentos": itens.iter().map(|i| mapa.resumo_curto(&json!(i))).collect::<Vec<_>>() }),
                    Err(x) => json!({ "bloco": b, "erro": x.to_string() }),
                })
                .collect();
            if !blocos.is_empty() {
                v["listas_no_texto"] = json!(blocos);
            }
            // os checklists da pasta (*.checklist.json), resumidos: progresso e o que já pode andar
            if let Some(pasta) = it.pasta.as_deref().filter(|p| !p.is_empty()) {
                let base = std::path::PathBuf::from(pasta);
                let pasta_workspace = std::path::Path::new(&banc.caminho);
                let mut arquivos_remotos: Vec<Value> = Vec::new();
                if let Some(pref) = extrair_caminho_relativo_workspace(pasta_workspace, &base)
                    && let Ok(ativos) = atelier_core::sync::arquivos::listar_ativos_sob_prefixo(&conn, &pref)
                {
                    let inicio_hidratacao = std::time::Instant::now();
                    let orcamento_total = std::time::Duration::from_secs(
                        atelier_core::explorador::TIMEOUT_ESPERA_LAZY_SEGS,
                    );
                    for arq in ativos {
                        let abs_arq = pasta_workspace.join(arq.caminho_relativo.replace('/', std::path::MAIN_SEPARATOR_STR));
                        if abs_arq.is_file() {
                            continue;
                        }
                        let eh_estruturado = arq.caminho_relativo.ends_with(".checklist.json")
                            || arq.caminho_relativo.ends_with(".map.json");
                        let restante = orcamento_total.saturating_sub(inicio_hidratacao.elapsed());
                        if eh_estruturado
                            && arq.tamanho_bytes <= atelier_core::explorador::LIMITE_ESPERA_LAZY_BYTES
                            && !restante.is_zero()
                            && garantir_arquivo_local_com_espera(
                                pasta_workspace,
                                &banc.caminho,
                                &conn,
                                &arq.caminho_relativo,
                                restante.as_millis().min(u64::MAX as u128) as u64,
                            )
                            .is_ok()
                        {
                            continue;
                        }
                        arquivos_remotos.push(json!({
                            "caminho_relativo": arq.caminho_relativo,
                            "tamanho_bytes": arq.tamanho_bytes,
                            "estado_local": arq.estado_local,
                        }));
                    }
                }
                let cks: Vec<Value> = atelier_core::checklist::achar(&base).iter().map(|p| atelier_core::checklist::resumo(p, Some(&base))).collect();
                if !cks.is_empty() {
                    v["checklists"] = json!(cks);
                }
                // os mapas da pasta (*.map.json), resumidos
                let mapas: Vec<Value> = atelier_core::mapa::achar(&base).iter().map(|p| atelier_core::mapa::resumo(p, Some(&base))).collect();
                if !mapas.is_empty() {
                    v["mapas"] = json!(mapas);
                }
                if !arquivos_remotos.is_empty() {
                    v["arquivos_remotos"] = json!(arquivos_remotos);
                }
            }
            Ok(v)
        }
        "criar_documento" => {
            let tipo_id = s(a, "tipo").map(|t| mapa.tipo_id(t)).transpose()?;
            let mut dados = json!({ "titulo": s(a, "titulo").unwrap_or(""), "tipo_id": tipo_id, "autor": autor });
            match s(a, "modelo") {
                Some("") => dados["modelo_id"] = Value::Null,
                Some(m) => {
                    let mid = mapa.esq["modelos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|x| x["nome"].as_str().is_some_and(|n| n.to_lowercase() == m.to_lowercase()) && (tipo_id.is_none() || x["tipo_id"] == json!(tipo_id)))
                        .and_then(|x| x["id"].as_i64())
                        .ok_or_else(|| format!("modelo \"{m}\" não existe para esse tipo"))?;
                    dados["modelo_id"] = json!(mid);
                }
                None => {}
            }
            if let Some(c) = s(a, "corpo") {
                dados["corpo"] = json!(c);
            }
            if let Some(p) = s(a, "pasta") {
                dados["pasta"] = json!(p);
            }
            if let Some(p) = a.get("propriedades") {
                dados["props"] = mapa.props_por_id(&conn, tipo_id, p, a.get("criar_opcoes").and_then(|v| v.as_bool()).unwrap_or(false))?;
            }
            let id = db::criar_item(&conn, &dados).map_err(e)?;
            if a.get("criar_pasta").and_then(|v| v.as_bool()).unwrap_or(false) {
                atelier_core::pastas::criar(&conn, std::path::Path::new(&banc.caminho), &banc.nome, id, autor).map_err(e)?;
            }
            notificar_sync_mcp();
            Ok(mapa.humano(&db::ler_item(&conn, id).map_err(e)?))
        }
        "atualizar_documento" => {
            let id = id_de(&conn, a)?;
            let atual = db::ler_item(&conn, id).map_err(e)?;
            let mut dados = json!({ "autor": autor });
            let mut tipo_id = atual.tipo_id;
            if let Some(t) = s(a, "tipo") {
                tipo_id = Some(mapa.tipo_id(t)?);
                dados["tipo_id"] = json!(tipo_id);
            }
            for campo in ["titulo", "corpo"] {
                if let Some(v) = s(a, campo) {
                    dados[campo] = json!(v);
                }
            }
            if let Some(p) = a.get("pasta") {
                dados["pasta"] = p.clone();
            }
            if let Some(f) = a.get("favorito").and_then(|v| v.as_bool()) {
                dados["favorito"] = json!(f);
            }
            if let Some(p) = a.get("propriedades") {
                dados["props"] = mapa.props_por_id(&conn, tipo_id, p, a.get("criar_opcoes").and_then(|v| v.as_bool()).unwrap_or(false))?;
            }
            db::atualizar_item(&conn, id, &dados).map_err(e)?;
            notificar_sync_mcp();
            Ok(mapa.humano(&db::ler_item(&conn, id).map_err(e)?))
        }
        "editar_trecho" => {
            let id = id_de(&conn, a)?;
            let uma = |v: &Value| -> Option<(String, String, bool)> {
                Some((v.get("de")?.as_str()?.to_string(), v.get("para")?.as_str()?.to_string(), v.get("todas").and_then(|t| t.as_bool()).unwrap_or(false)))
            };
            let trocas: Vec<(String, String, bool)> = match a.get("trocas").and_then(|t| t.as_array()) {
                Some(l) => l.iter().map(|t| uma(t).ok_or("cada troca precisa de de e para")).collect::<Result<_, _>>()?,
                None => uma(a).into_iter().collect(),
            };
            let nota = db::editar_trecho(&conn, id, &trocas, autor).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "trocas": trocas.len(), "linha_do_tempo": nota }))
        }
        "em_lote" => {
            let ops = a.get("operacoes").and_then(|o| o.as_array()).ok_or("mande operacoes: [{ferramenta, argumentos}]")?;
            let mut feitos = vec![];
            for (i, op) in ops.iter().enumerate() {
                let f = op.get("ferramenta").and_then(|f| f.as_str()).unwrap_or("");
                if !["criar_documento", "atualizar_documento", "editar_trecho", "anotar", "relacionar"].contains(&f) {
                    return Ok(json!({ "ok": false, "feitas": feitos, "parou_em": i, "erro": format!("ferramenta \"{f}\" não vale em lote") }));
                }
                match chamar(f, op.get("argumentos").unwrap_or(&Value::Null), autor) {
                    Ok(r) => feitos.push(json!({ "ferramenta": f, "resultado": r })),
                    Err(erro) => return Ok(json!({ "ok": false, "feitas": feitos, "parou_em": i, "erro": erro })),
                }
            }
            Ok(json!({ "ok": true, "feitas": feitos }))
        }
        "consultar" => {
            let sql = match (s(a, "sql").filter(|x| !x.trim().is_empty()), s(a, "nome")) {
                (Some(q), _) => q.to_string(),
                (None, Some(n)) => atelier_core::consultas::por_nome(&conn, n).map_err(e)?.ok_or(format!("não há consulta salva com o nome \"{n}\""))?.1,
                _ => return Err("mande sql (ou o nome de uma consulta salva)".into()),
            };
            let mut r = atelier_core::consultas::rodar(&conn, &sql).map_err(e)?;
            if let Some(nome) = s(a, "salvar_como").filter(|n| !n.trim().is_empty()) {
                let id = atelier_core::consultas::por_nome(&conn, nome).map_err(e)?.map(|x| x.0);
                atelier_core::consultas::salvar(&conn, id, nome, &sql).map_err(e)?;
                notificar_sync_mcp();
                r["salva_como"] = json!(nome);
            }
            Ok(r)
        }
        "consultas" => Ok(json!(atelier_core::consultas::listar(&conn).map_err(e)?)),
        "anotar" => {
            let id = id_de(&conn, a)?;
            let t = s(a, "texto").filter(|t| !t.trim().is_empty()).ok_or("nota vazia")?;
            db::ler_item(&conn, id).map_err(e)?;
            db::anotar(&conn, id, t.trim(), autor).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "item": id, "autor": autor }))
        }
        "relacionar" => {
            let id = id_de(&conn, a)?;
            let para = id_de(&conn, &json!({ "id": a.get("para").cloned().unwrap_or(Value::Null) }))?;
            let pid = mapa.prop(s(a, "propriedade").unwrap_or(""))?["id"].as_i64().unwrap_or(0);
            let remover = a.get("remover").and_then(|v| v.as_bool()).unwrap_or(false);
            db::ligar(&conn, id, pid, para, remover, autor).map_err(e)?;
            notificar_sync_mcp();
            Ok(mapa.humano(&db::ler_item(&conn, id).map_err(e)?))
        }
        "linha_do_tempo" => {
            let hoje = chrono_hoje();
            let de = s(a, "de").map(String::from).unwrap_or(hoje);
            let ate = s(a, "ate").map(String::from).unwrap_or(de.clone());
            let mut props = vec![];
            if let Some(obj) = a.get("filtros").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    let pid = mapa.prop(k)?["id"].as_i64().unwrap_or(0);
                    props.push((pid, vec![v.as_str().map(String::from).unwrap_or_else(|| v.to_string())]));
                }
            }
            let filtro = db::Filtro { tipo_id: s(a, "tipo").map(|t| mapa.tipo_id(t)).transpose()?, props, ..Default::default() };
            let so_notas = a.get("so_notas").and_then(|v| v.as_bool()) == Some(true);
            let ev = db::linha_do_tempo(&conn, &de, &ate, &filtro).map_err(e)?;
            let eventos: Vec<Value> = ev
                .iter()
                .filter(|x| !so_notas || !db::nota_automatica(&x.texto))
                .map(|x| json!({
                    "quando": x.criado_em, "quem": x.autor, "o_que": x.texto,
                    "item": format!("#{} {}", x.codigo, x.titulo), "tipo": mapa.tipo_nome(x.tipo_id),
                }))
                .collect();
            Ok(json!({ "de": de, "ate": ate, "total": eventos.len(), "eventos": eventos }))
        }
        "tela" => {
            // lista temporária: os mesmos campos de criar_visao, com nomes; vai para o app já com ids, e nada se salva
            let traduzida;
            let a = if let Some(l) = a.get("lista").filter(|v| v.is_object()) {
                let mut d = mapa.dados_visao(l)?;
                let mut x = a.clone();
                x["lista"] = json!({ "titulo": s(l, "nome").or(s(l, "titulo")).unwrap_or("Lista"), "icone": s(l, "icone"), "layout": s(l, "layout"),
                    "filtro": d.get("filtro").cloned().unwrap_or(json!({})), "config": d.get_mut("config").map(|c| c.take()).unwrap_or(json!({})) });
                traduzida = x;
                &traduzida
            } else {
                a
            };
            // de um terminal do atelier: a tela faz no workspace desse terminal
            let com_sessao;
            let a = match std::env::var("ATELIER_SESSAO").ok().and_then(|s| s.parse::<u64>().ok()) {
                Some(sessao) if a.is_object() => {
                    let mut x = a.clone();
                    x["sessao"] = json!(sessao);
                    com_sessao = x;
                    &com_sessao
                }
                _ => a,
            };
            let r = post_api("/api/tela", a)?;
            if r["ok"] == true {
                // a resposta inteira: o estado da tela, a pasta aberta...
                Ok(r)
            } else if let Some(e) = r["erro"].as_str() {
                Err(e.to_string())
            } else {
                Err("o app atelier não está aberto (a tela não recebeu o pedido)".into())
            }
        }
        "criar_pasta" => {
            let id = id_de(&conn, a)?;
            let p = atelier_core::pastas::criar(&conn, std::path::Path::new(&banc.caminho), &banc.nome, id, autor).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "pasta": p }))
        }
        "trazer_arquivos" => {
            let id = id_de(&conn, a)?;
            let destino = s(a, "destino").unwrap_or("insumos").to_string();
            let origens: Vec<String> = a
                .get("caminhos")
                .and_then(|v| v.as_array())
                .map(|l| l.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            if origens.is_empty() {
                return Err("informe os caminhos (absolutos) dos arquivos".into());
            }
            let pasta_workspace = std::path::Path::new(&banc.caminho);
            let mut origens_prontas = Vec::with_capacity(origens.len());
            for orig in &origens {
                let resolvido = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, orig)?;
                origens_prontas.push(resolvido.to_string_lossy().into_owned());
            }
            let pasta = atelier_core::pastas::criar(&conn, pasta_workspace, &banc.nome, id, autor).map_err(e)?;
            let nomes = atelier_core::pastas::copiar_para(std::path::Path::new(&pasta), &destino, &origens_prontas).map_err(e)?;
            db::anotar(&conn, id, &format!("Arquivos em {destino}/: {}", nomes.join(", ")), autor).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "pasta": pasta, "destino": destino, "copiados": nomes }))
        }
        "criar_tipo" => {
            let id = db::criar_tipo(&conn, &json!({ "nome": s(a, "nome"), "icone": s(a, "icone") })).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "id": id, "nome": s(a, "nome") }))
        }
        "criar_propriedade" => {
            let opcoes: Vec<Value> = a
                .get("opcoes")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|o| o.as_str())
                .map(|o| json!({ "nome": o, "cor": "gray" }))
                .collect();
            let mut config = Map::new();
            for k in ["inverso", "um_so", "lista", "inteiro", "casas", "formato", "hora", "outro_lado", "expressao"] {
                if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                    config.insert(k.into(), v.clone());
                }
            }
            // relação nova não aparece do outro lado, a não ser que peçam
            if s(a, "especie") == Some("relacao") && !config.contains_key("outro_lado") {
                config.insert("outro_lado".into(), json!(false));
            }
            let config = if s(a, "especie") == Some("lista") {
                db::config_de_lista(&conn, &json!({ "tipos": a.get("lista_tipos"), "relacao": a.get("lista_relacao"), "ordenar": a.get("lista_ordenar") })).map_err(e)?
            } else {
                Value::Object(config)
            };
            let pid = db::criar_propriedade(&conn, &json!({ "nome": s(a, "nome"), "especie": s(a, "especie"), "opcoes": opcoes, "config": config })).map_err(e)?;
            let mut em = vec![];
            for t in a.get("tipos").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|t| t.as_str()) {
                db::tipo_por_propriedade(&conn, mapa.tipo_id(t)?, pid, &json!({})).map_err(e)?;
                em.push(t.to_string());
            }
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "id": pid, "nos_tipos": em }))
        }
        "mudar_propriedade" => {
            let p = mapa.prop(s(a, "propriedade").unwrap_or(""))?.clone();
            let pid = p["id"].as_i64().unwrap_or(0);
            let mut d = json!({});
            if let Some(n) = s(a, "novo_nome") {
                d["nome"] = json!(n);
            }
            if let Some(c) = a.get("config").and_then(|v| v.as_object()) {
                let mut cfg = p["config"].as_object().cloned().unwrap_or_default();
                for (k, v) in c {
                    if v.is_null() {
                        cfg.remove(k);
                    } else {
                        cfg.insert(k.clone(), v.clone());
                    }
                }
                d["config"] = Value::Object(cfg);
            }
            db::atualizar_propriedade(&conn, pid, &d).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "apagar_propriedade" => {
            let pid = mapa.prop(s(a, "propriedade").unwrap_or(""))?["id"].as_i64().unwrap_or(0);
            let n = db::itens_com_valor(&conn, pid).map_err(e)?;
            if a.get("confirmado").and_then(|v| v.as_bool()) != Some(true) {
                return Ok(json!({ "apagado": false, "itens_com_valor": n,
                    "aviso": format!("{n} documentos têm valor nela e vão perdê-lo. Confirme com o usuário e chame de novo com confirmado: true.") }));
            }
            db::apagar_propriedade(&conn, pid).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "apagado": true, "itens_que_perderam_valor": n }))
        }
        "mudar_tipo" => {
            let tid = mapa.tipo_id(s(a, "tipo").unwrap_or(""))?;
            let mut d = json!({});
            if let Some(n) = s(a, "novo_nome") {
                d["nome"] = json!(n);
            }
            if let Some(i) = s(a, "icone") {
                d["icone"] = json!(i);
            }
            db::atualizar_tipo(&conn, tid, &d).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "apagar_tipo" => {
            let tid = mapa.tipo_id(s(a, "tipo").unwrap_or(""))?;
            let n: i64 = conn.query_row("SELECT COUNT(*) FROM itens WHERE tipo_id = ? AND apagado_em IS NULL", [tid], |r| r.get(0)).map_err(|x| x.to_string())?;
            if a.get("confirmado").and_then(|v| v.as_bool()) != Some(true) {
                return Ok(json!({ "apagado": false, "itens_do_tipo": n,
                    "aviso": format!("{n} documentos são deste tipo e vão ficar sem tipo. Confirme com o usuário e chame de novo com confirmado: true.") }));
            }
            db::apagar_tipo(&conn, tid).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "apagado": true, "itens_sem_tipo_agora": n }))
        }
        "mudar_opcao" => {
            let pid = mapa.prop(s(a, "propriedade").unwrap_or(""))?["id"].as_i64().unwrap_or(0);
            let tid = s(a, "tipo").map(|t| mapa.tipo_id(t)).transpose()?;
            let mut d = json!({});
            for (de, para) in [("novo_nome", "nome"), ("cor", "cor"), ("historico", "historico"), ("concluido", "historico"), ("apagar", "apagar")] {
                if let Some(v) = a.get(de) {
                    d[para] = v.clone();
                }
            }
            db::mudar_opcao(&conn, tid, pid, s(a, "opcao").unwrap_or(""), &d).map_err(e)?;
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "ligar_propriedade" => {
            let pid = mapa.prop(s(a, "propriedade").unwrap_or(""))?["id"].as_i64().unwrap_or(0);
            let tid = mapa.tipo_id(s(a, "tipo").unwrap_or(""))?;
            if a.get("remover").and_then(|v| v.as_bool()).unwrap_or(false) {
                db::tipo_tira_propriedade(&conn, tid, pid).map_err(e)?;
            } else {
                db::tipo_por_propriedade(&conn, tid, pid, &json!({})).map_err(e)?;
            }
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "visoes" => {
            let vs = db::listar_visoes(&conn).map_err(e)?;
            Ok(json!({ "visoes": vs.iter().map(|v| json!({
                "nome": v.nome, "layout": v.layout, "grupo": v.grupo, "fixa": v.fixa, "filtro": mapa.filtro_humano(&v.filtro),
                "ordenar": v.config.get("ordenar").map(|o| {
                    let nome = match o["prop"].as_str() { Some("titulo") => "Título".into(), Some("tipo") => "Tipo".into(), Some("atualizado") => "Atualizado".into(), _ => mapa.prop_nome(&o["prop"].to_string()) };
                    json!({ "propriedade": nome, "crescente": o["asc"] })
                }),
                "colunas": v.config.get("colunas").and_then(|c| c.as_array()).map(|c| c.iter().map(|id| mapa.prop_nome(&id.to_string())).collect::<Vec<_>>()),
                "larguras": v.config.get("larguras").and_then(|l| l.as_object()).map(|l| l.iter().map(|(k, px)| {
                    let nome = match k.as_str() { "titulo" => "Título".to_string(), "tipo" => "Tipo".to_string(), "atualizado" => "Atualizado".to_string(), id => mapa.prop_nome(id) };
                    (nome, px.clone())
                }).collect::<Map<_, _>>()),
            })).collect::<Vec<_>>() }))
        }
        "comentarios" => {
            use atelier_core::comentarios as cm;
            use std::path::Path;
            let pasta_workspace = Path::new(&banc.caminho);
            let n = |a: &Value| a.get("id").and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).ok_or("informe o id do comentário (número)".to_string());
            match s(a, "acao").unwrap_or("") {
                "ler" => {
                    if let Some(arq) = s(a, "arquivo") {
                        let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                        let sidecar = format!("{}{}", p.display(), cm::SUFIXO);
                        let _ = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, &sidecar);
                        return Ok(if a.get("todos").and_then(|v| v.as_bool()) == Some(true) { cm::ler(&p) } else { cm::abertos(&p) });
                    }
                    let pasta = match s(a, "pasta") {
                        Some(p) => p.to_string(),
                        None => {
                            let id = id_de(&conn, a)?;
                            db::ler_item(&conn, id).map_err(e)?.pasta.filter(|p| !p.is_empty()).ok_or("o documento não tem pasta")?
                        }
                    };
                    Ok(cm::abertos_na_pasta(Path::new(&pasta)))
                }
                "resolver" => {
                    let arq = s(a, "arquivo").ok_or("informe o arquivo")?;
                    let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                    let sidecar = format!("{}{}", p.display(), cm::SUFIXO);
                    let _ = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, &sidecar);
                    cm::resolver(&p, n(a)?, s(a, "resposta").unwrap_or(""), autor)?;
                    Ok(json!({ "ok": true, "lembrete": "abra o arquivo de novo com `tela` abrir para o usuário ver" }))
                }
                "responder" => {
                    let arq = s(a, "arquivo").ok_or("informe o arquivo")?;
                    let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                    let sidecar = format!("{}{}", p.display(), cm::SUFIXO);
                    let _ = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, &sidecar);
                    cm::responder(&p, n(a)?, s(a, "resposta").unwrap_or(""), autor)?;
                    Ok(json!({ "ok": true }))
                }
                "reabrir" => {
                    let arq = s(a, "arquivo").ok_or("informe o arquivo")?;
                    let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                    let sidecar = format!("{}{}", p.display(), cm::SUFIXO);
                    let _ = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, &sidecar);
                    cm::reabrir(&p, n(a)?)?;
                    Ok(json!({ "ok": true }))
                }
                outra => Err(format!("ação desconhecida: {outra:?} (ler, resolver, responder ou reabrir)")),
            }
        }
        "como_funciona" => Ok(manual(s(a, "assunto"))),
        "checklist" => {
            use atelier_core::checklist as ck;
            use std::path::{Path, PathBuf};
            let pasta_workspace = Path::new(&banc.caminho);
            match s(a, "acao").unwrap_or("") {
                "formato" => Ok(json!({ "formato": ck::FORMATO })),
                "ler" => {
                    if let Some(arq) = s(a, "arquivo") {
                        let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                        return Ok(ck::resumo(&p, p.parent()));
                    }
                    let id = id_de(&conn, a)?;
                    let it = db::ler_item(&conn, id).map_err(e)?;
                    let Some(pasta) = it.pasta.filter(|p| !p.is_empty()) else {
                        return Ok(json!({ "checklists": [], "obs": "o documento não tem pasta" }));
                    };
                    let base = PathBuf::from(&pasta);
                    Ok(json!({ "pasta": pasta, "checklists": ck::achar(&base).iter().map(|p| ck::resumo(p, Some(&base))).collect::<Vec<_>>() }))
                }
                "marcar" => {
                    let arq = s(a, "arquivo").ok_or("informe o arquivo")?;
                    let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                    let passo = s(a, "passo").ok_or("informe o passo (id)")?;
                    let feito = a.get("feito").and_then(|v| v.as_bool()).unwrap_or(true);
                    let pulado = a.get("pulado").and_then(|v| v.as_bool()).unwrap_or(false);
                    ck::marcar(&p, passo, feito, pulado, s(a, "obs"), autor)
                }
                "valor" => {
                    let arq = s(a, "arquivo").ok_or("informe o arquivo")?;
                    let p = garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)?;
                    let chave = s(a, "chave").ok_or("informe a chave")?;
                    let valor = s(a, "valor").ok_or("informe o valor")?;
                    ck::valor(&p, chave, valor, autor)
                }
                outra => Err(format!("ação desconhecida: {outra:?} (formato, ler, marcar ou valor)")),
            }
        }
        "mapa" => {
            use atelier_core::mapa as mp;
            use std::path::{Path, PathBuf};
            let pasta_workspace = Path::new(&banc.caminho);
            let arquivo = || s(a, "arquivo").map(Path::new).ok_or_else(|| "informe o arquivo".to_string());
            let arquivo_local = || -> Result<PathBuf, String> {
                let arq = s(a, "arquivo").ok_or_else(|| "informe o arquivo".to_string())?;
                garantir_arquivo_local(pasta_workspace, &banc.caminho, &conn, arq)
            };
            let objeto = |campo: &str| a.get(campo).filter(|v| v.is_object()).cloned().ok_or_else(|| format!("informe `{campo}` (objeto)"));
            let lista = |campo: &str| -> Result<Option<Vec<Value>>, String> {
                match a.get(campo) {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::Array(l)) => Ok(Some(l.clone())),
                    Some(_) => Err(format!("`{campo}` precisa ser uma lista")),
                }
            };
            match s(a, "acao").unwrap_or("") {
                "formato" => Ok(json!({ "formato": mp::FORMATO })),
                "ler" => {
                    // com arquivo: o mapa inteiro (nós e setas, com os ids para editar), junto das contagens
                    if s(a, "arquivo").is_some() {
                        let p = arquivo_local()?;
                        let doc = mp::ler(&p)?;
                        let mut r = mp::resumo(&p, p.parent());
                        r["nodes"] = doc["nodes"].clone();
                        r["edges"] = doc["edges"].clone();
                        return Ok(r);
                    }
                    let id = id_de(&conn, a)?;
                    let it = db::ler_item(&conn, id).map_err(e)?;
                    let Some(pasta) = it.pasta.filter(|p| !p.is_empty()) else {
                        return Ok(json!({ "mapas": [], "obs": "o documento não tem pasta" }));
                    };
                    let base = PathBuf::from(&pasta);
                    Ok(json!({ "pasta": pasta, "mapas": mp::achar(&base).iter().map(|p| mp::resumo(p, Some(&base))).collect::<Vec<_>>() }))
                }
                "criar" => mp::criar(arquivo()?, s(a, "titulo"), lista("nos")?, lista("setas")?, a.get("sobrescrever").and_then(|v| v.as_bool()).unwrap_or(false)),
                "adicionar_no" => mp::adicionar_no(&arquivo_local()?, objeto("no")?),
                "editar_no" => mp::editar_no(&arquivo_local()?, s(a, "no_id").ok_or("informe no_id")?, objeto("no")?),
                "remover_no" => mp::remover_no(&arquivo_local()?, s(a, "no_id").ok_or("informe no_id")?),
                "adicionar_seta" => mp::adicionar_seta(&arquivo_local()?, objeto("seta")?),
                "editar_seta" => mp::editar_seta(&arquivo_local()?, s(a, "seta_id").ok_or("informe seta_id")?, objeto("seta")?),
                "remover_seta" => mp::remover_seta(&arquivo_local()?, s(a, "seta_id").ok_or("informe seta_id")?),
                "importar_canvas" => mp::importar_canvas(&arquivo_local()?, s(a, "destino").map(Path::new)),
                "aplicar" => mp::aplicar(&arquivo_local()?, lista("operacoes")?.ok_or("informe `operacoes` (lista)")?),
                "exportar_canvas" => mp::exportar_canvas(&arquivo_local()?, s(a, "destino").map(Path::new), a.get("sobrescrever").and_then(|v| v.as_bool()).unwrap_or(false)),
                outra => Err(format!(
                    "ação desconhecida: {outra:?} (formato, ler, criar, adicionar_no, editar_no, remover_no, adicionar_seta, editar_seta, remover_seta, aplicar, importar_canvas ou exportar_canvas)"
                )),
            }
        }
        "buscar_aposentados" => {
            let texto = s(a, "texto").unwrap_or("");
            let limite = a.get("limite").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            atelier_core::aposentar::buscar(std::path::Path::new(&banc.caminho), texto, limite).map_err(e)
        }
        "espaco_em_disco" => {
            use std::path::PathBuf;
            let legivel = |n: u64| if n >= 1 << 30 { format!("{:.1} GB", n as f64 / (1u64 << 30) as f64) } else { format!("{:.0} MB", n as f64 / (1u64 << 20) as f64) };
            if a.get("id").is_some() {
                let id = id_de(&conn, a)?;
                let (pasta, filhos, n) = db::pastas_da_arvore(&conn, id).map_err(e)?;
                let proprio = pasta.as_ref().map(|p| atelier_core::disco::somar_pastas([PathBuf::from(p)])).unwrap_or(0);
                let todos = atelier_core::disco::somar_pastas(pasta.clone().into_iter().chain(filhos).map(PathBuf::from));
                Ok(json!({ "pasta": pasta, "so_ele": legivel(proprio), "com_os_filhos": legivel(todos), "descendentes": n, "bytes": { "so_ele": proprio, "com_os_filhos": todos } }))
            } else {
                let n = atelier_core::disco::somar_pastas([PathBuf::from(&banc.caminho)]);
                Ok(json!({ "workspace": banc.nome, "pasta": banc.caminho, "ocupa": legivel(n), "bytes": n }))
            }
        }
        "criar_visao" => {
            let mut d = mapa.dados_visao(a)?;
            mesclar_config(&mut d, &json!({}));
            d["nome"] = json!(s(a, "nome").unwrap_or("Nova visão"));
            let id = db::criar_visao(&conn, &d).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "id": id }))
        }
        "atualizar_visao" => {
            let id = visao_por_nome(&conn, s(a, "nome").unwrap_or(""))?;
            let mut d = mapa.dados_visao(a)?;
            let antes = db::listar_visoes(&conn).map_err(e)?.into_iter().find(|v| v.id == id).map(|v| v.config).unwrap_or(json!({}));
            mesclar_config(&mut d, &antes);
            if let Some(n) = s(a, "novo_nome") {
                d["nome"] = json!(n);
            }
            db::atualizar_visao(&conn, id, &d).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "apagar_visao" => {
            let id = visao_por_nome(&conn, s(a, "nome").unwrap_or(""))?;
            db::apagar_visao(&conn, id).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(json!({ "ok": true }))
        }
        "apagar_documento" => {
            let id = id_de(&conn, a)?;
            db::apagar_item(&conn, id, autor).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(json!({ "ok": true, "na_lixeira": true }))
        }
        "restaurar_documento" => {
            let id = id_de(&conn, a)?;
            db::restaurar_item(&conn, id, autor).map_err(e)?;
            let _ = post_api("/api/tela", &json!({ "acao": "recarregar" }));
            notificar_sync_mcp();
            Ok(mapa.humano(&db::ler_item(&conn, id).map_err(e)?))
        }
        outro => Err(format!("ferramenta desconhecida: {outro}. Se o usuário precisa disso, registre com nao_consigo.")),
    }
}

fn visao_por_nome(conn: &Connection, nome: &str) -> Result<i64, String> {
    let vs = db::listar_visoes(conn).map_err(|e| e.to_string())?;
    vs.iter()
        .find(|v| v.nome.to_lowercase() == nome.trim().to_lowercase())
        .map(|v| v.id)
        .ok_or_else(|| format!("visão \"{nome}\" não existe (visões: {})", vs.iter().map(|v| v.nome.as_str()).collect::<Vec<_>>().join(", ")))
}

/// O manual que o agente consulta (`como_funciona`): o detalhe de cada assunto, em vez de tudo no texto do servidor.
fn manual(assunto: Option<&str>) -> Value {
    const ASSUNTOS: &[(&str, &str)] = &[
        ("tela", "`tela` mexe no app aberto. abrir: codigo (documento), visao (nome), lista (temporária, não salva), \
tipo, pasta (código do documento: árvore da pasta), arquivo (caminho absoluto), url (site), lixeira. Bancadas: acao \"bancada\" (codigo = a do documento; sem codigo = a do workspace), \"fechar_bancada\", \"renomear_bancada\". Terminal: `raiz: true` abre na pasta raiz do workspace. Vindo de um terminal do \
atelier, tudo acontece na SUA bancada (a do terminal), sem trocar o que o usuário está vendo; abrir o que já está aberto \
traz para a frente e recarrega. `tela` acao \"estado\" mostra o que está aberto (painéis, janelas, ids). painel 0 = \
esquerda, 1 = direita."),
        ("arquivos", "O atelier mostra dentro dele: HTML (com CSS, imagens e scripts relativos à pasta do arquivo), PDF, imagem, \
markdown, texto/código, JSON, CSV, planilha, Word (docx), vídeo e áudio. Para mostrar: `tela` abrir com `arquivo` (caminho \
absoluto). NUNCA o navegador, `start`, `explorer` ou `Invoke-Item`. O que você gera (relatório, slides, página) abre sempre \
no atelier. Depois de mudar o arquivo, peça abrir de novo: ele recarrega."),
        ("sites", "Site (http/https) abre numa aba do atelier: `tela` abrir com `url`. A aba tem um botão para o usuário levar \
ao navegador do sistema, se ele quiser; você não abre o navegador por conta própria. Alguns sites (Google, bancos) não deixam \
ser mostrados dentro de outro app: a aba fica em branco e o usuário usa o botão."),
        ("pastas", "Nunca crie pasta de trabalho por conta própria: `criar_pasta` (ou `criar_documento` com criar_pasta) cria \
itens/<código>-<título>/ com insumos/ (o que entra), artefatos/ (o que sai), rascunho/ e um CLAUDE.md, ligada ao documento. \
Registre o andamento no documento com `anotar`, não em arquivos soltos. Arquivo de fora do workspace (outro projeto, \
Downloads) entra com `trazer_arquivos` (id, caminhos absolutos, destino insumos|artefatos|rascunho): copia sem sobrescrever \
e anota na linha do tempo."),
        ("checklist", "Roteiro de execução com muitos passos é um arquivo <nome>.checklist.json na pasta do documento (a tela \
mostra como checklist e grava o progresso). Leia o formato com `checklist` acao \"formato\" antes de criar. Parâmetros têm \
nome único; `{{chave}}` é trocado no texto e no título do passo; valor secreto vai para o cofre e fica `cofre:<uuid>` (portável entre máquinas; `cofre:<id>` legado continua aceito)."),
        ("mapa", "Quadro livre de nós e setas (personagens e cenas, módulos, fluxos, ideias ligadas) é um arquivo <nome>.map.json \
na pasta do documento; a tela mostra como mapa e o usuário também edita nela. Leia o formato com `mapa` acao \"formato\" antes \
de criar. Mude SEMPRE por ações pontuais (adicionar_no, editar_no, remover_no, adicionar_seta...), que leem o arquivo na hora e \
gravam só o pedido: reescrever o JSON inteiro apaga o que o usuário moveu na tela. Para adicionar ou alterar VÁRIOS nós e setas \
de uma vez, use `aplicar` (operacoes = lista de { acao, no, no_id, seta, seta_id }): uma leitura, uma gravação atômica, \
tudo-ou-nada (erro `operação N: ...` e nada gravado); dê `id` aos nós novos para as setas do lote os usarem. \
Importa e exporta `.canvas` do Obsidian (a exportação recusa um `.canvas` existente sem `sobrescrever: true`). \
Nó `shape` (rect, rounded, ellipse, diamond, plain + fill soft, solid, none) serve para diagramas de caixas e fluxos que o \
usuário edita, com `text`, `group` e `edges`. ILUSTRAÇÃO, DIAGRAMA SVG OU IMAGEM no mapa: crie o arquivo `.svg` (ou \
`.png`/`.jpg`/`.webp`) na pasta do documento (ex.: `insumos/diagrama.svg`) e chame `mapa` acao \"adicionar_no\" com `type: \"file\"` \
e `file` = o caminho relativo: a tela mostra o SVG/imagem limpo e ao vivo no quadro. \
Mostre com `tela` abrir arquivo."),
        ("cofre", "Senha, token ou chave NUNCA ficam em texto (documento, nota, checklist, arquivo): `segredo` acao \"guardar\" \
(ligado ao documento) e cite pelo nome. Para usar: `segredo` acao \"ler\" (o usuário permite na tela); use só no comando, \
sem repetir na conversa. `segredos` lista sem os valores. Ver e copiar segredo o usuário já faz no Cofre."),
        ("comentarios", atelier_core::comentarios::COMO_FUNCIONA),
        ("relacoes", "Ligações entre documentos (pai, bloqueio...) são propriedades da espécie relacao, criadas pelo usuário. \
Use `esquema` para ver quais existem e `relacionar` para ligar. Antes de criar documento, `buscar` para ver se já existe."),
        ("bancada", "Cada documento tem uma bancada (um painel só dele, a mesa interna de abas) e o workspace tem a sua. `tela` acao \"bancada\" com \
codigo abre a do documento. O terminal de um agente vive na bancada onde foi aberto, e o que o agente pede à tela vale ali. Quando o usuário arquiva a bancada, a pasta do documento é aposentada (cold storage): vira um zip em <workspace>/aposentados/<código>-<título>.zip e sai de itens/. Para procurar algo antigo: `buscar_aposentados`. Reabrir a bancada descompacta a pasta de volta."),
        ("workspace", "VOCABULÁRIO (v0.8.0): Workspace é o contêiner de fora (o banco/projeto/pasta: `workspaces`, `trocar_workspace`, `criar_workspace`, links atelier://workspace/<nome>); Bancada é a mesa interna de abas de um documento ou do workspace (`tela` acao \"bancada\", \"fechar_bancada\", \"renomear_bancada\"). Os dois nomes foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos (o atelier://bancada/<nome> antigo continua abrindo workspace; `tela` acao \"workspace\" é aceita como \"bancada\"). `tela` nunca troca de workspace; quem pede a troca é `trocar_workspace` e o usuário aceita na tela."),
    ];
    // plurais e nomes antigos viram o assunto certo ("workspaces" explica o vocabulário novo)
    let assunto = assunto.map(|a| match a.trim().to_lowercase().as_str() {
        "workspaces" => "workspace".to_string(),
        "bancadas" => "bancada".to_string(),
        outro => outro.to_string(),
    });
    match assunto {
        Some(a) if !a.is_empty() => match ASSUNTOS.iter().find(|(n, _)| *n == a || n.starts_with(a.as_str())) {
            Some((n, t)) => json!({ "assunto": n, "texto": t }),
            None => json!({ "erro": format!("assunto desconhecido: {a}"), "assuntos": ASSUNTOS.iter().map(|(n, _)| *n).collect::<Vec<_>>() }),
        },
        _ => json!({ "assuntos": ASSUNTOS.iter().map(|(n, _)| *n).collect::<Vec<_>>(), "dica": "como_funciona com assunto" }),
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn nomes_das_tools() -> Vec<String> {
        ferramentas().as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    fn tool(nome: &str) -> Value {
        ferramentas().as_array().unwrap().iter().find(|t| t["name"] == nome).cloned().unwrap_or_else(|| panic!("tool {nome} ausente"))
    }

    #[test]
    fn tools_list_publica_os_nomes_v080_e_nao_os_antigos() {
        let n = nomes_das_tools();
        for novo in ["workspaces", "trocar_workspace", "criar_workspace", "tela", "como_funciona"] {
            assert!(n.iter().any(|x| x == novo), "falta {novo}");
        }
        for antigo in ["bancadas", "trocar_bancada", "criar_bancada"] {
            assert!(!n.iter().any(|x| x == antigo), "{antigo} não pode ser publicada");
        }
    }

    #[test]
    fn tela_publica_bancada_e_raiz_sem_os_nomes_antigos() {
        let t = tool("tela");
        let props = &t["inputSchema"]["properties"];
        let acoes: Vec<&str> = props["acao"]["enum"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        for a in ["bancada", "fechar_bancada", "renomear_bancada", "estado", "configuracoes"] {
            assert!(acoes.contains(&a), "acao {a} fora do schema");
        }
        for a in ["workspace", "fechar_workspace", "renomear_workspace"] {
            assert!(!acoes.contains(&a), "acao {a} (alias) não deve ser publicada");
        }
        assert_eq!(props["raiz"]["type"], "boolean");
        assert!(props["raiz"]["description"].as_str().unwrap().contains("pasta raiz do workspace"));
        assert!(props.get("bancada").is_none(), "o parâmetro bancada: true do terminal saiu do schema");
        let d = t["description"].as_str().unwrap();
        assert!(d.contains("workspaces") && d.contains("workspace, ") && d.contains("raiz: true"), "{d}");
    }

    #[test]
    fn nomes_antigos_de_conteiner_dao_erro_instrutivo() {
        for (antigo, novo) in [("bancadas", "workspaces"), ("trocar_bancada", "trocar_workspace"), ("criar_bancada", "criar_workspace")] {
            let e = chamar(antigo, &json!({ "nome": "x" }), "Teste").expect_err("não pode executar em silêncio");
            assert!(e.contains(novo) && e.contains("v0.8.0") && e.contains("invertidos"), "{antigo}: {e}");
            assert!(e.contains("acao: \"bancada\"") && e.contains("estado"), "{antigo}: {e}");
        }
    }

    #[test]
    fn terminal_com_bancada_true_manda_usar_raiz() {
        let e = chamar("tela", &json!({ "acao": "terminal", "bancada": true }), "Teste").expect_err("recusa");
        assert!(e.contains("raiz: true") && e.contains("bancada"), "{e}");
        // com `raiz` não há o que recusar (o erro, se houver, é de outra coisa: workspace/app fechado)
        assert!(tela_v080(&json!({ "acao": "terminal", "raiz": true })).is_ok());
        // null conta como ausente
        assert!(tela_v080(&json!({ "acao": "terminal", "bancada": null })).is_ok());
        // fora do terminal, `bancada` não é problema desta checagem
        assert!(tela_v080(&json!({ "acao": "abrir", "bancada": true })).is_ok());
    }

    #[test]
    fn tela_aceita_workspace_como_alias_de_bancada() {
        for (entra, sai) in [("workspace", "bancada"), ("fechar_workspace", "fechar_bancada"), ("renomear_workspace", "renomear_bancada")] {
            let r = tela_v080(&json!({ "acao": entra, "codigo": "abc1234", "nome": "N" })).unwrap();
            assert_eq!(r["acao"], sai);
            assert_eq!(r["codigo"], "abc1234");
            assert_eq!(r["nome"], "N");
        }
        let r = tela_v080(&json!({ "acao": "bancada" })).unwrap();
        assert_eq!(r["acao"], "bancada");
        assert_eq!(tela_v080(&json!({ "acao": "estado" })).unwrap()["acao"], "estado");
    }

    #[test]
    fn instrucoes_usam_o_vocabulario_v080() {
        assert!(INSTRUCOES.contains("atelier://workspace/<nome>"));
        assert!(INSTRUCOES.contains("atelier://bancada/<nome>") && INSTRUCOES.contains("continua abrindo workspace"));
        assert!(INSTRUCOES.contains("Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos."));
        assert!(INSTRUCOES.contains("`trocar_workspace`") && !INSTRUCOES.contains("trocar_bancada"));
        assert!(INSTRUCOES.contains("Os dados ficam no workspace aberto"));
    }

    #[test]
    fn como_funciona_explica_o_vocabulario_novo() {
        for pedido in ["workspace", "workspaces"] {
            let m = manual(Some(pedido));
            assert_eq!(m["assunto"], "workspace", "{pedido}");
            assert!(m["texto"].as_str().unwrap().contains("invertidos"));
        }
        for pedido in ["bancada", "bancadas"] {
            assert_eq!(manual(Some(pedido))["assunto"], "bancada", "{pedido}");
        }
        assert!(manual(None)["assuntos"].as_array().unwrap().iter().any(|a| a == "bancada"));
    }

    #[test]
    fn env_workspace_tem_prioridade_e_bancada_e_so_reserva() {
        assert_eq!(resolver_workspace_env(Some("/w/a"), None).unwrap().as_deref(), Some("/w/a"));
        assert_eq!(resolver_workspace_env(None, Some("/w/b")).unwrap().as_deref(), Some("/w/b"), "fallback legado");
        assert_eq!(resolver_workspace_env(Some("  /w/a "), Some("/w/a")).unwrap().as_deref(), Some("/w/a"), "iguais (após trim) não conflitam");
        assert_eq!(resolver_workspace_env(Some("/w/a"), Some("  ")).unwrap().as_deref(), Some("/w/a"), "vazio não conta");
        assert_eq!(resolver_workspace_env(Some(""), Some("/w/b")).unwrap().as_deref(), Some("/w/b"));
        assert_eq!(resolver_workspace_env(None, None).unwrap(), None);
        assert_eq!(resolver_workspace_env(Some(" "), None).unwrap(), None);
    }

    #[test]
    fn env_workspace_e_bancada_diferentes_dao_erro_claro() {
        let e = resolver_workspace_env(Some("/w/a"), Some("/w/b")).expect_err("conflito");
        assert!(e.contains("ATELIER_WORKSPACE") && e.contains("ATELIER_BANCADA") && e.contains("diferentes"), "{e}");
    }

    #[test]
    fn o_cabecalho_do_workspace_e_o_novo() {
        let c = cabecalho_workspace("/home/x/meu workspace");
        assert!(c.starts_with("x-atelier-workspace: ") && c.ends_with("\r\n") && !c.contains("bancada"), "{c}");
        assert!(c.contains("%20"), "{c}");
    }
}

#[cfg(test)]
mod testes_code_mode {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn nomes(v: &Value) -> Vec<String> {
        v.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }

    /// Tamanho do `tools/list` como vai no fio (o `result` da resposta), em caracteres.
    fn tamanho(modo: Modo) -> usize {
        let mut autor = String::new();
        processar("tools/list", &json!({}), modo, &mut autor).unwrap().to_string().chars().count()
    }

    #[test]
    fn modo_padrao_e_code_e_classico_so_quando_pedido() {
        for v in [None, Some(""), Some("code"), Some("CODE"), Some("1"), Some("qualquer")] {
            assert_eq!(modo_de(v), Modo::Code, "{v:?}");
        }
        for v in ["classico", "Clássico", "CLASSIC", " classic ", "0", "false", "FALSE"] {
            assert_eq!(modo_de(Some(v)), Modo::Classico, "{v}");
        }
    }

    #[test]
    fn resolver_modo_prioriza_env_e_cai_na_config() {
        let nunca = || -> &'static str { panic!("não deveria ler a config") };
        assert_eq!(resolver_modo(Some("classico"), nunca), Modo::Classico);
        assert_eq!(resolver_modo(Some("code"), nunca), Modo::Code);
        assert_eq!(resolver_modo(None, || "classico"), Modo::Classico);
        assert_eq!(resolver_modo(None, || "code"), Modo::Code);
        assert_eq!(resolver_modo(Some("  "), || "classico"), Modo::Classico);
    }

    #[test]
    fn tools_list_code_tem_4_ferramentas_e_cabe_em_3500_chars() {
        let mut autor = String::new();
        let r = processar("tools/list", &json!({}), Modo::Code, &mut autor).unwrap();
        assert_eq!(nomes(&r["tools"]), ["api_doc", "executar", "segredo", "segredos"]);
        let (code, classico) = (tamanho(Modo::Code), tamanho(Modo::Classico));
        eprintln!("tools/list: clássico {classico} chars, code {code} chars ({:.1}% menor)", 100.0 * (1.0 - code as f64 / classico as f64));
        assert!(code < 3_500, "Code Mode com {code} chars");
        assert!((code as f64) < 0.1 * classico as f64, "economia abaixo de 90%: {code} vs {classico}");
        // segredo e segredos saem exatamente como no clássico
        let classicas = ferramentas();
        for n in ["segredo", "segredos"] {
            let a = r["tools"].as_array().unwrap().iter().find(|t| t["name"] == n).unwrap();
            let b = classicas.as_array().unwrap().iter().find(|t| t["name"] == n).unwrap();
            assert_eq!(a, b, "{n} mudou");
        }
        let exec = r["tools"].as_array().unwrap().iter().find(|t| t["name"] == "executar").unwrap();
        let d = exec["description"].as_str().unwrap();
        for op in ["buscar", "ler_documento", "criar_documento", "atualizar_documento", "relacionar", "anotar", "consultar", "checklist"] {
            assert!(d.contains(&format!("{op}(")), "executar não cita {op}");
        }
    }

    #[test]
    fn tools_list_classico_preserva_as_41() {
        let mut autor = String::new();
        let r = processar("tools/list", &json!({}), Modo::Classico, &mut autor).unwrap();
        assert_eq!(r["tools"], ferramentas());
        assert_eq!(r["tools"].as_array().unwrap().len(), 41);
    }

    #[test]
    fn instrucoes_por_modo() {
        let mut autor = String::new();
        let classico = processar("initialize", &json!({ "clientInfo": { "name": "claude-code" } }), Modo::Classico, &mut autor).unwrap();
        assert_eq!(classico["instructions"], INSTRUCOES);
        assert_eq!(autor, "Claude");
        let code = processar("initialize", &json!({}), Modo::Code, &mut autor).unwrap();
        let i = code["instructions"].as_str().unwrap();
        assert!(i.len() < INSTRUCOES.len() / 2, "instruções do Code Mode deviam ser curtas: {}", i.len());
        for trecho in ["`executar`", "`api_doc`", "`segredo`", "`segredos`", "fora do sandbox", "NUNCA ficam em texto", "bancada", "workspace",
            "Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos."] {
            assert!(i.contains(trecho), "falta {trecho:?}");
        }
    }

    #[test]
    fn allowlist_e_as_ferramentas_classicas_menos_os_segredos() {
        let mut esperadas: Vec<String> = nomes(&ferramentas()).into_iter().filter(|n| n != "segredo" && n != "segredos").collect();
        let mut lista: Vec<String> = api_doc::nomes().into_iter().map(String::from).collect();
        assert_eq!(lista.len(), 39);
        esperadas.sort();
        lista.sort();
        assert_eq!(lista, esperadas);
        lista.dedup();
        assert_eq!(lista.len(), 39, "nome repetido na allowlist");
    }

    #[test]
    fn api_doc_sem_topico_por_topico_por_funcao_e_desconhecido() {
        let f = ferramentas();
        let tudo = api_doc::api_doc(None, &f).unwrap();
        assert_eq!(tudo["total"], 39);
        let n: usize = tudo["topicos"].as_object().unwrap().values().map(|l| l.as_array().unwrap().len()).sum();
        assert_eq!(n, 39);
        assert!(tudo["segredos"].as_str().unwrap().contains("fora do sandbox JS"));
        assert_eq!(api_doc::api_doc(Some("tudo"), &f).unwrap(), tudo);
        for t in api_doc::TOPICOS {
            let r = api_doc::api_doc(Some(t), &f).unwrap();
            assert_eq!(r["topico"], *t);
            assert!(r["exemplo"].as_str().unwrap().contains("atelier."), "{t}");
            for func in r["funcoes"].as_array().unwrap() {
                assert!(func["descricao"].is_string(), "{t}: {} sem descrição (nome fora de ferramentas()?)", func["nome"]);
            }
        }
        let esq = api_doc::api_doc(Some("esquema"), &f).unwrap();
        assert!(esq["funcoes"].as_array().unwrap().iter().any(|x| x["nome"] == "criar_propriedade"));
        let cp = api_doc::api_doc(Some("criar_propriedade"), &f).unwrap();
        assert_eq!(cp["topico"], "esquema");
        assert!(cp["assinatura"].as_str().unwrap().starts_with("criar_propriedade("));
        assert_eq!(cp["parametros"]["required"], json!(["nome", "especie"]));
        assert!(cp["descricao"].as_str().unwrap().contains("Espécies"));
        for nome in ["tela", "mapa", "atelier.checklist"] {
            let r = api_doc::api_doc(Some(nome), &f).unwrap();
            assert!(r["parametros"]["properties"]["acao"]["enum"].is_array(), "{nome}");
        }
        for s in ["segredo", "segredos"] {
            let r = api_doc::api_doc(Some(s), &f).unwrap();
            assert_eq!(r["em_atelier"], false);
            assert!(r["nota"].as_str().unwrap().contains("fora do sandbox JS"));
        }
        let e = api_doc::api_doc(Some("astrologia"), &f).unwrap_err();
        assert!(e.contains("tópico desconhecido") && e.contains("documentos") && e.contains("criar_propriedade"), "{e}");
        // e pelo tools/call, em Code Mode
        let mut autor = String::new();
        let r = processar("tools/call", &json!({ "name": "api_doc", "arguments": { "topico": "xyz" } }), Modo::Code, &mut autor).unwrap();
        assert_eq!(r["isError"], true);
    }

    /// Um workspace SQLite temporário, só deste processo de teste (as variáveis de ambiente são globais: os testes que
    /// usam o banco rodam um por vez). `ATELIER_PORTA=1`: nenhuma chamada chega a um app atelier de verdade.
    fn workspace_temporario() -> MutexGuard<'static, ()> {
        static TRAVA: Mutex<()> = Mutex::new(());
        static PRONTO: OnceLock<()> = OnceLock::new();
        let g = TRAVA.lock().unwrap_or_else(|e| e.into_inner());
        PRONTO.get_or_init(|| {
            let base = std::env::temp_dir().join(format!("atelier-teste-code-mode-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let pasta = base.join("ws");
            // SAFETY: feito uma vez, sob a trava; nenhum teste deste binário lê estas variáveis sem passar por aqui
            // (os demais só chegam a elas em caminhos que falham antes de abrir o banco)
            unsafe {
                std::env::set_var("ATELIER_HOME", base.join("home"));
                std::env::set_var("ATELIER_PORTA", "1");
                std::env::set_var("ATELIER_WORKSPACE", &pasta);
                std::env::remove_var("ATELIER_BANCADA");
            }
            let mut cfg = ws::Config::default();
            let w = cfg.acrescentar("teste", pasta.to_str().unwrap()).unwrap();
            cfg.ativa = Some(w.caminho.clone());
            ws::salvar(&cfg).unwrap();
            db::abrir(&ws::banco_da(&w.caminho)).unwrap();
        });
        g
    }

    fn executar_script(codigo: &str) -> Result<Value, String> {
        // tempo folgado: no Windows cada aviso ao app fechado (porta 1) leva ~2 s de connect recusado (e não conta,
        // mas o teste não deve depender disso)
        let lim = code_mode::Limites { tempo: std::time::Duration::from_secs(60), ..Default::default() };
        code_mode::executar(codigo, &api_doc::nomes(), despachante("Teste"), lim)
    }

    #[test]
    fn executar_contra_workspace_sqlite_real() {
        let _g = workspace_temporario();
        let r = executar_script(r#"
            atelier.criar_tipo({ nome: "Capacidade", icone: "🧭" });
            atelier.criar_tipo({ nome: "Fatia", icone: "🍰" });
            atelier.criar_propriedade({ nome: "Pertence a", especie: "relacao", inverso: "Fatias", tipos: ["Fatia"] });
            const cap = atelier.criar_documento({ titulo: "Code Mode no MCP", tipo: "Capacidade", modelo: "" });
            const fatias = [];
            for (const t of ["Sandbox QuickJS", "api_doc", "Bateria de testes"]) {
                const f = atelier.criar_documento({ titulo: t, tipo: "Fatia", modelo: "" });
                atelier.relacionar({ id: f.codigo, para: cap.codigo, propriedade: "Pertence a" });
                fatias.push(f.codigo);
            }
            atelier.anotar({ id: cap.codigo, texto: "3 fatias criadas pelo executar" });
            const achadas = atelier.buscar({ tipo: "Fatia" });
            let erroLer = null, erroAtualizar = null;
            try { atelier.ler_documento({ id: "fffffff" }); } catch (e) { erroLer = e.message; }
            try { atelier.atualizar_documento({ id: "fffffff", titulo: "x" }); } catch (e) { erroAtualizar = e.message; }
            const lido = atelier.ler_documento({ id: cap.codigo });
            const fatia = atelier.ler_documento({ id: fatias[0] });
            return {
                capacidade: cap.codigo,
                fatias,
                achadas: achadas.encontrados,
                titulos: achadas.itens.map(d => d.titulo).sort(),
                erroLer, erroAtualizar,
                notas: (lido.linha_do_tempo || []).map(n => n.texto),
                aponta: fatia.itens_apontados,
                pertence: fatia.propriedades["Pertence a"],
            };
        "#)
        .unwrap();
        let res = &r["resultado"];
        let cap = res["capacidade"].as_str().unwrap();
        assert_eq!(cap.len(), 7, "{r}");
        assert_eq!(res["fatias"].as_array().unwrap().len(), 3);
        assert_eq!(res["achadas"], 3);
        assert_eq!(res["titulos"], json!(["Bateria de testes", "Sandbox QuickJS", "api_doc"]));
        assert!(res["erroLer"].is_string() && res["erroAtualizar"].is_string(), "{r}");
        assert!(res["notas"].as_array().unwrap().iter().any(|n| n == "3 fatias criadas pelo executar"), "{r}");
        assert!(res["aponta"].as_array().unwrap().iter().any(|a| a.as_str().unwrap().contains(cap)), "{r}");
        assert!(res["pertence"].to_string().contains(cap), "{r}");
        // 3 esquema + 4 criar_documento + 3 relacionar + anotar + buscar + 2 com erro + 2 ler
        assert_eq!(r["operacoes"], 16);
        let log: Vec<&str> = r["log"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
        assert_eq!(log.len(), 16);
        assert_eq!(log[3], format!("criar_documento → {cap}"));
        assert!(log.contains(&"buscar → 3 docs"), "{log:?}");
        assert!(log.iter().any(|l| l.starts_with("ler_documento(fffffff) → erro:")), "{log:?}");
        assert!(log.iter().any(|l| l.starts_with("atualizar_documento(fffffff) → erro:")), "{log:?}");
        assert!(log.contains(&format!("anotar({cap}) → ok").as_str()), "{log:?}");
        // o que o script gravou está no banco de verdade (a ferramenta clássica vê)
        let b = chamar("buscar", &json!({ "tipo": "Capacidade" }), "Teste").unwrap();
        assert_eq!(b["encontrados"], 1, "{b}");
        assert_eq!(b["itens"][0]["codigo"], cap);
        // e a nota saiu assinada pelo autor do servidor
        let lido = chamar("ler_documento", &json!({ "id": cap, "so_notas": true }), "Teste").unwrap();
        assert!(lido["linha_do_tempo"].to_string().contains("Teste"), "{lido}");
    }

    #[test]
    fn tools_call_classico_continua_valendo_em_code_mode() {
        let _g = workspace_temporario();
        let mut autor = String::from("Teste");
        for (nome, args) in [("esquema", json!({})), ("buscar", json!({ "texto": "nada-assim" }))] {
            let r = processar("tools/call", &json!({ "name": nome, "arguments": args }), Modo::Code, &mut autor).unwrap();
            assert!(r.get("isError").is_none(), "{nome}: {r}");
            let v: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
            assert!(v.is_object(), "{nome}: {v}");
        }
        // executar pelo tools/call, com o envelope MCP
        let r = processar("tools/call", &json!({ "name": "executar", "arguments": { "codigo": "return atelier.buscar({ texto: 'nada-assim' }).encontrados;" } }), Modo::Code, &mut autor).unwrap();
        assert!(r.get("isError").is_none(), "{r}");
        let v: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(v["resultado"], 0);
        assert_eq!(v["log"], json!(["buscar → 0 docs"]));
        // erro no script vira isError, com o que já foi feito
        let r = processar("tools/call", &json!({ "name": "executar", "arguments": { "codigo": "atelier.esquema(); throw new Error('parei');" } }), Modo::Code, &mut autor).unwrap();
        assert_eq!(r["isError"], true);
        let t = r["content"][0]["text"].as_str().unwrap();
        assert!(t.contains("parei") && t.contains("esquema → ok"), "{t}");
        // sem código
        let r = processar("tools/call", &json!({ "name": "executar", "arguments": {} }), Modo::Code, &mut autor).unwrap();
        assert_eq!(r["isError"], true);
    }
}
