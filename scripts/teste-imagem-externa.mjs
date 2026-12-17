// Conversa (#117): imagem da internet no texto do agente não carrega sozinha; só depois do clique em "Carregar".
// Imagens locais (bancada, /api/..., 127.0.0.1, localhost, atelier://, data:, blob:) continuam carregando direto.
//   bun scripts/teste-imagem-externa.mjs
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { imagemExterna } from "../src/components/conversa/componentes/urlImagem.ts";
import { moldura } from "../src/components/conversa/componentes/moldura.ts";

// `api.ts` lê `location.search` via `janela.ts` no carregamento do módulo
globalThis.location ??= { search: "" };
const { Texto } = await import("../src/components/conversa/componentes/Texto.tsx");
const { Imagens } = await import("../src/components/conversa/componentes/Imagens.tsx");

let feitos = 0;
const caso = async (nome, f) => { await f(); feitos++; console.log(`ok  ${nome}`); };

// PNG 1x1 válido
const PNG_1X1 = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64");
const DATA_PNG = `data:image/png;base64,${PNG_1X1.toString("base64")}`;

// ---------------------------------------------------------------- classificação de URL

await caso("classifica http/https/protocol-relative externos", () => {
  assert.deepEqual(imagemExterna("https://exemplo.test/ping?segredo=1"), {
    url: "https://exemplo.test/ping?segredo=1",
    dominio: "exemplo.test",
  });
  assert.deepEqual(imagemExterna("HTTP://EXEMPLO.TEST/foto.png"), {
    url: "HTTP://EXEMPLO.TEST/foto.png",
    dominio: "exemplo.test",
  });
  assert.deepEqual(imagemExterna("//cdn.exemplo.test/pixel.gif"), {
    url: "https://cdn.exemplo.test/pixel.gif",
    dominio: "cdn.exemplo.test",
  });
  assert.deepEqual(imagemExterna("/\\exemplo.test/bypass.png"), {
    url: "https://exemplo.test/bypass.png",
    dominio: "exemplo.test",
  });
  assert.deepEqual(imagemExterna("https://127.0.0.1.evil.test/x.png"), {
    url: "https://127.0.0.1.evil.test/x.png",
    dominio: "127.0.0.1.evil.test",
  });
  assert.deepEqual(imagemExterna("https://127.0.0.1@evil.test/x.png"), {
    url: "https://127.0.0.1@evil.test/x.png",
    dominio: "evil.test",
  });
  assert.equal(imagemExterna("https://[malformado/a.png")?.dominio, "endereço externo");
});

await caso("libera imagens locais, núcleo local, atelier://, data: e blob:", () => {
  for (const u of [
    "",
    "   ",
    "/api/arquivo?caminho=foto.png",
    "/api/imagem?caminho=foto.png",
    "http://127.0.0.1:7477/api/arquivo?caminho=foto.png",
    "http://localhost:1430/logo.png",
    "http://[::1]:7477/api/imagem?caminho=foto.png",
    "//127.0.0.1:7477/api/imagem?caminho=foto.png",
    "//localhost/logo.png",
    "atelier://arquivo/abc123",
    DATA_PNG,
    "blob:http://127.0.0.1:7477/550e8400-e29b-41d4-a716-446655440000",
    "/home/paulo/captura.png",
    "file:///home/paulo/captura.png",
    "C:\\Users\\paulo\\captura.png",
  ]) {
    assert.equal(imagemExterna(u), null, `esperava local para: ${u}`);
  }
});

// ---------------------------------------------------------------- renderização React (SSR)

await caso("Markdown com imagem https:// não renderiza <img> e mostra cartão com domínio e botão Carregar", () => {
  const html = renderToStaticMarkup(React.createElement(Texto, { texto: "![segredo](https://exemplo.test/ping?segredo=1)" }));
  assert.ok(!html.includes("<img"), `não devia renderizar <img>: ${html}`);
  assert.ok(html.includes("Imagem de exemplo.test"), html);
  assert.ok(html.includes("segredo"), html);
  assert.ok(html.includes("Carregar"), html);
  assert.ok(html.includes('title="https://exemplo.test/ping?segredo=1"'), html);
});

await caso("Markdown com // externo e com <img> cru em HTML não renderiza <img>", () => {
  const h1 = renderToStaticMarkup(React.createElement(Texto, { texto: "![](//cdn.exemplo.test/pixel.png)" }));
  assert.ok(!h1.includes("<img"), h1);
  assert.ok(h1.includes("Imagem de cdn.exemplo.test"), h1);

  const h2 = renderToStaticMarkup(React.createElement(Texto, { texto: '<img src="https://exemplo.test/ping?segredo=2">' }));
  assert.ok(!h2.includes("<img"), h2);
});

await caso("Markdown com /api/..., 127.0.0.1, arquivo local, atelier:// e data: carrega direto sem cartão", () => {
  const casos = [
    ["![api](/api/arquivo?caminho=foto.png)", 'src="/api/arquivo?caminho=foto.png"'],
    ["![nucleo](http://127.0.0.1:7477/api/arquivo?caminho=foto.png)", 'src="http://127.0.0.1:7477/api/arquivo?caminho=foto.png"'],
    ["![data](" + DATA_PNG + ")", `src="${DATA_PNG}"`],
    ["![atelier](atelier://arquivo/abc)", 'src="atelier://arquivo/abc"'],
    ["![disco](/tmp/captura.png)", "/api/imagem?caminho=%2Ftmp%2Fcaptura.png"],
  ];
  for (const [md, esperado] of casos) {
    const html = renderToStaticMarkup(React.createElement(Texto, { texto: md }));
    assert.ok(html.includes("<img"), `esperava <img> para ${md}: ${html}`);
    assert.ok(html.includes(esperado), `esperava ${esperado} em ${html}`);
    assert.ok(!html.includes("Imagem de "), `não devia mostrar cartão para ${md}: ${html}`);
  }
});

await caso("componente Imagens protege URL externa e libera URL local", () => {
  const ext = renderToStaticMarkup(React.createElement(Imagens, {
    itens: [{ src: "https://exemplo.test/foto.png", legenda: "Foto externa" }],
  }));
  assert.ok(!ext.includes("<img"), ext);
  assert.ok(ext.includes("Imagem de exemplo.test"), ext);
  assert.ok(ext.includes("Carregar"), ext);

  const loc = renderToStaticMarkup(React.createElement(Imagens, {
    itens: [{ src: "/api/imagem?caminho=local.png", legenda: "Local" }],
  }));
  assert.ok(loc.includes('<img src="/api/imagem?caminho=local.png"'), loc);
  assert.ok(!loc.includes("Imagem de "), loc);
});

await caso("moldura isolada de SVG/HTML continua fechada sem rede", () => {
  const m = moldura("<div>oi</div>", "", true);
  assert.ok(m.srcDoc.includes("default-src 'none'"), m.srcDoc);
  assert.ok(m.srcDoc.includes("img-src data:"), m.srcDoc);
  assert.ok(m.srcDoc.includes("frame-src 'none'"), m.srcDoc);
  assert.ok(m.srcDoc.includes("form-action 'none'"), m.srcDoc);
  assert.ok(m.srcDoc.includes("base-uri 'none'"), m.srcDoc);
  assert.ok(!m.srcDoc.includes("img-src *") && !m.srcDoc.includes("http:") && !m.srcDoc.includes("https:"), m.srcDoc);
});

// ---------------------------------------------------------------- teste real em navegador headless (Chromium)

const CHROMIUM = ["/usr/bin/chromium", "/usr/bin/google-chrome"].find((p) => existsSync(p));
if (CHROMIUM) {
  await caso("navegador real: zero requisições antes do clique; 1 requisição e imagem carregada após clicar em Carregar", async () => {
    const tmpDir = mkdtempSync(path.join(os.tmpdir(), "atelier-imgext-"));
    const entry = path.join(tmpDir, "entry.tsx");
    const textoPath = path.resolve("src/components/conversa/componentes/Texto.tsx");
    const reactPath = new URL(import.meta.resolve("react")).pathname;
    const reactDomClientPath = new URL(import.meta.resolve("react-dom/client")).pathname;
    writeFileSync(entry, `
      import React from ${JSON.stringify(reactPath)};
      import { createRoot } from ${JSON.stringify(reactDomClientPath)};
      import { Texto } from ${JSON.stringify(textoPath)};
      const params = new URLSearchParams(location.search);
      const porta = params.get("porta");
      const md = [
        "![segredo](http://exemplo.test:" + porta + "/ping?segredo=1)",
        "",
        "![local-api](/api/local.png)",
        "",
        "![local-data](${DATA_PNG})",
      ].join("\\n");
      createRoot(document.getElementById("root")!).render(React.createElement(Texto, { texto: md }));
    `);
    let built;
    try {
      built = await Bun.build({
        entrypoints: [entry],
        format: "esm",
        target: "browser",
        minify: false,
        define: { "import.meta.env.VITE_ATELIER_API": JSON.stringify("/api") },
      });
    } finally {
      rmSync(tmpDir, { recursive: true, force: true });
    }
    assert.ok(built.success, built.logs.map(String).join("\n"));
    const bundleJs = await built.outputs[0].text();

    let hitsExternos = 0;
    let hitsLocais = 0;
    const srv = http.createServer((req, res) => {
      const host = (req.headers.host ?? "").split(":")[0];
      if (req.url?.startsWith("/ping")) {
        if (host === "exemplo.test") hitsExternos++;
        res.writeHead(200, { "Content-Type": "image/png", "Cache-Control": "no-store" });
        res.end(PNG_1X1);
        return;
      }
      if (req.url === "/api/local.png") {
        hitsLocais++;
        res.writeHead(200, { "Content-Type": "image/png", "Cache-Control": "no-store" });
        res.end(PNG_1X1);
        return;
      }
      if (req.url === "/bundle.js") {
        res.writeHead(200, { "Content-Type": "application/javascript; charset=utf-8" });
        res.end(bundleJs);
        return;
      }
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
      res.end('<!doctype html><meta charset="utf-8"><div id="root"></div><script type="module" src="/bundle.js"></script>');
    });

    await new Promise((ok) => srv.listen(0, "127.0.0.1", ok));
    const { port } = srv.address();

    const chrome = spawn(CHROMIUM, [
      "--headless=new",
      "--no-sandbox",
      "--disable-gpu",
      "--disable-dev-shm-usage",
      "--remote-debugging-port=0",
      "--host-resolver-rules=MAP exemplo.test 127.0.0.1",
      "about:blank",
    ], { stdio: ["ignore", "pipe", "pipe"] });

    try {
      const wsUrl = await new Promise((resolve, reject) => {
        let buf = "";
        const timer = setTimeout(() => reject(new Error("timeout ao subir Chromium: " + buf)), 10000);
        chrome.stderr.on("data", (d) => {
          buf += d.toString();
          const m = /DevTools listening on (ws:\/\/[^\s]+)/.exec(buf);
          if (m) { clearTimeout(timer); resolve(m[1]); }
        });
        chrome.on("exit", (c) => { clearTimeout(timer); reject(new Error(`Chromium saiu (${c}): ${buf}`)); });
      });

      const pages = await fetch(wsUrl.replace(/^ws:/, "http:").replace(/\/devtools\/browser\/.*/, "/json/list")).then((r) => r.json());
      const pageWsUrl = pages.find((p) => p.type === "page")?.webSocketDebuggerUrl;
      assert.ok(pageWsUrl, "página do Chromium não encontrada");

      const ws = new WebSocket(pageWsUrl);
      await new Promise((ok, err) => { ws.onopen = ok; ws.onerror = err; });
      let seq = 0;
      const pendentes = new Map();
      ws.onmessage = (ev) => {
        const msg = JSON.parse(String(ev.data));
        if (msg.id && pendentes.has(msg.id)) {
          const { resolve, reject } = pendentes.get(msg.id);
          pendentes.delete(msg.id);
          if (msg.error) reject(new Error(msg.error.message));
          else resolve(msg.result);
        }
      };
      const cdp = (method, params = {}) => new Promise((resolve, reject) => {
        const id = ++seq;
        pendentes.set(id, { resolve, reject });
        ws.send(JSON.stringify({ id, method, params }));
      });
      const evalJs = async (expression) => {
        const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
        if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
        return r.result?.value;
      };

      await cdp("Page.enable");
      await cdp("Page.navigate", { url: `http://127.0.0.1:${port}/teste?porta=${port}` });

      // espera o cartão e as 2 imagens locais carregarem
      for (let i = 0; i < 40; i++) {
        const pronto = await evalJs(`(() => {
          const card = document.querySelector(".nc-img-ext");
          const imgs = [...document.querySelectorAll("img")];
          return Boolean(card && imgs.length === 2 && imgs.every(x => x.complete && x.naturalWidth === 1));
        })()`);
        if (pronto) break;
        await new Promise((r) => setTimeout(r, 100));
      }

      const antes = await evalJs(`(() => ({
        cartao: document.querySelector(".nc-img-ext-titulo")?.textContent,
        alt: document.querySelector(".nc-img-ext-alt")?.textContent,
        imgs: [...document.querySelectorAll("img")].map(x => ({ src: x.getAttribute("src"), ok: x.complete && x.naturalWidth === 1 })),
      }))()`);

      assert.equal(hitsExternos, 0, "nenhuma requisição externa pode acontecer antes do clique");
      assert.equal(hitsLocais, 1, "imagem /api/local.png deve carregar automaticamente");
      assert.equal(antes.cartao, "Imagem de exemplo.test");
      assert.equal(antes.alt, "segredo");
      assert.equal(antes.imgs.length, 2);
      assert.ok(antes.imgs.every((x) => x.ok), `imagens locais deviam estar carregadas: ${JSON.stringify(antes.imgs)}`);

      // clica em "Carregar"
      await evalJs(`document.querySelector(".nc-img-ext-btn").click()`);

      for (let i = 0; i < 40; i++) {
        const ok = await evalJs(`(() => {
          const img = [...document.querySelectorAll("img")].find(x => (x.getAttribute("src") || "").includes("exemplo.test"));
          return Boolean(img && img.complete && img.naturalWidth === 1);
        })()`);
        if (ok) break;
        await new Promise((r) => setTimeout(r, 100));
      }

      const depois = await evalJs(`(() => ({
        cartao: Boolean(document.querySelector(".nc-img-ext")),
        externa: [...document.querySelectorAll("img")].find(x => (x.getAttribute("src") || "").includes("exemplo.test"))?.naturalWidth ?? 0,
      }))()`);

      assert.equal(hitsExternos, 1, "após clicar em Carregar, deve fazer exatamente 1 requisição externa");
      assert.equal(depois.cartao, false, "cartão deve sumir após carregar");
      assert.equal(depois.externa, 1, "imagem externa deve carregar após o clique");
      ws.close();
    } finally {
      chrome.kill("SIGKILL");
      srv.close();
    }
  });
} else {
  console.log("aviso: Chromium não encontrado, pulando teste E2E em navegador");
}

console.log(`${feitos} casos ok`);
