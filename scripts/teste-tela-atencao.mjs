// Testes unitários da store de alertas de tela remota (src/telaAtencao.ts):
// registro, deduplicação por episodio_id, expiração por ttl_segs, limpeza por ativo: false e dispensa por peer.
// Roda direto com Bun: `bun scripts/teste-tela-atencao.mjs`.
import assert from "node:assert/strict";

const {
  registrarAlertaTela,
  dispensarAlertaPeer,
  alertaAtivoParaPeer,
  listarAlertasTelaAtivos,
  assinarAlertasTela,
  limparAlertasTela,
} = await import("../src/telaAtencao.ts");

let passou = 0;
function teste(nome, fn) {
  limparAlertasTela();
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}

const baseAlerta = {
  device_id: "peer-notebook-1",
  device_nome: "Notebook",
  workspace_id: "ws-principal",
  conversa_uuid: "conv-123",
  episodio_id: "ep-001",
  origem: "urgencia_so",
  resumo: "Janela aguardando confirmação de senha",
  ativo: true,
  ttl_segs: 30,
};

teste("registra alerta ativo e notifica assinantes", () => {
  let notificacoes = 0;
  const sair = assinarAlertasTela(() => {
    notificacoes++;
  });

  const t0 = 1_700_000_000_000;
  const res = registrarAlertaTela({ ...baseAlerta }, t0);

  assert.equal(res.novoEpisodio, true);
  assert.ok(res.alerta);
  assert.equal(res.alerta.device_id, "peer-notebook-1");
  assert.equal(res.alerta.resumo, baseAlerta.resumo);
  assert.equal(res.alerta.recebido_em, t0);
  assert.equal(notificacoes, 1);

  const ativo = alertaAtivoParaPeer("peer-notebook-1", t0 + 5_000);
  assert.ok(ativo);
  assert.equal(ativo.episodio_id, "ep-001");
  assert.equal(listarAlertasTelaAtivos(t0 + 5_000).length, 1);

  sair();
});

teste("deduplica episodio_id repetido sem marcar novoEpisodio novamente", () => {
  const t0 = 1_700_000_000_000;
  const primeiro = registrarAlertaTela({ ...baseAlerta }, t0);
  assert.equal(primeiro.novoEpisodio, true);

  const repetido = registrarAlertaTela(
    { ...baseAlerta, resumo: "Janela aguardando confirmação (renovado)" },
    t0 + 10_000,
  );
  assert.equal(repetido.novoEpisodio, false);
  assert.ok(repetido.alerta);
  assert.equal(repetido.alerta.resumo, "Janela aguardando confirmação (renovado)");

  const outroEpisodio = registrarAlertaTela(
    { ...baseAlerta, episodio_id: "ep-002", resumo: "Novo diálogo aberto" },
    t0 + 12_000,
  );
  assert.equal(outroEpisodio.novoEpisodio, true);
  assert.equal(alertaAtivoParaPeer("peer-notebook-1", t0 + 12_000)?.episodio_id, "ep-002");
});

teste("expira automaticamente conforme ttl_segs", () => {
  const t0 = 1_700_000_000_000;
  registrarAlertaTela({ ...baseAlerta, ttl_segs: 15 }, t0);

  assert.ok(alertaAtivoParaPeer("peer-notebook-1", t0 + 14_999));
  assert.equal(alertaAtivoParaPeer("peer-notebook-1", t0 + 15_000), null);
  assert.equal(listarAlertasTelaAtivos(t0 + 15_000).length, 0);
});

teste("ativo: false limpa o alerta do episodio_id sem incomodar", () => {
  let notificacoes = 0;
  const sair = assinarAlertasTela(() => {
    notificacoes++;
  });

  const t0 = 1_700_000_000_000;
  registrarAlertaTela({ ...baseAlerta }, t0);
  assert.equal(notificacoes, 1);

  const limpeza = registrarAlertaTela({ ...baseAlerta, ativo: false }, t0 + 2_000);
  assert.equal(limpeza.novoEpisodio, false);
  assert.equal(limpeza.alerta, null);
  assert.equal(alertaAtivoParaPeer("peer-notebook-1", t0 + 2_000), null);
  assert.equal(notificacoes, 2);

  // Limpeza repetida do mesmo episódio não gera ruído nos assinantes
  registrarAlertaTela({ ...baseAlerta, ativo: false }, t0 + 3_000);
  assert.equal(notificacoes, 2);

  sair();
});

teste("ativo: false de episódio antigo não apaga episódio mais recente do mesmo peer", () => {
  const t0 = 1_700_000_000_000;
  registrarAlertaTela({ ...baseAlerta, episodio_id: "ep-001" }, t0);
  registrarAlertaTela({ ...baseAlerta, episodio_id: "ep-002", resumo: "Episódio 2" }, t0 + 1_000);

  registrarAlertaTela({ ...baseAlerta, episodio_id: "ep-001", ativo: false }, t0 + 2_000);
  const ativo = alertaAtivoParaPeer("peer-notebook-1", t0 + 2_000);
  assert.ok(ativo);
  assert.equal(ativo.episodio_id, "ep-002");
});

teste("dispensarAlertaPeer remove apenas o peer alvo e notifica assinantes", () => {
  let notificacoes = 0;
  const sair = assinarAlertasTela(() => {
    notificacoes++;
  });

  const t0 = 1_700_000_000_000;
  registrarAlertaTela({ ...baseAlerta, device_id: "peer-a", episodio_id: "ep-a" }, t0);
  registrarAlertaTela({ ...baseAlerta, device_id: "peer-b", episodio_id: "ep-b" }, t0);
  const antes = notificacoes;

  assert.equal(dispensarAlertaPeer("peer-a"), true);
  assert.equal(alertaAtivoParaPeer("peer-a", t0 + 1_000), null);
  assert.ok(alertaAtivoParaPeer("peer-b", t0 + 1_000));
  assert.equal(notificacoes, antes + 1);

  assert.equal(dispensarAlertaPeer("peer-a"), false);
  assert.equal(notificacoes, antes + 1);

  sair();
});

console.log(`\n${passou} testes de telaAtencao passaram.`);
