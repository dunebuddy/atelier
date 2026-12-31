// Testes unitários do índice de busca das Configurações (src/buscaConfig.ts).
// Roda direto com Node/Bun (transpila via bun ou node --experimental-strip-types).
import assert from "node:assert/strict";
import { buscarConfig, normalizarTexto } from "../src/buscaConfig.ts";

let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

console.log("teste-busca-config:");

teste("normaliza acentos, maiúsculas e espaços extras", () => {
  assert.equal(normalizarTexto("  Notificação   RÁPIDA  "), "notificacao rapida");
  assert.equal(normalizarTexto("Aparência & Automação"), "aparencia & automacao");
});

teste("consulta vazia retorna lista vazia", () => {
  assert.deepEqual(buscarConfig(""), []);
  assert.deepEqual(buscarConfig("   "), []);
});

teste("busca por sinônimos de fonte/letra/tipografia acha Terminal e Aparência", () => {
  for (const termo of ["fonte", "letra", "tipografia"]) {
    const r = buscarConfig(termo);
    const secoes = new Set(r.map((x) => x.secao));
    assert.ok(secoes.has("terminal"), `'${termo}' deveria achar terminal`);
    assert.ok(secoes.has("aparencia"), `'${termo}' deveria achar aparencia`);
  }
});

teste("busca por tempo acha notificações, ditado, editor, automação e desempenho", () => {
  const r = buscarConfig("tempo");
  const secoes = new Set(r.map((x) => x.secao));
  assert.ok(secoes.has("notificacoes"), "'tempo' deveria achar notificacoes");
  assert.ok(secoes.has("orquestrador"), "'tempo' deveria achar orquestrador (mesmo tempo)");
  assert.ok(secoes.has("desempenho"), "'tempo' deveria achar desempenho");
});

teste("busca por sinônimos de microfone/ditado/f9/voz/som", () => {
  for (const termo of ["microfone", "ditado", "F9", "voz", "som"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.secao === "ditado"), `'${termo}' deveria achar ditado`);
  }
});

teste("busca por atalho/tecla acha Atalhos e Captura global", () => {
  for (const termo of ["atalho", "tecla"]) {
    const r = buscarConfig(termo);
    const secoes = new Set(r.map((x) => x.secao));
    assert.ok(secoes.has("atalhos"), `'${termo}' deveria achar atalhos`);
    // a captura global mora em Espaço de trabalho (a seção "automacao" virou legada)
    assert.ok(secoes.has("espaco"), `'${termo}' deveria achar espaco (captura global)`);
  }
});

teste("busca por escuro/tema/cor acha Aparência", () => {
  for (const termo of ["escuro", "tema", "cor"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.secao === "aparencia"), `'${termo}' deveria achar aparencia`);
  }
});

teste("busca por notificação/aviso ignora acento", () => {
  for (const termo of ["notificação", "notificacao", "aviso"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.secao === "notificacoes"), `'${termo}' deveria achar notificacoes`);
  }
});

teste("busca por token/oauth/mcp acha Agentes (MCPs)", () => {
  for (const termo of ["token", "oauth", "mcp"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.secao === "agentes"), `'${termo}' deveria achar agentes`);
  }
});

teste("busca por orquestrador/juntas/modelo/agente", () => {
  assert.ok(buscarConfig("juntas").some((x) => x.secao === "orquestrador"));
  assert.ok(buscarConfig("worktree").some((x) => x.secao === "orquestrador"));
  assert.ok(buscarConfig("paralelizacao").some((x) => x.secao === "orquestrador"));
  assert.ok(buscarConfig("orquestrador").some((x) => x.secao === "orquestrador"));
  assert.ok(buscarConfig("modelo").some((x) => x.secao === "orquestrador"));
  assert.ok(buscarConfig("agente").some((x) => x.secao === "conversa"));
});

teste("busca por pasta/workspace e telemetria", () => {
  assert.ok(buscarConfig("pasta").some((x) => x.secao === "workspaces"));
  assert.ok(buscarConfig("workspace").some((x) => x.secao === "workspaces"));
  assert.ok(buscarConfig("telemetria").some((x) => x.secao === "desempenho"));
});

teste("bancada (mesa interna) acha o painel padrão e o arquivar sozinho, não a lista de workspaces", () => {
  const r = buscarConfig("bancada");
  assert.ok(r.some((x) => x.secao === "espaco"));
  assert.ok(!r.some((x) => x.secao === "workspaces"));
});

teste("múltiplos termos restringem o resultado (AND)", () => {
  const r = buscarConfig("fonte terminal");
  assert.equal(r.length, 1);
  assert.equal(r[0].id, "terminal-fonte");
});

teste("termo inexistente retorna vazio", () => {
  assert.deepEqual(buscarConfig("xyzzy-inexistente-999"), []);
});

teste("escopo workspace retorna apenas itens do workspace", () => {
  const r = buscarConfig("tipo", "workspace");
  assert.ok(r.length > 0);
  assert.ok(r.every((x) => x.escopo === "workspace"));
  assert.equal(buscarConfig("telemetria", "workspace").length, 0);
});

teste("busca por rc/canal/release candidate/estavel/beta acha o canal de Atualizações", () => {
  for (const termo of ["rc", "canal", "release candidate", "estavel", "Estável", "beta", "pré-lançamento"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.secao === "atualizacoes" && x.alvo === "Canal de atualizações"), `'${termo}' deveria achar o canal de atualizações`);
  }
  // o canal é por máquina: nunca aparece como configuração pessoal que sincroniza
  const item = buscarConfig("canal").find((x) => x.alvo === "Canal de atualizações");
  assert.equal(item.escopo, "maquina");
});

teste("busca por qualidade/evals/custo/tokens acha o Orquestrador e o Desempenho", () => {
  for (const termo of ["qualidade", "evals", "custo", "tokens", "cartela", "roteamento", "benchmark", "acerto", "balizar", "medir"]) {
    const r = buscarConfig(termo);
    assert.ok(r.some((x) => x.id === "orquestrador-qualidade" && x.secao === "orquestrador"), `'${termo}' deveria achar Qualidade e roteamento do orquestrador`);
  }
  for (const termo of ["qualidade", "evals", "custo", "tokens", "orquestracao"]) {
    assert.ok(buscarConfig(termo).some((x) => x.id === "desempenho-orquestracao" && x.secao === "desempenho"), `'${termo}' deveria achar a aba Orquestração do Desempenho`);
  }
  const item = buscarConfig("qualidade roteamento").find((x) => x.id === "orquestrador-qualidade");
  assert.equal(item.alvo, "Qualidade e roteamento");
});

teste("busca por code mode/quickjs/mcp/ferramentas/tokens acha o toggle do Code Mode", () => {
  for (const termo of ["code mode", "quickjs", "mcp", "ferramentas", "tokens", "sandbox", "executar"]) {
    assert.ok(buscarConfig(termo).some((x) => x.id === "agentes-code-mode" && x.secao === "agentes"), `'${termo}' deveria achar o Code Mode`);
  }
  const item = buscarConfig("quickjs").find((x) => x.id === "agentes-code-mode");
  assert.equal(item.alvo, "Code Mode no MCP do atelier (QuickJS)");
  assert.equal(item.aba, "clis");
});

console.log(`${passou} testes passaram.`);
