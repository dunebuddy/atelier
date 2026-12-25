// Testes de ponta a ponta do ditado global (#97) em Chromium headless com Vite em memória.
// Cobre: <input>, <textarea>, CodeMirror 6 em modo arquivo (inclusive receber() durante a fala) e modo documento,
// Ctrl+Z (desfazer de uma vez), senha/cofre bloqueados, alvo removido -> toast com botão Copiar,
// Esc descarta, Enter envia só onde há enviar, fallback sem cursor, pílula com texto longo + destino.
//   node scripts/teste-ditado.mjs [--fotos <dir>]
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { createServer } from "vite";

const argFotos = process.argv.indexOf("--fotos");
const dirFotos = argFotos >= 0 && process.argv[argFotos + 1] ? process.argv[argFotos + 1] : null;
if (dirFotos) mkdirSync(dirFotos, { recursive: true });

// Página harness servida pelo Vite em memória (nenhum arquivo extra em src/)
const HTML = `<!doctype html>
<html lang="pt-BR" data-tema="escuro">
<head>
  <meta charset="utf-8" />
  <title>Teste Ditado #97</title>
  <style>
    body { margin: 0; padding: 24px; background: var(--bg-fundo, #141418); color: var(--texto, #f2f2f4); font-family: Inter, system-ui, sans-serif; }
    .grade { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; max-width: 1080px; }
    .bloco { background: var(--bg-superficie, #1c1c22); border: 1px solid var(--borda, #2c2c34); border-radius: 12px; padding: 12px; display: flex; flex-direction: column; gap: 8px; }
    .bloco h3 { margin: 0; font-size: 13px; color: var(--texto-2, #a0a0b0); }
    input.campo, textarea.campo { width: 100%; box-sizing: border-box; padding: 8px 10px; border-radius: 8px; border: 1px solid #353542; background: #121216; color: #f2f2f4; font: inherit; }
    .linha-btn { display: flex; gap: 8px; align-items: center; }
    .md-editor, .editor-caixa { min-height: 90px; border: 1px solid #353542; border-radius: 8px; padding: 6px; background: #121216; }
  </style>
</head>
<body>
  <div id="root"></div>
  <script type="module" src="/__teste_ditado_entry.tsx"></script>
</body>
</html>`;

const ENTRY = `
import React, { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "/src/styles.css";
import "/src/ditado.css";
import * as D from "/src/ditado.ts";
import { BotaoDitado, DitadoGlobal, useCampoDitado } from "/src/components/Ditado.tsx";
import { PilhaDeAvisos } from "/src/components/Avisos.tsx";
import { EditorMarkdown } from "/src/components/EditorMarkdown.tsx";
import { descreverDestino } from "/src/ditadoAlvo.ts";

// Mock controlável do motor de fala (streaming ao vivo)
const modeloFake = {
  id: "teste-streaming",
  nome: "Teste Streaming",
  motor: "streaming",
  repo: "local/teste",
  tamanho_mb: 10,
  idiomas: "pt",
  nota: "mock",
};

const ctrl = {
  emitirParcial: (_t: string) => {},
  textoFinal: "",
  som: () => {},
  ativo: false,
  dispararSomAutomatico: true,
};

D.definirMotorTesteDitado({
  modeloAtual: () => modeloFake as any,
  gravar: ({ aoSom }) => {
    ctrl.ativo = true;
    ctrl.som = aoSom;
    if (ctrl.dispararSomAutomatico) setTimeout(() => { if (ctrl.ativo) aoSom(); }, 10);
    return {
      parar: () => { ctrl.ativo = false; return new Float32Array(16000); },
      cancelar: () => { ctrl.ativo = false; },
      niveis: (n: number) => Array.from({ length: n }, (_, i) => 0.25 + 0.6 * Math.abs(Math.sin(i * 0.45 + 0.8))),
    };
  },
  ditarStreaming: ({ aoTexto }) => {
    ctrl.emitirParcial = (t: string) => { ctrl.textoFinal = t; aoTexto(t); };
    return {
      mandar: () => {},
      terminar: async () => ctrl.textoFinal,
      cancelar: () => {},
    };
  },
});

function Harness() {
  const [valInput, setValInput] = useState("Bom dia mundo");
  const [valConv, setValConv] = useState("Pergunta inicial");
  const [enviados, setEnviados] = useState<string[]>([]);
  const [valSenha, setValSenha] = useState("");
  const [valCofre, setValCofre] = useState("");
  const [valEfemero, setValEfemero] = useState("Rascunho");
  const [mostrarEfemero, setMostrarEfemero] = useState(true);
  const [ocultarInput, setOcultarInput] = useState(false);
  const [mdTexto, setMdTexto] = useState("Linha um\\nLinha dois");
  const [docTexto, setDocTexto] = useState("Texto do documento");

  const refConv = useRef<HTMLTextAreaElement>(null);
  const ditConv = useCampoDitado(refConv, valConv, setValConv);
  const mdApi = useRef<any>(null);
  const docApi = useRef<any>(null);

  useEffect(() => {
    (window as any).__teste = {
      ctrl,
      descreverDestino,
      setMostrarEfemero,
      setOcultarInput,
      setValInput,
      setValConv,
      receberMd: (base: string, novo: string) => mdApi.current?.receber(base, novo),
      textoMd: () => mdApi.current?.texto(),
      focarMd: () => mdApi.current?.focar(),
      textoDoc: () => docApi.current?.texto(),
      focarDoc: () => docApi.current?.focar(),
      getEstado: () => ({ valInput, valConv, enviados, valSenha, valCofre, valEfemero, mdTexto, docTexto }),
    };
  });

  return (
    <div className="grade">
      <div className="bloco" hidden={ocultarInput}>
        <h3>1. Input simples (sem enviar)</h3>
        <input
          id="campo-input"
          className="campo"
          aria-label="Título da tarefa"
          value={valInput}
          onChange={(e) => setValInput(e.target.value)}
        />
      </div>

      <div className="bloco">
        <h3>2. Conversa (com BotaoDitado + Enter envia)</h3>
        <div className="linha-btn">
          <textarea
            id="campo-conversa"
            ref={refConv}
            className="campo"
            rows={2}
            value={valConv}
            onChange={(e) => setValConv(e.target.value)}
          />
          <BotaoDitado
            campo={ditConv.campo}
            visitado={ditConv.visitado}
            controle={ditConv.controle}
            destino="Conversa com Claude"
            aoEnviar={(t) => { setEnviados((l) => [...l, t]); setValConv(""); }}
          />
        </div>
        <div id="enviados-count">{enviados.length}</div>
      </div>

      <div className="bloco">
        <h3>3. Senha e Cofre (bloqueados)</h3>
        <input id="campo-senha" type="password" className="campo" value={valSenha} onChange={(e) => setValSenha(e.target.value)} />
        <div className="cofre-form" data-sem-ditado>
          <input id="campo-cofre" type="text" className="campo" value={valCofre} onChange={(e) => setValCofre(e.target.value)} />
        </div>
      </div>

      <div className="bloco">
        <h3>4. Campo efêmero (será fechado durante a fala)</h3>
        {mostrarEfemero && (
          <input
            id="campo-efemero"
            className="campo"
            aria-label="Nota rápida"
            value={valEfemero}
            onChange={(e) => setValEfemero(e.target.value)}
          />
        )}
      </div>

      <div className="bloco">
        <h3>5. Editor Markdown (CodeMirror 6)</h3>
        <EditorMarkdown
          inicial={"Linha um\\nLinha dois"}
          pasta=""
          oculto={false}
          api={mdApi}
          aoMudar={(t) => setMdTexto(t)}
          aoConflito={() => {}}
          aoSair={() => {}}
        />
      </div>

      <div className="bloco">
        <h3>6. Documento (EditorMarkdown modo="documento")</h3>
        <div className="editor-caixa">
          <EditorMarkdown
            modo="documento"
            inicial="Texto do documento"
            pasta=""
            oculto={false}
            api={docApi}
            aoMudar={(t) => setDocTexto(t)}
            aoConflito={() => {}}
            aoSair={() => {}}
          />
        </div>
      </div>

      <PilhaDeAvisos />
      <DitadoGlobal />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Harness />);
`;

// Cliente CDP minimalista sobre WebSocket nativo do Node 22+
async function conectarCdp(wsUrl) {
  const ws = new WebSocket(wsUrl);
  await new Promise((ok, err) => { ws.onopen = ok; ws.onerror = err; });
  let seq = 0;
  const pendentes = new Map();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(String(ev.data));
    if (msg.method === "Runtime.exceptionThrown") {
      console.error("[pagina exception]", msg.params?.exceptionDetails?.exception?.description || msg.params?.exceptionDetails?.text);
    } else if (msg.method === "Runtime.consoleAPICalled" && msg.params?.type === "error") {
      console.error("[pagina console.error]", ...(msg.params.args ?? []).map((a) => a.value ?? a.description));
    }
    if (msg.id && pendentes.has(msg.id)) {
      const { ok, err } = pendentes.get(msg.id);
      pendentes.delete(msg.id);
      if (msg.error) err(new Error(msg.error.message));
      else ok(msg.result);
    }
  };
  const send = (method, params = {}) => new Promise((ok, err) => {
    const id = ++seq;
    pendentes.set(id, { ok, err });
    ws.send(JSON.stringify({ id, method, params }));
  });
  const evalJs = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
    return r.result?.value;
  };
  const tecla = async (key, code, keyCode, modifiers = 0) => {
    await send("Input.dispatchKeyEvent", { type: "keyDown", key, code, windowsVirtualKeyCode: keyCode, nativeVirtualKeyCode: keyCode, modifiers });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: keyCode, nativeVirtualKeyCode: keyCode, modifiers });
  };
  const foto = async (nome) => {
    if (!dirFotos) return;
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(path.join(dirFotos, nome), Buffer.from(data, "base64"));
  };
  const fechar = () => ws.close();
  return { send, evalJs, tecla, foto, fechar };
}

const esperar = (ms) => new Promise((r) => setTimeout(r, ms));

async function rodar() {
  const vite = await createServer({
    server: { port: 0, strictPort: false, host: "127.0.0.1" },
    logLevel: "error",
    plugins: [{
      name: "teste-ditado-harness",
      configureServer(server) {
        server.middlewares.use(async (req, res, next) => {
          if (req.url === "/teste-ditado.html") {
            const html = await server.transformIndexHtml(req.url, HTML);
            res.setHeader("Content-Type", "text/html; charset=utf-8");
            res.end(html);
            return;
          }
          next();
        });
      },
      resolveId(id) {
        if (id === "/__teste_ditado_entry.tsx") return id;
      },
      load(id) {
        if (id === "/__teste_ditado_entry.tsx") return ENTRY;
      },
    }],
  });

  let chrome;
  let cdp;
  try {
    await vite.listen();
    const addr = vite.httpServer.address();
    const url = `http://127.0.0.1:${addr.port}/teste-ditado.html`;

    chrome = spawn("/usr/bin/chromium", [
      "--headless=new",
      "--no-sandbox",
      "--disable-gpu",
      "--disable-dev-shm-usage",
      "--window-size=1280,820",
      "--remote-debugging-port=0",
      "about:blank",
    ], { stdio: ["ignore", "pipe", "pipe"] });

    const wsBrowser = await new Promise((ok, err) => {
      let buf = "";
      const timer = setTimeout(() => err(new Error("Chromium não abriu CDP a tempo")), 15_000);
      chrome.stderr.on("data", (d) => {
        buf += d.toString();
        const m = buf.match(/DevTools listening on (ws:\/\/[^\s]+)/);
        if (m) { clearTimeout(timer); ok(m[1]); }
      });
      chrome.on("exit", (code) => { clearTimeout(timer); err(new Error(`Chromium saiu com código ${code}: ${buf}`)); });
    });

    const portaCdp = new URL(wsBrowser).port;
    const paginas = await (await fetch(`http://127.0.0.1:${portaCdp}/json/list`)).json();
    const alvoPagina = paginas.find((p) => p.type === "page");
    cdp = await conectarCdp(alvoPagina.webSocketDebuggerUrl);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 820, deviceScaleFactor: 1, mobile: false });

    // Navega e espera o harness montar
    await cdp.send("Page.navigate", { url });
    for (let i = 0; i < 60; i++) {
      if (await cdp.evalJs("!!window.__teste && document.querySelectorAll('.cm-content').length >= 2 && !!document.querySelector('.md-documento .cm-content')")) break;
      await esperar(100);
    }
    assert.equal(await cdp.evalJs("!!window.__teste"), true, "Harness montou");

    // 1. <input>: substitui seleção, texto aparece só na pílula durante a fala, F9 insere de uma vez, Ctrl+Z desfaz
    await cdp.evalJs(`(() => {
      const el = document.getElementById('campo-input');
      el.focus();
      el.setSelectionRange(4, 7); // seleciona "dia" em "Bom dia mundo"
    })()`);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs("window.__teste.ctrl.emitirParcial('tarde ensolarada')");
    await esperar(60);

    // Enquanto fala: campo NÃO muda; texto está na pílula; sem "Enter envia"
    const duranteInput = await cdp.evalJs(`({
      valor: document.getElementById('campo-input').value,
      pilula: document.querySelector('.ditado-aviso-parcial')?.textContent ?? '',
      teclas: document.querySelector('.ditado-aviso-teclas')?.textContent ?? '',
    })`);
    assert.equal(duranteInput.valor, "Bom dia mundo", "Campo não muda enquanto se fala");
    assert.equal(duranteInput.pilula, "tarde ensolarada", "Texto parcial aparece na pílula");
    assert.equal(duranteInput.teclas.includes("Enter"), false, "Pílula de input simples não mostra Enter envia");

    await cdp.foto("pilula-sem-enviar.png");

    // Termina com F9: substitui "dia" por "tarde ensolarada"
    await cdp.tecla("F9", "F9", 120);
    await esperar(100);
    assert.equal(await cdp.evalJs("document.getElementById('campo-input').value"), "Bom tarde ensolarada mundo", "F9 substituiu a seleção no <input>");

    // Ctrl+Z desfaz o ditado de uma vez! (modifier 2 = Ctrl)
    await cdp.tecla("z", "KeyZ", 90, 2);
    await esperar(60);
    assert.equal(await cdp.evalJs("document.getElementById('campo-input').value"), "Bom dia mundo", "Ctrl+Z desfez o ditado no <input> de uma vez");
    console.log("OK 1: <input> captura seleção, texto na pílula, F9 insere e Ctrl+Z desfaz de uma vez");

    // 2. Enter em campo SEM ação de enviar: termina e escreve (sem pular linha nem enviar)
    await cdp.evalJs(`(() => {
      const el = document.getElementById('campo-input');
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    })()`);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs("window.__teste.ctrl.emitirParcial('todo')");
    await esperar(40);
    await cdp.tecla("Enter", "Enter", 13);
    await esperar(100);
    assert.equal(await cdp.evalJs("document.getElementById('campo-input').value"), "Bom dia mundo todo", "Enter em campo sem enviar só escreve");
    assert.equal(await cdp.evalJs("document.querySelector('.ditado-aviso')"), null, "Pílula fechou após Enter");
    console.log("OK 2: Enter em campo sem ação de enviar apenas escreve");

    // 3. <textarea> Conversa com enviar + texto longo na pílula crescendo e rolando para o fim + foto
    await cdp.evalJs(`(() => {
      const el = document.getElementById('campo-conversa');
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    })()`);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    const textoLongo = "Preciso revisar toda a arquitetura do ditado global para garantir que o texto cresça suavemente dentro da pílula flutuante, role sempre para mostrar as últimas palavras ditas, e só entre no campo de destino de uma vez quando eu apertar F9 ou Enter no final da frase.";
    await cdp.evalJs(`window.__teste.ctrl.emitirParcial(${JSON.stringify(textoLongo)})`);
    await esperar(80);
    const infoPilulaLonga = await cdp.evalJs(`(() => {
      const p = document.querySelector('.ditado-aviso-parcial');
      const t = document.querySelector('.ditado-aviso-teclas')?.textContent ?? '';
      return {
        scrollHeight: p.scrollHeight,
        clientHeight: p.clientHeight,
        scrollTop: p.scrollTop,
        teclas: t,
        valorCampo: document.getElementById('campo-conversa').value,
      };
    })()`);
    assert.equal(infoPilulaLonga.valorCampo, "Pergunta inicial", "Conversa não muda durante a fala");
    assert.equal(infoPilulaLonga.teclas.includes("Enter"), true, "Conversa mostra Enter envia na pílula");
    assert.ok(infoPilulaLonga.scrollHeight > infoPilulaLonga.clientHeight, "Texto longo ultrapassa a altura máxima da pílula");
    assert.ok(infoPilulaLonga.scrollTop > 0, "Pílula rolou automaticamente para mostrar o fim do texto");

    await cdp.foto("pilula-enter-envia.png");

    // Enter na Conversa: termina, escreve e envia!
    await cdp.tecla("Enter", "Enter", 13);
    await esperar(100);
    const aposEnviar = await cdp.evalJs("window.__teste.getEstado()");
    assert.equal(aposEnviar.enviados.length, 1, "Enter na Conversa enviou a mensagem");
    assert.equal(aposEnviar.enviados[0], `Pergunta inicial ${textoLongo}`, "Mensagem enviada juntou texto prévio + ditado");
    assert.equal(aposEnviar.valConv, "", "Caixa da Conversa foi limpa após enviar");
    console.log("OK 3: Conversa mostra texto longo rolando + 'Enter envia' e Enter escreve e envia");

    // 4. Esc descarta sem escrever nada
    await cdp.evalJs("document.getElementById('campo-conversa').focus()");
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs("window.__teste.ctrl.emitirParcial('isso deve ser descartado')");
    await esperar(40);
    await cdp.tecla("Escape", "Escape", 27);
    await esperar(80);
    assert.equal(await cdp.evalJs("document.getElementById('campo-conversa').value"), "", "Esc descartou sem escrever");
    assert.equal(await cdp.evalJs("document.querySelector('.ditado-aviso')"), null, "Pílula sumiu no Esc");
    console.log("OK 4: Esc descarta sem escrever nada");

    // 5. Campo sai da vista durante a fala -> pílula indica destino + texto ainda vai para o campo original
    await cdp.evalJs(`(() => {
      const el = document.getElementById('campo-input');
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    })()`);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs(`(() => {
      window.__teste.setOcultarInput(true);
      document.getElementById('campo-conversa').focus();
      window.__teste.ctrl.emitirParcial('texto indo para a aba escondida');
    })()`);
    await esperar(380); // aguarda checagem de visibilidade da pílula
    const destinoTxt = await cdp.evalJs("document.querySelector('.ditado-aviso-destino')?.textContent ?? ''");
    assert.ok(destinoTxt.includes("Título da tarefa"), `Pílula mostra destino quando campo some da vista (recebeu: "${destinoTxt}")`);
    await cdp.foto("pilula-com-destino.png");

    // Reexibe ou mantém escondido e finaliza: o texto vai para o campo original, NÃO para a conversa focada!
    await cdp.evalJs("window.__teste.setOcultarInput(false)");
    await esperar(60);
    await cdp.tecla("F9", "F9", 120);
    await esperar(100);
    assert.equal(await cdp.evalJs("document.getElementById('campo-input').value"), "Bom dia mundo todo texto indo para a aba escondida", "Texto foi para o alvo original capturado");
    assert.equal(await cdp.evalJs("document.getElementById('campo-conversa').value"), "", "Outro campo focado no meio não recebeu o texto");
    console.log("OK 5: Pílula indica destino quando campo sai da vista e F9 entrega no alvo original");

    // 6. CodeMirror 6 (EditorMarkdown): substitui seleção, sobrevive a receber() durante a fala e Ctrl+Z desfaz de uma vez
    await cdp.evalJs(`(() => {
      window.__teste.focarMd();
      const cm = document.querySelector('.cm-content');
      cm.focus();
    })()`);
    // posiciona cursor no fim da linha 1 ("Linha um")
    await cdp.evalJs(`(() => {
      const view = document.querySelector('.cm-editor').cmView?.view;
      if (view) view.dispatch({ selection: { anchor: 6, head: 8 } }); // seleciona "um"
    })()`);
    // Se cmView não estiver exposto no DOM, selecionamos via teclado (End, Shift+Left x2)
    await cdp.tecla("Home", "Home", 36);
    await cdp.tecla("End", "End", 35);
    await cdp.tecla("ArrowLeft", "ArrowLeft", 37, 8); // Shift = 8
    await cdp.tecla("ArrowLeft", "ArrowLeft", 37, 8);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    // Simula um auto-salvar / receber() durante a fala (mesmo texto ou texto alterado fora da linha)
    await cdp.evalJs(`(() => {
      window.__teste.receberMd('Linha um\\nLinha dois', 'Linha um\\nLinha dois atualizada');
      window.__teste.ctrl.emitirParcial('principal');
    })()`);
    await esperar(60);
    await cdp.tecla("F9", "F9", 120);
    await esperar(100);
    const mdDepois = await cdp.evalJs("window.__teste.textoMd()");
    assert.ok(mdDepois.includes("Linha principal"), `CodeMirror substituiu seleção e sobreviveu ao receber() (recebeu: ${JSON.stringify(mdDepois)})`);
    // Ctrl+Z desfaz o ditado de uma vez no CodeMirror
    await cdp.tecla("z", "KeyZ", 90, 2);
    await esperar(80);
    const mdDesfeito = await cdp.evalJs("window.__teste.textoMd()");
    assert.ok(mdDesfeito.includes("Linha um"), `Ctrl+Z desfez ditado no CodeMirror de uma vez (recebeu: ${JSON.stringify(mdDesfeito)})`);
    console.log("OK 6: CodeMirror 6 substitui seleção, sobrevive a receber() e Ctrl+Z desfaz de uma vez");

    // 7. EditorMarkdown em modo="documento": distingue destino "Documento", substitui seleção e Ctrl+Z desfaz de uma vez
    const destinos = await cdp.evalJs(`({
      arquivo: window.__teste.descreverDestino(document.querySelector('.md-editor:not(.md-documento) .cm-editor')),
      documento: window.__teste.descreverDestino(document.querySelector('.md-editor.md-documento .cm-editor')),
    })`);
    assert.equal(destinos.arquivo, "Editor Markdown", "Modo arquivo reporta destino 'Editor Markdown'");
    assert.equal(destinos.documento, "Documento", "Modo documento reporta destino 'Documento'");
    await cdp.evalJs(`(() => {
      window.__teste.focarDoc();
      const cm = document.querySelector('.md-documento .cm-content');
      cm.focus();
    })()`);
    await esperar(40);
    await cdp.tecla("End", "End", 35);
    for (let i = 0; i < "documento".length; i++) {
      await cdp.tecla("ArrowLeft", "ArrowLeft", 37, 8); // Shift = 8 -> seleciona "documento"
    }
    await esperar(40);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs("window.__teste.ctrl.emitirParcial('relatório final')");
    await esperar(60);
    await cdp.tecla("F9", "F9", 120);
    await esperar(100);
    const docDepois = await cdp.evalJs("window.__teste.textoDoc()");
    assert.equal(docDepois, "Texto do relatório final", "EditorMarkdown modo documento substituiu a seleção");
    await cdp.tecla("z", "KeyZ", 90, 2);
    await esperar(80);
    const docDesfeito = await cdp.evalJs("window.__teste.textoDoc()");
    assert.equal(docDesfeito, "Texto do documento", "Ctrl+Z desfez o ditado no modo documento de uma vez");
    console.log("OK 7: EditorMarkdown modo documento distingue destino 'Documento', substitui seleção e Ctrl+Z desfaz de uma vez");

    // 8. Campos de senha e Cofre são bloqueados (não iniciam ditado e não desviam para outro microfone)
    for (const id of ["campo-senha", "campo-cofre"]) {
      await cdp.evalJs(`document.getElementById('${id}').focus()`);
      await cdp.tecla("F9", "F9", 120);
      await esperar(80);
      assert.equal(await cdp.evalJs("document.querySelector('.ditado-aviso')"), null, `F9 em #${id} não abriu ditado`);
    }
    console.log("OK 8: Campos de senha e Cofre (data-sem-ditado) são ignorados sem desviar");

    // 9. Alvo removido do DOM antes do fim -> aviso na pílula + toast com botão Copiar
    await cdp.evalJs("document.getElementById('campo-efemero').focus()");
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs(`(() => {
      window.__teste.ctrl.emitirParcial('texto que não pode se perder');
      window.__teste.setMostrarEfemero(false);
    })()`);
    await esperar(380);
    const avisoFechado = await cdp.evalJs("document.querySelector('.ditado-aviso-destino')?.textContent ?? ''");
    assert.ok(avisoFechado.includes("Campo fechado"), `Pílula avisou que campo fechou (recebeu: "${avisoFechado}")`);
    await cdp.tecla("F9", "F9", 120);
    await esperar(120);
    const toastCopiar = await cdp.evalJs(`(() => {
      const toasts = [...document.querySelectorAll('.cartao-aviso.toast')];
      const t = toasts.find((x) => x.textContent.includes('texto que não pode se perder'));
      return {
        achou: !!t,
        botao: t?.querySelector('.ca-acoes button')?.textContent?.trim() ?? '',
      };
    })()`);
    assert.equal(toastCopiar.achou, true, "Toast com o texto preservado apareceu");
    assert.equal(toastCopiar.botao, "Copiar", "Toast tem botão Copiar");
    console.log("OK 9: Alvo removido preserva texto e mostra aviso com botão Copiar");

    // 10. Sem cursor em nenhum campo -> F9 usa o primeiro BotaoDitado visível (Conversa)
    await cdp.evalJs("document.activeElement?.blur?.()");
    await esperar(40);
    await cdp.tecla("F9", "F9", 120);
    await esperar(80);
    await cdp.evalJs("window.__teste.ctrl.emitirParcial('falando sem foco')");
    await esperar(40);
    await cdp.tecla("F9", "F9", 120);
    await esperar(100);
    assert.equal(await cdp.evalJs("document.getElementById('campo-conversa').value"), "falando sem foco", "Sem cursor em campo, F9 usou o microfone visível");
    console.log("OK 10: Sem cursor em nenhum campo, F9 usa o microfone visível");

    console.log("\nTODOS OS 10 CENÁRIOS DO DITADO GLOBAL (#97) PASSARAM!");
  } finally {
    try { cdp?.fechar(); } catch { /* ignore */ }
    if (chrome && !chrome.killed) {
      chrome.kill("SIGTERM");
      await esperar(200);
      if (chrome.exitCode === null) chrome.kill("SIGKILL");
    }
    await vite.close();
  }
}

rodar().catch((e) => {
  console.error("FALHOU:", e);
  process.exit(1);
});
