// Ida e volta de listas mistas (itens comuns + tarefas) no editor Tiptap dos documentos (issue #113).
// Uso: bun scripts/teste-lista-documento.mjs
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

const CHROMIUM = ["/usr/bin/chromium", "/usr/bin/google-chrome"].find((p) => existsSync(p));
assert.ok(CHROMIUM, "Chromium/Chrome não encontrado para rodar o teste real do Tiptap");

const res = (pkg) => JSON.stringify(new URL(import.meta.resolve(pkg)).pathname);
const blocosPath = JSON.stringify(path.resolve("src/components/EditorBlocos.tsx"));

const tmpDir = mkdtempSync(path.join(os.tmpdir(), "atelier-lista-doc-"));
const entry = path.join(tmpDir, "entry.ts");
writeFileSync(entry, `
  import { Editor } from ${res("@tiptap/core")};
  import StarterKit from ${res("@tiptap/starter-kit")};
  import TaskList from ${res("@tiptap/extension-task-list")};
  import TaskItem from ${res("@tiptap/extension-task-item")};
  import Placeholder from ${res("@tiptap/extension-placeholder")};
  import Link from ${res("@tiptap/extension-link")};
  import { Markdown } from ${res("tiptap-markdown")};
  import { blocosDeTabela, BlocoCodigo, Imagem, TarefasCompactas } from ${blocosPath};

  function criarEditor(content: string) {
    const el = document.createElement("div");
    document.body.appendChild(el);
    const editor = new Editor({
      element: el,
      extensions: [
        StarterKit.configure({ codeBlock: false }),
        BlocoCodigo,
        ...blocosDeTabela,
        Imagem,
        TaskList,
        TarefasCompactas,
        TaskItem.configure({ nested: true }),
        Link,
        Placeholder,
        Markdown.configure({ html: false, linkify: true, transformPastedText: true, breaks: false }),
      ],
      content,
    });
    return {
      editor,
      destruir() {
        editor.destroy();
        el.remove();
      },
    };
  }

  function idaEVolta(md: string) {
    const inst = criarEditor(md);
    const primeiro = (inst.editor.storage as any).markdown.getMarkdown();
    inst.editor.commands.setContent(primeiro);
    const segundo = (inst.editor.storage as any).markdown.getMarkdown();
    inst.destruir();
    return { primeiro, segundo };
  }

  const casos = [
    { nome: "comum + tarefa", md: "- um\\n- [ ] três", exato: false },
    { nome: "vários comuns + tarefa", md: "- um\\n- dois\\n- [ ] três", exato: false },
    { nome: "tarefa + comum", md: "- [ ] tarefa\\n- item comum", exato: false },
    { nome: "alternados", md: "- um\\n- [ ] dois\\n- três\\n- [x] quatro", exato: false },
    { nome: "aninhada mista em item comum", md: "- um\\n  - dois\\n  - [ ] três\\n- quatro", exato: false },
    { nome: "aninhada mista em tarefa", md: "- [ ] tarefa\\n  - sub-item\\n  - [x] sub-tarefa", exato: false },
    { nome: "numerada mista com tarefa", md: "1. um\\n2. [ ] dois\\n3. três", exato: false },
    { nome: "pura de tarefas", md: "- [ ] a\\n- [x] b", exato: true },
    { nome: "pura comum", md: "- a\\n- b", exato: true },
    { nome: "pura numerada", md: "1. um\\n2. dois", exato: true },
    { nome: "pura aninhada comum", md: "- um\\n  - dois\\n- três", exato: true },
    { nome: "sublista de tarefas em item comum", md: "- um\\n  - [ ] sub-tarefa\\n- dois", exato: true },
    { nome: "sublista comum em tarefa", md: "- [ ] tarefa\\n  - sub-item", exato: true },
  ];

  async function run() {
    try {
      const resultados = casos.map((c) => ({ ...c, ...idaEVolta(c.md) }));
      await fetch("/done", { method: "POST", body: JSON.stringify({ ok: true, resultados }) });
    } catch (e) {
      await fetch("/done", { method: "POST", body: JSON.stringify({ ok: false, erro: String(e) }) });
    }
  }
  run();
`);

let built;
try {
  built = await Bun.build({
    entrypoints: [entry],
    format: "esm",
    target: "browser",
    define: { "import.meta.env.VITE_ATELIER_API": JSON.stringify("/api") },
  });
} finally {
  rmSync(tmpDir, { recursive: true, force: true });
}
assert.ok(built.success, built.logs.map(String).join("\n"));
const js = await built.outputs[0].text();

let payload;
const srv = http.createServer((req, res) => {
  if (req.url === "/bundle.js") {
    res.writeHead(200, { "Content-Type": "application/javascript; charset=utf-8" });
    res.end(js);
    return;
  }
  if (req.url === "/done") {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      payload = JSON.parse(body);
      res.end("ok");
    });
    return;
  }
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
  res.end('<!doctype html><meta charset="utf-8"><script type="module" src="/bundle.js"></script>');
});

await new Promise((ok) => srv.listen(0, "127.0.0.1", ok));
const { port } = srv.address();
const proc = spawn(CHROMIUM, [
  "--headless=new",
  "--no-sandbox",
  "--disable-gpu",
  "--dump-dom",
  "--virtual-time-budget=4000",
  `http://127.0.0.1:${port}/`,
]);
await new Promise((ok) => proc.on("close", ok));
srv.close();

assert.ok(payload?.ok, `falha ao rodar Tiptap no Chromium: ${payload?.erro ?? "sem resposta"}`);

let feitos = 0;
for (const r of payload.resultados) {
  // nenhuma lista deve ganhar tarefa vazia fantasma ("- [ ] " sem texto)
  assert.ok(!/^- \[ \] $/m.test(r.primeiro), `${r.nome}: ganhou tarefa vazia!\n${r.primeiro}`);
  // ida e volta após salvar deve ser idêntica (estável)
  assert.equal(r.segundo, r.primeiro, `${r.nome}: segunda ida e volta divergiu`);
  if (r.exato) {
    assert.equal(r.primeiro, r.md, `${r.nome}: lista pura alterada\nesperado:\n${r.md}\nobtido:\n${r.primeiro}`);
  }
  feitos++;
  console.log(`ok  ${r.nome}`);
}
console.log(`${feitos} casos ok`);
