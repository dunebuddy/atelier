// Testes do verificador do vocabulário congelado (scripts/conferir-vocabulario.mjs, issue #138).
import assert from "node:assert/strict";
import { conferirTexto } from "./conferir-vocabulario.mjs";

let passou = 0;
function teste(nome, fn) {
  fn();
  passou++;
  console.log(`  ok  ${nome}`);
}
const rodar = (fonte, aceitos = ["bancada_id", "bancadas"]) => {
  const erros = [];
  const n = conferirTexto(fonte, "x.rs", erros, aceitos);
  return { erros, n };
};

console.log("teste-vocabulario:");

teste("campo de vocabulário sem rename é erro; com rename da v0.7.5, passa", () => {
  assert.equal(rodar(`#[derive(Serialize)]\npub struct A {\n    pub workspace_id: String,\n}`).erros.length, 1);
  const ok = rodar(`#[derive(Serialize)]\npub struct A {\n    #[serde(rename = "bancada_id")]\n    pub workspace_id: String,\n}`);
  assert.deepEqual(ok.erros, []);
});

teste("rename com string arbitrária não vale: tem de ser um nome do fio da v0.7.5", () => {
  const { erros } = rodar(`#[derive(Serialize)]\npub struct A {\n    #[serde(rename = "workspace_id")]\n    pub workspace_id: String,\n    #[serde(rename = "qualquer_coisa")]\n    pub workspaces: Vec<String>,\n}`);
  assert.equal(erros.length, 2);
  assert.match(erros[0], /workspace_id.*não é um nome do fio da v0\.7\.5/);
  assert.match(erros[1], /qualquer_coisa/);
});

teste("rename(serialize, deserialize) confere os dois lados", () => {
  const bom = rodar(`#[derive(Serialize)]\npub struct A {\n    #[serde(rename(serialize = "bancadas", deserialize = "bancadas"))]\n    pub workspaces: u8,\n}`);
  assert.deepEqual(bom.erros, []);
  const ruim = rodar(`#[derive(Serialize)]\npub struct A {\n    #[serde(rename(serialize = "bancadas", deserialize = "workspaces"))]\n    pub workspaces: u8,\n}`);
  assert.equal(ruim.erros.length, 1);
});

teste("#[cfg(test)] pula só o bloco: o que vem depois do `mod testes` continua sendo varrido", () => {
  const fonte = [
    "#[derive(Serialize)]",
    "pub struct Antes { pub workspace_id: String }",
    "",
    "#[cfg(test)]",
    "mod testes {",
    "    #[derive(Serialize)]",
    "    struct DeTeste { workspace_id: String }",
    "    fn f() { let _ = 1; }",
    "}",
    "",
    "#[derive(Serialize)]",
    "pub struct Depois {",
    "    pub workspaces: Vec<String>,",
    "}",
  ].join("\n");
  const { erros } = rodar(fonte);
  const alvos = erros.map((e) => e.match(/`(\w+)` de `(\w+)`/).slice(1).join("/"));
  assert.deepEqual(alvos, ["workspace_id/Antes", "workspaces/Depois"], "testes ignorados; antes e depois conferidos");
  // o número da linha continua o do arquivo
  assert.match(erros[1], /x\.rs:13:/);
});

teste("#[cfg(test)] em item de uma linha, função e `use`", () => {
  const fonte = [
    "#[cfg(test)]",
    "use foo::bar;",
    "#[cfg(test)]",
    "#[allow(dead_code)]",
    "fn auxiliar() -> u8 { 1 }",
    "#[derive(Deserialize)]",
    "pub struct Real { pub bancada_x: u8 }",
  ].join("\n");
  assert.equal(rodar(fonte).erros.length, 1);
});

teste("struct e enum de uma linha só são lidos", () => {
  const um = rodar(`#[derive(Serialize)] pub struct U { pub workspace_id: String, #[serde(rename = "bancadas")] pub workspaces: u8, pub ok: u8 }`);
  assert.equal(um.erros.length, 1);
  assert.match(um.erros[0], /workspace_id/);
  assert.equal(um.n, 3);
  const en = rodar(`#[derive(Serialize)]\npub enum E { Workspace, #[serde(rename = "bancada_id")] OutroWorkspace, V { workspace_id: u8 } }`);
  assert.equal(en.erros.length, 2, "variante Workspace e o campo workspace_id da variante-struct");
});

teste("campo com #[serde(skip)] (ou skip_serializing + skip_deserializing) não vai para o fio", () => {
  const fonte = [
    "#[derive(Serialize, Deserialize)]",
    "pub struct S {",
    "    #[serde(skip)]",
    "    pub workspace_cache: u8,",
    "    #[serde(skip_serializing, skip_deserializing)]",
    "    pub workspace_a: u8,",
    "    #[serde(skip_serializing)]",
    "    pub workspace_so_metade: u8,",
    "}",
  ].join("\n");
  const { erros } = rodar(fonte);
  assert.equal(erros.length, 1, "só o que pula uma das pontas continua no fio");
  assert.match(erros[0], /workspace_so_metade/);
});

teste("tipo sem derive de serde e tipos genéricos de vírgula não atrapalham", () => {
  const fonte = [
    "pub struct SemSerde { pub workspace_id: String }",
    "#[derive(Serialize)]",
    "pub struct G { pub mapa: HashMap<String, Vec<u8>>, #[serde(rename = \"bancada_id\")] pub workspace_id: String }",
  ].join("\n");
  assert.deepEqual(rodar(fonte).erros, []);
});

teste("duas declarações de uma linha seguidas: uma não engole a outra", () => {
  // a leitura de uma linha só não pode engolir a próxima declaração
  const fonte = `#[derive(Serialize)]\npub struct A { pub x: u8 }\n#[derive(Serialize)]\npub struct B { pub workspace_id: u8 }`;
  assert.equal(rodar(fonte).erros.length, 1);
});

console.log(`${passou} testes passaram`);
