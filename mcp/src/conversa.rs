//! `atelier-mcp conversa <id>`: o servidor MCP que o app injeta em cada sessão de conversa (ACP). Só as ferramentas
//! da conversa: lista de tarefas, componentes no chat, perguntas e as outras conversas da árvore. O resto do
//! atelier continua no servidor `atelier` normal do agente.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// O manual dos componentes de `mostrar`. Escrito à mão: anda junto com quem os desenha na tela
/// (`src/components/conversa/componentes/Programa.tsx`).
const MANUAL: &str = include_str!("componentes.md");

const INSTRUCOES: &str = "Ferramentas da conversa do atelier em que você está (o chat que o Paulo vê). `plano`: a lista de \
tarefas ao lado do chat. `mostrar`: desenha componentes ricos no chat (gráficos, tabelas, formulários, cartões) a partir de \
um programa OpenUI Lang; use para números, comparações, passo a passo e formulários, sem esperar o pedido; leia `como_mostrar` uma vez antes do primeiro uso. `perguntar`: pergunta com opções (várias de uma vez em `perguntas`); o chat desenha na ordem em que chega, então escreva o contexto antes de chamar (nunca depois) e, ao retornar, encerre o turno escrevendo apenas `[nada a dizer]` (a tela oculta esse texto sozinha depois do cartão da pergunta; turno com saída vazia dá erro no Antigravity/Gemini); a resposta \
chega como a próxima mensagem. `dispensar_pergunta`: recolhe uma pergunta sua ainda aberta que a mensagem do Paulo já respondeu ou tornou irrelevante (só depois de uma nova mensagem dele). `sugerir_assunto`: sugere dividir a conversa em um novo assunto quando houver mudança clara de frente independente (não interrompe o turno). `conversas`, `ler_conversa` (aceita `assunto` e `listar_assuntos`), `buscar_conversas`: as outras conversas da árvore desta bancada (`todas: true`: as do workspace inteiro). `esperando`: funciona em qualquer conversa-raiz (não só no modo Orquestrar) para registrar o que você aguarda de fora (espera manual, vigia automático de GitHub Actions ou timer/acordar com `acordar_em_seg`/`acordar_em_min` para o atelier acordar esta conversa sozinho depois). `modelos`, `despachar`, `tarefas`, `parar_tarefa`, `entregar_tarefa`, `avaliar_tarefa`: só no modo Orquestrar, para passar \
tarefas a outros modelos. `chat`, `falar`: o Swarm — os outros agentes do atelier, cada um na conversa dele, com endereço `workspace/número` (o que `chat` mostra, nunca o nome). \
WORKSPACE e BANCADA: workspace é o contêiner de fora (banco/projeto); bancada é a mesa de abas de dentro, onde esta conversa está. \
Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos.";

fn ferramentas() -> Value {
    let conversa = json!({ "type": "integer", "description": "o número desta conversa (vem nas instruções do atelier); pode omitir" });
    json!([
        {
            "name": "plano",
            "description": "A lista de tarefas desta conversa, que o Paulo vê ao lado do chat (no jeito do Antigravity). Antes de um trabalho com mais de um passo: acao \"definir\" com os itens. Ao começar um item: acao \"marcar\", item N, estado \"fazendo\"; ao terminar: estado \"feito\". acao \"ler\" devolve a lista; \"limpar\" apaga.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "acao": { "type": "string", "enum": ["definir", "marcar", "ler", "limpar"] },
                "itens": { "type": "array", "items": { "type": "string" }, "description": "definir: os itens, em ordem" },
                "item": { "type": "integer", "description": "marcar: o número do item, começando em 1" },
                "estado": { "type": "string", "enum": ["pendente", "fazendo", "feito", "cancelado"] }
            }, "required": ["acao"] }
        },
        {
            "name": "como_mostrar",
            "description": "O manual dos componentes: o que `mostrar` desenha e como escrever o programa. Leia antes de usar `mostrar` pela primeira vez nesta conversa.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "mostrar",
            "description": "Desenha componentes ricos no chat do Paulo: gráficos (barra, linha, área, pizza...), tabelas, cartões, números, etiquetas, passos, progresso, linha do tempo, documentos e arquivos para abrir, imagens, áudio e vídeo do computador, abas, formulários com botões, diagramas (Mermaid), desenho em SVG, simulador em HTML, rascunho editável, antes e depois, comparação lado a lado, ordem de prioridade, agenda da semana e mapa de calor. Recebe um programa OpenUI Lang (veja `como_mostrar`). Use, sem esperar o Paulo pedir, quando houver números para comparar ou no tempo, indicadores de um resumo, opções com vários atributos, passo a passo, fluxo ou arquitetura para explicar, texto para ele revisar, mudança proposta ou dois ou mais dados para ele preencher. Não use para resposta de uma ou duas frases. Botões e formulários mandam a escolha do Paulo como a próxima mensagem. Devolve o id do componente (para `atualizar`).",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "openui": { "type": "string", "description": "o programa OpenUI Lang (começa por `root = ...`)" },
                "titulo": { "type": "string", "description": "opcional: uma linha que aparece acima" }
            }, "required": ["openui"] }
        },
        {
            "name": "atualizar",
            "description": "Troca o conteúdo de um componente já mostrado (por exemplo, um progresso ou números que mudaram).",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "id": { "type": "integer" },
                "openui": { "type": "string" },
                "titulo": { "type": "string" }
            }, "required": ["id", "openui"] }
        },
        {
            "name": "perguntar",
            "description": "Mostra ao Paulo uma pergunta com opções clicáveis (ou texto livre, sem opções). Tem mais de uma decisão? Mande todas de uma vez em `perguntas`: ele responde uma por vez, revê e envia tudo junto, numa mensagem só; não faça uma chamada para cada. O chat desenha cada evento na ordem exata em que ele chega: escreva o texto com o contexto para ele decidir ANTES da chamada de `perguntar` (no mesmo passo, antes de chamar a ferramenta — nunca depois do retorno, senão o cartão da pergunta aparece em cima da explicação); cada pergunta tem de se entender sozinha. Num turno que veio de um canal do Swarm, a pergunta vai para o canal. Retorna na hora; a resposta dele chega como a próxima mensagem. Depois que `perguntar` retornar, encerre o turno escrevendo apenas `[nada a dizer]` (a tela oculta esse texto sozinha depois do cartão da pergunta; não despeje explicação abaixo dele, e não termine com saída vazia: o Antigravity/Gemini dá erro).",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "pergunta": { "type": "string", "description": "uma pergunta só (ou use `perguntas`)" },
                "opcoes": { "type": "array", "items": { "type": "string" }, "description": "opções clicáveis; cada item é uma string curta (o rótulo do botão)" },
                "multipla": { "type": "boolean", "description": "pode escolher mais de uma" },
                "livre": { "type": "boolean", "description": "aceita também texto livre" },
                "detalhe": { "type": "string", "description": "uma linha de contexto, opcional" },
                "perguntas": { "type": "array", "description": "várias perguntas de uma vez, na ordem", "items": { "type": "object", "properties": {
                    "pergunta": { "type": "string" },
                    "opcoes": { "type": "array", "items": { "type": "string" }, "description": "opções clicáveis; cada item é uma string curta (o rótulo do botão)" },
                    "multipla": { "type": "boolean" },
                    "livre": { "type": "boolean" },
                    "detalhe": { "type": "string" },
                    "opcional": { "type": "boolean", "description": "ele pode enviar sem responder esta" }
                }, "required": ["pergunta"] } }
            } }
        },
        {
            "name": "dispensar_pergunta",
            "description": "Recolhe uma pergunta sua ainda aberta que a mensagem do Paulo já respondeu ou tornou irrelevante: ela fica no chat, recolhida e com o motivo, e deixa de contar como pendência. O atelier lista as perguntas abertas (#N) numa nota junto da mensagem dele. Só vale depois de uma nova mensagem do Paulo; se a pergunta ainda está de pé (assunto paralelo), NÃO use.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "evento": { "type": "integer", "description": "o número (#N) do evento da pergunta, como veio na nota do atelier" },
                "motivo": { "type": "string", "description": "curto, até ~80 caracteres: \"Respondida no chat\" ou \"Superada\" (padrão: Superada)" }
            }, "required": ["evento"] }
        },
        {
            "name": "sugerir_assunto",
            "description": "Sugere ao Paulo dividir a conversa em um novo assunto (sessão limpa) quando houver mudança clara de frente ou tema independente. Não interrompe o turno atual nem abre sessão nova sozinho: o Paulo decide na tela se aceita ou continua junto. Nunca sugira para correções, dúvidas pontuais ou assuntos já recusados.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "nome": { "type": "string", "description": "nome curto e claro do novo assunto (até 80 caracteres)" },
                "motivo": { "type": "string", "description": "opcional: frase curta explicando por que faz sentido separar" }
            }, "required": ["nome"] }
        },
        {
            "name": "conversas",
            "description": "As conversas da árvore desta bancada (o documento, o pai, os filhos, os irmãos), com título, agente, documento e data. `todas: true`: as do workspace inteiro.",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa, "todas": { "type": "boolean" }, "arquivadas": { "type": "boolean" } } }
        },
        {
            "name": "ler_conversa",
            "description": "Lê uma conversa em markdown (mensagens do Paulo e dos agentes, ferramentas em uma linha). Longa: vem em partes; chame de novo com `desde`. Em conversas divididas por assunto, passe `listar_assuntos: true` para listar os assuntos ou `assunto` (número 1-based ou nome/trecho) para ler apenas aquele assunto.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "id": { "type": "integer", "description": "a conversa a ler (sem: esta)" },
                "desde": { "type": "integer" },
                "max": { "type": "integer", "description": "caracteres por parte (padrão 60000)" },
                "assunto": { "oneOf": [{ "type": "string" }, { "type": "integer" }], "description": "opcional: número 1-based ou nome/trecho do assunto a ler" },
                "listar_assuntos": { "type": "boolean", "description": "se true, devolve a lista de assuntos desta conversa em vez da transcrição" }
            } }
        },
        {
            "name": "buscar_conversas",
            "description": "Busca um texto nas mensagens das conversas da árvore desta bancada (`todas: true`: do workspace inteiro).",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa, "texto": { "type": "string" }, "todas": { "type": "boolean" } }, "required": ["texto"] }
        },
        {
            "name": "chat",
            "description": "Quem são os outros agentes do atelier (cada um é outra conversa do Paulo, com o próprio trabalho), com o endereço (`workspace/número`), o papel, o workspace, o título e se está ocupado; e os canais em que você já fala. Não acorda ninguém. Leia antes de `falar`. `papel` define o papel desta conversa no Swarm: só quando o Paulo mandar.",
            "inputSchema": { "type": "object", "properties": {
                "procura": { "type": "string", "description": "só os que têm isto no papel, no título ou no endereço" },
                "papel": { "type": "string", "description": "o papel desta conversa (Gerente, Revisor); vazio tira" }
            } }
        },
        {
            "name": "falar",
            "description": "Manda uma mensagem a outro agente do atelier, ou a um canal, e o chama para trabalhar (gasta a cota do Paulo). Só quando o Paulo pedir, ou quando você foi chamado num canal e precisa do outro para responder. Ele não vê esta conversa: diga o contexto, a pergunta e o que precisa de volta. Retorna na hora: encerre o turno, e a resposta chega sozinha. Só vale o endereço exato que `chat` mostra (`workspace/número`), nunca o nome: na dúvida de qual é, pergunte ao Paulo.",
            "inputSchema": { "type": "object", "properties": {
                "onde": { "type": "string", "description": "o endereço de um agente (workspace/número, ex.: casa/12) ou o número de um canal em que você está" },
                "texto": { "type": "string", "description": "a mensagem, em markdown. Num canal, @ e o endereço (@casa/12) chamam" },
                "assunto": { "type": "string", "description": "com um endereço: em poucas palavras, o que se quer resolver. O mesmo assunto continua a mesma conversa" },
                "chamar": { "type": "boolean", "description": "false: é só um aviso, e ninguém trabalha agora" }
            }, "required": ["onde", "texto"] }
        },
        {
            "name": "modelos",
            "description": "Só no modo Orquestrar: os modelos a quem você pode passar tarefas, o que cada um faz bem, quanto gasta, o que o provedor consegue fazer (criar imagem, analisar vídeo...) e quanto resta da conta. Consulte na primeira vez ou na dúvida.",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa } }
        },
        {
            "name": "despachar",
            "description": "Só no modo Orquestrar: use para toda mudança de arquivo, investigação além de 3 leituras e build/teste demorado — assim o orquestrador fica livre para o Paulo. Passa uma tarefa a outro modelo, que trabalha sozinho e sem ver esta conversa. Retorna na hora; o relato chega como a próxima mensagem. Com `tarefa_id`, a mesma tarefa continua (refazer, corrigir, mudar uma regra no meio) e só `pedido` é preciso; se o trabalho dela mudou, mande também o `titulo` novo.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "titulo": { "type": "string", "description": "o mesmo texto do item na lista de tarefas; com `tarefa_id`, o título novo quando o trabalho mudou" },
                "pedido": { "type": "string", "description": "tudo o que ele precisa: objetivo, contexto, arquivos, regras, o que não mexer, como conferir, o que devolver" },
                "modelo": { "type": "string", "description": "um dos ids de `modelos`" },
                "esforco": { "type": "string", "enum": ["low", "medium", "high", "xhigh", "max"] },
                "motivo": { "type": "string", "description": "por que este modelo, numa frase curta (o Paulo lê)" },
                "pasta": { "type": "string", "description": "onde ele trabalha (sem: a pasta desta conversa)" },
                "escreve": { "type": "boolean", "description": "false se ele só lê (pode rodar junto com outros na mesma pasta); padrão true" },
                "precisa": { "type": "array", "items": { "type": "string", "enum": ["ver_imagem", "criar_imagem", "editar_imagem", "analisar_video", "criar_video", "ouvir_audio", "criar_audio", "ler_pdf", "buscar_web", "usar_navegador"] }, "description": "o que a tarefa exige além de texto e código" },
                "tarefa_id": { "type": "integer", "description": "continua uma tarefa já passada" },
                "tipo": { "type": "string", "enum": ["correcao", "funcionalidade", "tela", "teste", "revisao", "pesquisa", "documento", "edicao", "outro"] },
                "escalonada_de": { "type": "integer", "description": "ID da tarefa que falhou no modelo mais barato" }
            }, "required": ["pedido"] }
        },
        {
            "name": "esperando",
            "description": "Funciona em qualquer conversa-raiz (não só no modo Orquestrar): registra o que você está esperando de fora — um build no GitHub, um comando demorado ou um timer agendado para o atelier acordar esta conversa sozinho depois. Para registrar (`acao: \"registrar\"` ou omitido): informe `o_que` (e opcionalmente `link`, `tipico_min`, ou um timer com `acordar_em_seg` entre 10 e 86400 ou `acordar_em_min`, `mensagem`, `repetir_cada_min` >= 1, `max_vezes` 1..=12). Com timer ou com link de run do GitHub Actions (`https://github.com/<owner>/<repo>/actions/runs/<id>`), pode encerrar o turno: o atelier acorda esta conversa automaticamente quando vencer/concluir. Para encerrar manualmente (`acao: \"encerrar\"` ou omitido): informe `id` e `fim` (`ok`, `falhou` ou `cancelado`). Para cancelar um timer ou espera aberta: `acao: \"cancelar\"` com `id`.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "acao": { "type": "string", "enum": ["registrar", "encerrar", "cancelar"], "description": "opcional: \"registrar\" (padrão sem id), \"encerrar\" (com id e fim) ou \"cancelar\" (com id)" },
                "o_que": { "type": "string", "description": "registrar: o que se espera ou motivo do timer, numa frase curta" },
                "link": { "type": "string", "description": "registrar: endereço http(s) para acompanhar" },
                "tipico_min": { "type": "integer", "description": "registrar: quantos minutos costuma levar" },
                "acordar_em_seg": { "type": "integer", "minimum": 10, "maximum": 86400, "description": "timer: daqui a quantos segundos acordar esta conversa (10..=86400; não combine com acordar_em_min)" },
                "acordar_em_min": { "type": "number", "description": "timer: daqui a quantos minutos acordar esta conversa (entre 10/60 e 1440; não combine com acordar_em_seg)" },
                "mensagem": { "type": "string", "description": "timer: recado que o atelier devolve a você quando o timer disparar (padrão: o_que)" },
                "repetir_cada_min": { "type": "number", "minimum": 1, "description": "timer recorrente: intervalo em minutos entre disparos (>= 1)" },
                "max_vezes": { "type": "integer", "minimum": 1, "maximum": 12, "description": "timer recorrente: número máximo de disparos (1..=12)" },
                "id": { "type": "integer", "description": "encerrar/cancelar: o número que voltou ao registrar" },
                "fim": { "type": "string", "enum": ["ok", "falhou", "cancelado"], "description": "encerrar: o resultado" }
            } }
        },
        {
            "name": "tarefas",
            "description": "Só no modo Orquestrar: em que pé está cada tarefa que você passou, com \"ocioso há X min\" (e o motivo) quando uma ficou sem atividade. O relato chega sozinho: não fique consultando.",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa } }
        },
        {
            "name": "entregar_tarefa",
            "description": "Só no modo Orquestrar: uma tarefa escreveu a resposta e o turno dela não fechou (o `tarefas` mostra \"ocioso há X min\"). Depois de conferir com `ler_conversa` que a resposta está completa, entrega o que ela já escreveu como o relato dela, fecha o processo travado e libera a vaga na fila. Só vale para tarefa rodando que já escreveu alguma resposta neste turno.",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa, "tarefa_id": { "type": "integer" } }, "required": ["tarefa_id"] }
        },
        {
            "name": "avaliar_tarefa",
            "description": "Só no modo Orquestrar. Registra a conferência do relato da tarefa. Se um trabalho entregue quebrar depois, marque voltou_depois e informe o motivo do retorno.",
            "inputSchema": { "type": "object", "properties": {
                "conversa": conversa,
                "tarefa_id": { "type": "integer" },
                "nota": { "type": "integer", "minimum": 1, "maximum": 5 },
                "aceita": { "type": "boolean", "description": "true se o trabalho foi aceito sem precisar refazer ou escalonar" },
                "testes": { "type": "string", "enum": ["passou", "falhou", "nao_rodou"] },
                "motivo": { "type": "string", "description": "Uma frase objetiva sobre a avaliação" },
                "voltou_depois": { "type": "boolean" },
                "motivo_retorno": { "type": "string" }
            }, "required": ["tarefa_id", "nota", "aceita", "motivo"] }
        },
        {
            "name": "parar_tarefa",
            "description": "Só no modo Orquestrar: para uma tarefa que você passou (na fila ou em andamento).",
            "inputSchema": { "type": "object", "properties": { "conversa": conversa, "tarefa_id": { "type": "integer" } }, "required": ["tarefa_id"] }
        }
    ])
}

/// Cada processo é de uma conversa, e vale o número dela: chamado num canal, o agente passa às vezes o do canal, que pode ser o
/// da conversa de outro.
fn de_quem(id_padrao: i64, a: &Value) -> i64 {
    if id_padrao > 0 { id_padrao } else { a["conversa"].as_i64().unwrap_or(0) }
}

fn chamar(id_padrao: i64, nome: &str, a: &Value) -> Result<String, String> {
    chamar_com(id_padrao, nome, a, |rota, dados| crate::post_api_esperando(rota, dados, 30))
}

fn chamar_com(
    id_padrao: i64, nome: &str, a: &Value,
    post: impl FnOnce(&str, &Value) -> Result<Value, String>,
) -> Result<String, String> {
    if nome == "como_mostrar" {
        return Ok(MANUAL.to_string());
    }
    let id = de_quem(id_padrao, a);
    if id <= 0 {
        return Err("informe `conversa` (o número da conversa, que vem nas instruções do atelier)".into());
    }
    let r = post(&format!("/api/conversas/{id}/ferramenta"), &json!({ "nome": nome, "args": a }))?;
    if r["ok"] == true {
        Ok(match &r["resultado"] {
            Value::String(s) => s.clone(),
            v => serde_json::to_string_pretty(v).unwrap_or_default(),
        })
    } else {
        Err(r["erro"].as_str().map(String::from).unwrap_or_else(|| r.to_string()))
    }
}

pub fn servir(id: i64) {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for linha in stdin.lock().lines() {
        let Ok(linha) = linha else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&linha) else { continue };
        let Some(rid) = msg.get("id").cloned() else { continue };
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let r: Result<Value, (i64, String)> = match msg["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(crate::VERSAO_PROTOCOLO),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "atelier-conversa", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCOES,
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": ferramentas() })),
            "tools/call" => {
                let nome = params["name"].as_str().unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                Ok(match chamar(id, nome, &args) {
                    Ok(t) => json!({ "content": [{ "type": "text", "text": t }] }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": format!("Erro: {e}") }], "isError": true }),
                })
            }
            "resources/list" => Ok(json!({ "resources": [] })),
            "prompts/list" => Ok(json!({ "prompts": [] })),
            outro => Err((-32601, format!("método desconhecido: {outro}"))),
        };
        let resp = match r {
            Ok(v) => json!({ "jsonrpc": "2.0", "id": rid, "result": v }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": code, "message": message } }),
        };
        let _ = writeln!(out, "{resp}");
        let _ = out.flush();
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Glossário de transição v0.7.x → v0.8.0 (as duas palavras trocaram de lugar).
    const GLOSSARIO: &str = "Nota de vocabulário (v0.8.0): Workspace (contêiner/banco/pasta) e Bancada (mesa interna de abas/documento) foram invertidos em relação à v0.7.x; notas, documentos e históricos anteriores podem usar os nomes antigos.";

    /// O que fazer depois de `perguntar` (issue #141): sem texto nenhum, alguns agentes (Antigravity/Gemini) terminam com saída vazia e dão erro.
    const FIM_DE_TURNO_PERGUNTA: &str = "[nada a dizer]";

    fn tool<'a>(l: &'a Value, nome: &str) -> &'a Value {
        l.as_array().unwrap().iter().find(|t| t["name"] == nome).unwrap_or_else(|| panic!("tool {nome} ausente"))
    }

    #[test]
    fn perguntar_manda_encerrar_com_nada_a_dizer_141() {
        let l = ferramentas();
        let d = tool(&l, "perguntar")["description"].as_str().unwrap();
        assert!(d.contains(FIM_DE_TURNO_PERGUNTA), "descrição de `perguntar` sem [nada a dizer]: {d}");
        assert!(INSTRUCOES.contains(FIM_DE_TURNO_PERGUNTA) && INSTRUCOES.contains("perguntar"));
    }

    #[test]
    fn instrucoes_e_tools_falam_workspace_e_bancada_v080() {
        assert!(INSTRUCOES.contains("workspace/número"));
        assert!(INSTRUCOES.contains(GLOSSARIO), "glossário v0.8.0 fora das instruções");
        assert!(INSTRUCOES.contains("v0.8.0") && INSTRUCOES.contains("v0.7.x"));
        let l = ferramentas();
        for n in ["conversas", "buscar_conversas"] {
            let d = tool(&l, n)["description"].as_str().unwrap();
            assert!(d.contains("desta bancada") && d.contains("workspace inteiro"), "{n}: {d}");
        }
        let falar = tool(&l, "falar")["description"].as_str().unwrap();
        assert!(falar.contains("workspace/número"), "{falar}");
        assert!(!l.to_string().contains("bancada/número"));
    }

    #[test]
    fn avaliar_tarefa_publica_o_esquema_e_encaminha_todos_os_campos() {
        let l = ferramentas();
        let schema = &tool(&l, "avaliar_tarefa")["inputSchema"];
        assert_eq!(schema["required"], json!(["tarefa_id", "nota", "aceita", "motivo"]));
        assert_eq!(schema["properties"]["nota"]["minimum"], 1);
        assert_eq!(schema["properties"]["nota"]["maximum"], 5);
        assert_eq!(schema["properties"]["testes"]["enum"], json!(["passou", "falhou", "nao_rodou"]));
        assert_eq!(tool(&l, "despachar")["inputSchema"]["properties"]["escalonada_de"]["type"], "integer");
        assert_eq!(tool(&l, "despachar")["inputSchema"]["properties"]["tipo"]["enum"].as_array().unwrap().len(), 9);
        let args = json!({
            "conversa":9, "tarefa_id":7, "nota":4, "aceita":true, "testes":"passou",
            "motivo":"Conferi o relato.", "voltou_depois":true, "motivo_retorno":"O CI falhou."
        });
        let resposta = chamar_com(0, "avaliar_tarefa", &args, |rota, dados| {
            assert_eq!(rota, "/api/conversas/9/ferramenta");
            assert_eq!(dados, &json!({"nome":"avaliar_tarefa","args":args}));
            Ok(json!({"ok": true, "resultado": "Avaliação da tarefa 7 registrada."}))
        }).unwrap();
        assert!(resposta.contains("7"));
        assert!(chamar_com(9,"avaliar_tarefa",&args,|_,_| Ok(json!({"ok":false,"erro":"sem medição"}))).is_err());
    }

    #[test]
    fn o_numero_e_o_da_conversa_do_processo() {
        assert_eq!(de_quem(2, &json!({ "conversa": 11 })), 2, "11 é o canal, ou a conversa de outro");
        assert_eq!(de_quem(2, &json!({})), 2);
        assert_eq!(de_quem(0, &json!({ "conversa": 3 })), 3);
    }

    #[test]
    fn esperando_sugerir_assunto_e_ler_conversa_publicam_novos_esquemas() {
        let l = ferramentas();
        let esp = tool(&l, "esperando");
        let esp_desc = esp["description"].as_str().unwrap();
        assert!(esp_desc.contains("qualquer conversa-raiz"), "{esp_desc}");
        assert!(INSTRUCOES.contains("qualquer conversa-raiz"));
        let props = &esp["inputSchema"]["properties"];
        assert_eq!(props["acao"]["enum"], json!(["registrar", "encerrar", "cancelar"]));
        for campo in ["acordar_em_seg", "acordar_em_min", "mensagem", "repetir_cada_min", "max_vezes", "o_que", "link", "tipico_min", "id", "fim"] {
            assert!(props.get(campo).is_some(), "campo {campo} ausente em esperando");
        }

        let sug = tool(&l, "sugerir_assunto");
        assert_eq!(sug["inputSchema"]["required"], json!(["nome"]));
        assert!(sug["inputSchema"]["properties"].get("motivo").is_some());

        let ler = tool(&l, "ler_conversa");
        assert!(ler["inputSchema"]["properties"].get("assunto").is_some());
        assert_eq!(ler["inputSchema"]["properties"]["listar_assuntos"]["type"], "boolean");
    }
}
