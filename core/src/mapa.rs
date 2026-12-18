//! Mapa do atelier: arquivo `*.map.json` na pasta do documento, um quadro livre de nós (texto, grupo, arquivo,
//! documento, link) ligados por setas. O formato nasceu do JSON Canvas (Obsidian), com extensões do atelier. A tela é
//! `src/components/Mapa.tsx`; aqui ficam o resumo (para o `ler_documento`), as operações atômicas do MCP e a
//! conversão de/para `.canvas`. Toda operação lê o arquivo do disco na hora, muda só o que foi pedido e grava de
//! forma atômica: o Paulo mexe no mapa na tela ao mesmo tempo, e a tela junta as duas mudanças sem perder nenhuma.
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// O formato, para o agente (ferramenta `mapa`, ação "formato").
pub const FORMATO: &str = r##"MAPA DO ATELIER — arquivo `<nome>.map.json`, na pasta do documento (de costume em `artefatos/`).
O atelier abre esse arquivo numa tela de mapa (clique na árvore de arquivos, ou `tela` abrir arquivo): um quadro livre
com nós e setas, para o Paulo ver e organizar o raciocínio (personagens e cenas de uma história, módulos de um
sistema, etapas de um fluxo, ideias soltas). O Paulo também EDITA o mapa na tela (move, redimensiona, cria, apaga).
Use mapa quando a relação entre as coisas importa (quem leva a quem, o que está dentro de quê). Lista simples de
passos é checklist; texto corrido é markdown.

{
  "atelier": "mapa", "versao": 1,
  "titulo": "Opcional",
  "nodes": [
    { "id": "n-a1b2c3d4", "type": "text",  "x": 120, "y": 80,  "width": 320, "height": 200, "color": "4", "text": "# Cena\nMarkdown" },
    { "id": "n-grp1",     "type": "group", "x": 60,  "y": 20,  "width": 820, "height": 520, "color": "6", "label": "Ato 1" },
    { "id": "n-arq1",     "type": "file",  "x": 480, "y": 80,  "width": 320, "height": 240, "file": "insumos/mapa.png", "subpath": "", "label": "Mapa" },
    { "id": "n-doc1",     "type": "doc",   "x": 480, "y": 360, "width": 300, "height": 160, "doc": "a3f9c21", "label": "Personagem" },
    { "id": "n-lnk1",     "type": "link",  "x": 120, "y": 320, "width": 300, "height": 130, "url": "https://jsoncanvas.org", "label": "JSON Canvas", "text": "Nota opcional" }
  ],
  "edges": [
    { "id": "e-x1y2z3w4", "fromNode": "n-a1b2c3d4", "fromSide": "right", "fromEnd": "none",
      "toNode": "n-arq1", "toSide": "left", "toEnd": "arrow",
      "color": "1", "label": "leva até", "style": "solid", "width": 2, "curve": "curved" }
  ]
}

Nós (`type`):
- `text`: cartão de markdown (`text`).
- `group`: moldura que agrupa o que está dentro dela (`label`); crie o grupo ANTES dos nós de dentro ou posicione-o
  cobrindo a área deles. Um grupo fica por baixo dos outros nós.
- `file`: arquivo da pasta (imagem, PDF, markdown...): `file` é o caminho relativo à pasta do mapa (ou absoluto);
  `subpath` opcional (ex.: "#Título" de um markdown); `label` opcional.
- `doc`: documento do atelier: `doc` é o código ("a3f9c21"; "#a3f9c21" também vale, o `#` sai sozinho).
- `link`: site (`url` http/https), `label` e `text` (nota) opcionais.
- `shape`: forma solta para diagramas (caixas de fluxo, decisões, textos soltos). `shape`: `rect`, `rounded` (padrão),
  `ellipse`, `diamond` ou `plain` (texto solto, sem caixa nem borda); `text` opcional (rótulo centralizado dentro da
  forma); `fill`: `soft` (padrão), `solid` ou `none`. Combine com `edges` e `group` para fluxogramas editáveis.
- Tamanho padrão: 280 × 160 (grupo: 480 × 320; shape: 200 × 100, losango 160 × 120). Sem `x`/`y`, o atelier acha um lugar livre, sem sobrepor.

Cor (`color`, em nós e setas): "1" vermelho, "2" laranja, "3" amarelo, "4" verde, "5" ciano, "6" roxo (paleta do JSON
Canvas, que a tela adapta ao tema) ou um hexadecimal `#RRGGBB` / `#RGB`.

Setas (`edges`): `fromNode` e `toNode` são ids de nós que existem. Opcionais: `fromSide`/`toSide`
(top, right, bottom, left); `fromEnd` (none, arrow; padrão none) e `toEnd` (none, arrow; padrão arrow); `style` (solid,
dashed, dotted); `width` (1 a 4); `curve` (curved, straight); `color`; `label`.

REGRA DE OURO — AÇÕES ATÔMICAS: o Paulo mexe no mapa na tela enquanto você trabalha. NUNCA reescreva o arquivo inteiro
de memória: você apagaria o que ele moveu ou criou. Use as ações da ferramenta `mapa`, que leem o arquivo do disco na
hora, mudam só aquele nó ou seta e gravam de forma segura (a tela junta com o que ele está fazendo):
- `criar` (arquivo, titulo, nos, setas, sobrescrever): cria o mapa (a extensão vira `.map.json` sozinha).
- `adicionar_no` (arquivo, no) · `editar_no` (arquivo, no_id, no = só os campos a mudar; `null` limpa um opcional) ·
  `remover_no` (arquivo, no_id; as setas ligadas a ele saem junto).
- `adicionar_seta` (arquivo, seta) · `editar_seta` (arquivo, seta_id, seta) · `remover_seta` (arquivo, seta_id).
- `aplicar` (arquivo, operacoes): LOTE ATÔMICO. `operacoes` é uma lista de `{ "acao": "adicionar_no" | "editar_no" |
  "remover_no" | "adicionar_seta" | "editar_seta" | "remover_seta", "no", "no_id", "seta", "seta_id" }` (mesmos campos das
  ações individuais), executada em ordem sobre o arquivo lido UMA vez e gravada UMA vez. Tudo-ou-nada: se a operação N
  falhar, nada é gravado e o erro diz `operação N: <motivo>`. Dê `id` explícito aos nós novos: uma `adicionar_seta`
  seguinte do mesmo lote já pode apontar para ele. Use `aplicar` sempre que for adicionar ou alterar vários nós e setas
  (a tela não pisca a cada nó e não disputa com a gravação dela). Devolve `{ ok, aplicadas, resultados, nos, setas }`.
- `ler` (arquivo: devolve o mapa inteiro, `nodes` e `edges` com os ids que as outras ações pedem, mais as contagens;
  ou id = código do documento: só o resumo dos mapas da pasta dele). Leia antes de editar, para pegar os ids.
- `importar_canvas` (arquivo = `.canvas` do Obsidian, destino opcional) e `exportar_canvas` (arquivo = `.map.json`,
  destino opcional, `sobrescrever`): o export recusa um `.canvas` que já existe, salvo `sobrescrever: true`; gera JSON Canvas puro (nó `shape` vira `text`; nó `doc` vira texto com o link `atelier://doc/<código>`).

ILUSTRAÇÕES, DIAGRAMAS SVG E IMAGENS NO MAPA: quando o Paulo pedir um diagrama vetorial, ícone, ilustração ou imagem
no mapa, crie o arquivo `.svg` (ou `.png`/`.jpg`/`.webp`) dentro da pasta do documento/mapa (ex.: `insumos/diagrama.svg`)
e chame `mapa` ação `adicionar_no` com `type: "file"` e `file` = o caminho relativo (`"insumos/diagrama.svg"`): a tela
mostra o SVG/imagem limpo e ao vivo no quadro (ao regravar o arquivo, ele atualiza). Para diagramas de caixas e fluxos
que o Paulo vai EDITAR, não use SVG: monte com nós (`shape`, `text`, `group`) + `edges`.

Depois de criar ou mudar, mostre: `tela` acao "abrir" com `arquivo` = o caminho absoluto."##;

const TIPOS: &[&str] = &["text", "group", "file", "doc", "link", "shape"];
const FORMAS: &[&str] = &["rect", "rounded", "ellipse", "diamond", "plain"];
const PREENCHIMENTOS: &[&str] = &["soft", "solid", "none"];
const LADOS: &[&str] = &["top", "right", "bottom", "left"];
const PONTAS: &[&str] = &["none", "arrow"];
const ESTILOS: &[&str] = &["solid", "dashed", "dotted"];
const CURVAS: &[&str] = &["curved", "straight"];
/// Os campos da seta que só aceitam uma lista fechada de valores.
const ENUMS_SETA: &[(&str, &[&str])] =
    &[("fromSide", LADOS), ("toSide", LADOS), ("fromEnd", PONTAS), ("toEnd", PONTAS), ("style", ESTILOS), ("curve", CURVAS)];
/// Distância mínima entre um nó posicionado sozinho e os que já existem.
const FOLGA: f64 = 40.0;

pub fn eh_mapa(p: &Path) -> bool {
    p.file_name().map(|n| n.to_string_lossy().to_lowercase().ends_with(".map.json")).unwrap_or(false)
}

pub fn eh_canvas(p: &Path) -> bool {
    p.file_name().map(|n| n.to_string_lossy().to_lowercase().ends_with(".canvas")).unwrap_or(false)
}

/// Os mapas dentro da pasta (até 4 níveis; pula pastas ocultas e `node_modules`).
pub fn achar(pasta: &Path) -> Vec<PathBuf> {
    fn andar(d: &Path, nivel: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut l: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        l.sort();
        for p in l {
            let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if p.is_symlink() {
                continue;
            }
            if p.is_dir() {
                if nivel < 4 && !nome.starts_with('.') && nome != "node_modules" {
                    andar(&p, nivel + 1, out);
                }
            } else if p.is_file() && eh_mapa(&p) {
                out.push(p);
            }
        }
    }
    let mut out = vec![];
    andar(pasta, 0, &mut out);
    out
}

// ---------------------------------------------------------------------------------------------------------------
// leitura e gravação

/// Lê e confere um mapa (ou um `.canvas`): objeto JSON com `nodes` e `edges` (as que faltam viram listas vazias),
/// cada nó e seta com `id` de texto, sem repetir. Não mexe nos campos que não conhece.
pub fn ler(caminho: &Path) -> Result<Value, String> {
    let texto = std::fs::read_to_string(caminho).map_err(|e| format!("não li {}: {e}", caminho.display()))?;
    let mut v: Value = serde_json::from_str(&texto).map_err(|e| format!("JSON inválido: {e}"))?;
    let raiz = v.as_object_mut().ok_or("o mapa precisa ser um objeto JSON")?;
    for (chave, rotulo) in [("nodes", "nó"), ("edges", "seta")] {
        match raiz.get(chave) {
            None | Some(Value::Null) => {
                raiz.insert(chave.into(), json!([]));
            }
            Some(Value::Array(itens)) => {
                let mut vistos = HashSet::new();
                for item in itens {
                    let id = item.get("id").and_then(Value::as_str).filter(|i| !i.is_empty());
                    let id = id.ok_or_else(|| format!("{rotulo} sem \"id\" de texto em \"{chave}\""))?;
                    if !vistos.insert(id) {
                        return Err(format!("{rotulo} com id repetido: \"{id}\""));
                    }
                }
            }
            Some(_) => return Err(format!("\"{chave}\" precisa ser uma lista")),
        }
    }
    Ok(v)
}

/// Grava de forma atômica: escreve num temporário na mesma pasta e troca pelo arquivo (rename substitui no Linux e
/// no Windows). Quem está lendo ou observando o arquivo vê sempre o antigo inteiro ou o novo inteiro.
fn gravar(caminho: &Path, v: &Value) -> Result<(), String> {
    let texto = serde_json::to_string_pretty(v).map_err(|e| e.to_string())? + "\n";
    let nome = caminho.file_name().map(|n| n.to_string_lossy().to_string()).ok_or("caminho sem nome de arquivo")?;
    let temporario = caminho.with_file_name(format!(".{nome}.{}.tmp", aleatorio()));
    std::fs::write(&temporario, texto).map_err(|e| format!("não gravei {}: {e}", temporario.display()))?;
    std::fs::rename(&temporario, caminho).map_err(|e| {
        let _ = std::fs::remove_file(&temporario);
        format!("não gravei {}: {e}", caminho.display())
    })
}

/// 8 caracteres hexadecimais aleatórios.
fn aleatorio() -> String {
    let mut b = [0u8; 4];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn id_novo(prefixo: &str, usados: &HashSet<String>) -> String {
    loop {
        let id = format!("{prefixo}-{}", aleatorio());
        if !usados.contains(&id) {
            return id;
        }
    }
}

fn ids_de(doc: &Value, chave: &str) -> HashSet<String> {
    doc[chave].as_array().into_iter().flatten().filter_map(|x| x["id"].as_str().map(String::from)).collect()
}

/// Lê o mapa do disco, aplica a mudança e grava. A mudança devolve o que o MCP responde.
fn modificar(caminho: &Path, mudar: impl FnOnce(&mut Value) -> Result<Value, String>) -> Result<Value, String> {
    if !eh_mapa(caminho) {
        return Err("o arquivo precisa terminar em .map.json".into());
    }
    let mut doc = ler(caminho)?;
    let resposta = mudar(&mut doc)?;
    gravar(caminho, &doc)?;
    Ok(resposta)
}

fn caminho_relativo(p: &Path, base: Option<&Path>) -> String {
    let rel = base.and_then(|b| p.strip_prefix(b).ok()).or_else(|| p.file_name().map(Path::new)).unwrap_or(p);
    rel.to_string_lossy().replace('\\', "/")
}

/// Resumo de um mapa: quantos nós, grupos e setas, e quantos nós de cada tipo.
pub fn resumo(caminho: &Path, base: Option<&Path>) -> Value {
    let relativo = caminho_relativo(caminho, base);
    let v = match ler(caminho) {
        Ok(v) => v,
        Err(e) => return json!({ "arquivo": caminho, "relativo": relativo, "erro": e }),
    };
    let nos = v["nodes"].as_array().cloned().unwrap_or_default();
    let mut tipos = Map::new();
    for no in &nos {
        let t = no["type"].as_str().unwrap_or("?").to_string();
        let n = tipos.get(&t).and_then(Value::as_u64).unwrap_or(0);
        tipos.insert(t, json!(n + 1));
    }
    json!({
        "arquivo": caminho, "relativo": relativo, "titulo": v["titulo"],
        "nos": nos.len(), "grupos": tipos.get("group").cloned().unwrap_or(json!(0)),
        "setas": v["edges"].as_array().map_or(0, Vec::len), "tipos": tipos,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// validação dos campos

fn numero(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

/// Número inteiro quando não tem casas (como o JSON Canvas escreve), senão o decimal.
fn numero_json(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 { json!(n as i64) } else { json!(n) }
}

fn cor_valida(c: &str) -> bool {
    let paleta = c.len() == 1 && ('1'..='6').contains(&c.chars().next().unwrap_or(' '));
    paleta || c.strip_prefix('#').is_some_and(|h| matches!(h.len(), 3 | 6) && h.chars().all(|x| x.is_ascii_hexdigit()))
}

fn texto_de<'a>(campo: &str, v: &'a Value) -> Result<&'a str, String> {
    v.as_str().ok_or_else(|| format!("\"{campo}\" precisa ser texto"))
}

/// Texto obrigatório (não pode ser vazio nem `null`).
fn texto_cheio<'a>(campo: &str, v: &'a Value) -> Result<&'a str, String> {
    let t = texto_de(campo, v).map_err(|e| if v.is_null() { format!("\"{campo}\" é obrigatório e não pode ser null") } else { e })?.trim();
    if t.is_empty() { Err(format!("\"{campo}\" não pode ser vazio")) } else { Ok(t) }
}

fn campos_do_tipo(tipo: &str) -> &'static [&'static str] {
    match tipo {
        "text" => &["text"],
        "group" => &["label"],
        "file" => &["file", "subpath", "label"],
        "doc" => &["doc", "label"],
        "shape" => &["shape", "text", "fill"],
        _ => &["url", "label", "text"],
    }
}

/// Valida e grava um campo do nó (`null` limpa o opcional; erro se for obrigatório).
fn aplicar_campo_no(m: &mut Map<String, Value>, tipo: &str, campo: &str, v: &Value) -> Result<(), String> {
    const COMUNS: &[&str] = &["x", "y", "width", "height", "color"];
    if !COMUNS.contains(&campo) && !campos_do_tipo(tipo).contains(&campo) {
        let validos = COMUNS.iter().chain(campos_do_tipo(tipo)).copied().collect::<Vec<_>>().join(", ");
        return Err(format!("o campo \"{campo}\" não existe em nó do tipo \"{tipo}\" (use: {validos})"));
    }
    let novo = match campo {
        "x" | "y" | "width" | "height" => {
            let n = numero(v).ok_or_else(|| format!("\"{campo}\" precisa ser um número"))?;
            if matches!(campo, "width" | "height") && n <= 0.0 {
                return Err(format!("\"{campo}\" precisa ser maior que zero"));
            }
            Some(numero_json(n))
        }
        "color" if v.is_null() => None,
        "color" => {
            // aceita o número da paleta (4) como "4"
            let c = v.as_u64().map(|n| n.to_string()).unwrap_or_else(|| v.as_str().unwrap_or("").to_string());
            if !cor_valida(&c) {
                return Err(format!("cor inválida {v}: use \"1\" a \"6\" ou #RRGGBB / #RGB"));
            }
            Some(json!(c))
        }
        "file" => Some(json!(texto_cheio(campo, v)?)),
        "shape" | "fill" if v.is_null() && campo == "fill" => None,
        "shape" | "fill" => {
            let validos = if campo == "shape" { FORMAS } else { PREENCHIMENTOS };
            let t = v.as_str().filter(|t| validos.contains(t));
            Some(json!(t.ok_or_else(|| format!("\"{campo}\" precisa ser um de: {} (veio {v})", validos.join(", ")))?))
        }
        "doc" => {
            let codigo = texto_cheio(campo, v)?.trim_start_matches('#');
            if codigo.is_empty() || !codigo.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(format!("\"doc\" precisa ser o código do documento (ex.: \"a3f9c21\"), veio {v}"));
            }
            Some(json!(codigo))
        }
        "url" => {
            let url = texto_cheio(campo, v)?;
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(char::is_whitespace) {
                return Err(format!("\"url\" precisa ser um endereço http(s) sem espaços, veio {v}"));
            }
            Some(json!(url))
        }
        // `text` do nó de texto nunca some: limpar vira vazio
        "text" if v.is_null() && tipo == "text" => Some(json!("")),
        "text" | "label" | "subpath" if v.is_null() => None,
        "text" => Some(json!(texto_de(campo, v)?)),
        _ => Some(texto_de(campo, v)?).filter(|t| !t.is_empty()).map(|t| json!(t)),
    };
    match novo {
        Some(n) => m.insert(campo.into(), n),
        None => m.remove(campo),
    };
    Ok(())
}

/// Valida e grava um campo da seta.
fn aplicar_campo_seta(m: &mut Map<String, Value>, campo: &str, v: &Value) -> Result<(), String> {
    let novo = if let Some((_, validos)) = ENUMS_SETA.iter().find(|(c, _)| *c == campo) {
        match v {
            Value::Null => None,
            _ => {
                let t = v.as_str().filter(|t| validos.contains(t));
                Some(json!(t.ok_or_else(|| format!("\"{campo}\" inválido {v} (use: {})", validos.join(", ")))?))
            }
        }
    } else {
        match campo {
            "fromNode" | "toNode" => Some(json!(texto_cheio(campo, v)?)),
            "width" if v.is_null() => None,
            "width" => match numero(v).filter(|n| (1.0..=4.0).contains(n)) {
                Some(n) => Some(numero_json(n)),
                None => return Err(format!("\"width\" da seta precisa ser um número de 1 a 4, veio {v}")),
            },
            "color" if v.is_null() => None,
            "color" => {
                let c = v.as_u64().map(|n| n.to_string()).unwrap_or_else(|| v.as_str().unwrap_or("").to_string());
                if !cor_valida(&c) {
                    return Err(format!("cor inválida {v}: use \"1\" a \"6\" ou #RRGGBB / #RGB"));
                }
                Some(json!(c))
            }
            "label" if v.is_null() => None,
            "label" => Some(texto_de(campo, v)?).filter(|t| !t.is_empty()).map(|t| json!(t)),
            _ => {
                let validos = ["fromNode", "toNode", "color", "label", "width"].into_iter().chain(ENUMS_SETA.iter().map(|(c, _)| *c));
                return Err(format!("campo desconhecido na seta: \"{campo}\" (use: {})", validos.collect::<Vec<_>>().join(", ")));
            }
        }
    };
    match novo {
        Some(n) => m.insert(campo.into(), n),
        None => m.remove(campo),
    };
    Ok(())
}

/// O primeiro lugar livre (em grade, a partir do canto de cima e da esquerda do que já existe) onde cabe w × h.
fn posicao_livre(nos: &[Value], w: f64, h: f64) -> (f64, f64) {
    let caixas: Vec<(f64, f64, f64, f64)> =
        nos.iter().filter_map(|n| Some((numero(&n["x"])?, numero(&n["y"])?, numero(&n["width"])?, numero(&n["height"])?))).collect();
    if caixas.is_empty() {
        return (0.0, 0.0);
    }
    let x0 = caixas.iter().map(|c| c.0).fold(f64::MAX, f64::min);
    let y0 = caixas.iter().map(|c| c.1).fold(f64::MAX, f64::min);
    let livre = |x: f64, y: f64| {
        caixas.iter().all(|&(cx, cy, cw, ch)| x + w + FOLGA <= cx || cx + cw + FOLGA <= x || y + h + FOLGA <= cy || cy + ch + FOLGA <= y)
    };
    for linha in 0..200 {
        for coluna in 0..4 {
            let (x, y) = (x0 + coluna as f64 * (w + 2.0 * FOLGA), y0 + linha as f64 * (h + 2.0 * FOLGA));
            if livre(x, y) {
                return (x, y);
            }
        }
    }
    (x0, caixas.iter().map(|c| c.1 + c.3).fold(f64::MIN, f64::max) + FOLGA)
}

// ---------------------------------------------------------------------------------------------------------------
// operações sobre o documento em memória (as públicas leem e gravam o arquivo em volta delas)

fn inserir_no(doc: &mut Value, entrada: &Value) -> Result<Value, String> {
    let entrada = entrada.as_object().ok_or("o nó precisa ser um objeto JSON")?;
    let tipo = entrada.get("type").and_then(Value::as_str).filter(|t| TIPOS.contains(t));
    let tipo = tipo.ok_or_else(|| format!("o nó precisa de \"type\": {}", TIPOS.join(", ")))?;
    let usados = ids_de(doc, "nodes");
    let id = match entrada.get("id") {
        None | Some(Value::Null) => id_novo("n", &usados),
        Some(i) => texto_cheio("id", i)?.to_string(),
    };
    if usados.contains(&id) {
        return Err(format!("já existe um nó com id \"{id}\""));
    }
    let mut campos = Map::new();
    for (k, v) in entrada.iter().filter(|(k, v)| !matches!(k.as_str(), "id" | "type") && !v.is_null()) {
        aplicar_campo_no(&mut campos, tipo, k, v)?;
    }
    match tipo {
        "file" | "doc" | "link" => {
            let obrigatorio = campos_do_tipo(tipo)[0];
            if !campos.contains_key(obrigatorio) {
                return Err(format!("nó do tipo \"{tipo}\" precisa de \"{obrigatorio}\""));
            }
        }
        "text" => {
            campos.entry("text").or_insert(json!(""));
        }
        "shape" => {
            campos.entry("shape").or_insert(json!("rounded"));
            campos.entry("fill").or_insert(json!("soft"));
        }
        _ => {}
    }
    let (padrao_l, padrao_a) = match tipo {
        "group" => (480.0, 320.0),
        "shape" if campos.get("shape").and_then(Value::as_str) == Some("diamond") => (160.0, 120.0),
        "shape" => (200.0, 100.0),
        _ => (280.0, 160.0),
    };
    let tamanho = |c: &str, padrao: f64| campos.get(c).and_then(numero).unwrap_or(padrao);
    let (w, h) = (tamanho("width", padrao_l), tamanho("height", padrao_a));
    let (livre_x, livre_y) = posicao_livre(doc["nodes"].as_array().map_or(&[], Vec::as_slice), w, h);
    let (x, y) = (campos.get("x").and_then(numero).unwrap_or(livre_x), campos.get("y").and_then(numero).unwrap_or(livre_y));
    // ordem do arquivo: id, type, geometria e depois o resto
    let mut no = Map::new();
    no.insert("id".into(), json!(id));
    no.insert("type".into(), json!(tipo));
    for (c, n) in [("x", x), ("y", y), ("width", w), ("height", h)] {
        no.insert(c.into(), numero_json(n));
    }
    for (k, v) in campos {
        no.entry(k).or_insert(v);
    }
    let no = Value::Object(no);
    doc["nodes"].as_array_mut().ok_or("o mapa não tem a lista \"nodes\"")?.push(no.clone());
    Ok(no)
}

fn inserir_seta(doc: &mut Value, entrada: &Value) -> Result<Value, String> {
    let entrada = entrada.as_object().ok_or("a seta precisa ser um objeto JSON")?;
    let usados = ids_de(doc, "edges");
    let id = match entrada.get("id") {
        None | Some(Value::Null) => id_novo("e", &usados),
        Some(i) => texto_cheio("id", i)?.to_string(),
    };
    if usados.contains(&id) {
        return Err(format!("já existe uma seta com id \"{id}\""));
    }
    let mut seta = Map::new();
    seta.insert("id".into(), json!(id));
    for (k, v) in entrada.iter().filter(|(k, v)| k.as_str() != "id" && !v.is_null()) {
        aplicar_campo_seta(&mut seta, k, v)?;
    }
    conferir_pontas(doc, &seta, &["fromNode", "toNode"], true)?;
    let seta = Value::Object(seta);
    doc["edges"].as_array_mut().ok_or("o mapa não tem a lista \"edges\"")?.push(seta.clone());
    Ok(seta)
}

/// As pontas da seta (`fromNode`/`toNode`) têm de apontar para nós que existem. Com `obrigatorias`, também têm de estar lá.
fn conferir_pontas(doc: &Value, seta: &Map<String, Value>, campos: &[&str], obrigatorias: bool) -> Result<(), String> {
    let nos = ids_de(doc, "nodes");
    for campo in campos {
        match seta.get(*campo).and_then(Value::as_str) {
            None if obrigatorias => return Err(format!("a seta precisa de \"{campo}\" (id de um nó)")),
            Some(id) if !nos.contains(id) => return Err(format!("\"{campo}\": não há nó com id \"{id}\"")),
            _ => {}
        }
    }
    Ok(())
}

/// Troca o item `id` da lista pelo resultado do patch. O patch mexe só nos campos enviados; o resto (inclusive o que
/// o atelier não conhece) fica como está.
fn editar_item(
    doc: &mut Value,
    lista: &str,
    rotulo: &str,
    id: &str,
    mudancas: &Value,
    mut aplicar: impl FnMut(&mut Map<String, Value>, &str, &Value) -> Result<(), String>,
) -> Result<Map<String, Value>, String> {
    let mudancas = mudancas.as_object().ok_or("as mudanças precisam ser um objeto JSON")?;
    let item = doc[lista].as_array_mut().and_then(|l| l.iter_mut().find(|x| x["id"].as_str() == Some(id)));
    let item = item.and_then(Value::as_object_mut).ok_or_else(|| format!("não há {rotulo} com id \"{id}\""))?;
    let mut novo = item.clone();
    for (k, v) in mudancas {
        match k.as_str() {
            "id" | "type" if novo.get(k) == Some(v) => {}
            "id" | "type" => return Err(format!("não dá para mudar \"{k}\" de um {rotulo}: remova e crie de novo")),
            _ => aplicar(&mut novo, k, v)?,
        }
    }
    *item = novo.clone();
    Ok(novo)
}

// ---------------------------------------------------------------------------------------------------------------
// operações do MCP

/// `<nome>.map.json` a partir de um caminho qualquer (`plano`, `plano.json`, `plano.canvas`, `plano.map.json`).
fn com_extensao_mapa(p: &Path) -> PathBuf {
    let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if eh_mapa(p) {
        return p.to_path_buf();
    }
    let minusculo = nome.to_lowercase();
    let sem = [".json", ".canvas"].iter().find(|e| minusculo.ends_with(*e)).map_or(nome.as_str(), |e| &nome[..nome.len() - e.len()]);
    let sem = if sem.to_lowercase().ends_with(".map") { &sem[..sem.len() - 4] } else { sem };
    p.with_file_name(format!("{sem}.map.json"))
}

/// O nome sem a extensão (`.map.json` ou `.canvas`), para derivar o do outro formato.
fn nome_base(p: &Path) -> String {
    let nome = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let minusculo = nome.to_lowercase();
    [".map.json", ".canvas"].iter().find(|e| minusculo.ends_with(*e)).map_or(nome.clone(), |e| nome[..nome.len() - e.len()].to_string())
}

/// Cria um mapa (com os nós e setas dados, se houver) e devolve o resumo. Não sobrescreve sem `sobrescrever`.
pub fn criar(caminho: &Path, titulo: Option<&str>, nos: Option<Vec<Value>>, setas: Option<Vec<Value>>, sobrescrever: bool) -> Result<Value, String> {
    let caminho = com_extensao_mapa(caminho);
    if caminho.exists() && !sobrescrever {
        return Err(format!("{} já existe (use sobrescrever: true para trocar)", caminho.display()));
    }
    let mut doc = json!({ "atelier": "mapa", "versao": 1 });
    if let Some(t) = titulo.map(str::trim).filter(|t| !t.is_empty()) {
        doc["titulo"] = json!(t);
    }
    doc["nodes"] = json!([]);
    doc["edges"] = json!([]);
    for (i, no) in nos.iter().flatten().enumerate() {
        inserir_no(&mut doc, no).map_err(|e| format!("nó {}: {e}", i + 1))?;
    }
    for (i, seta) in setas.iter().flatten().enumerate() {
        inserir_seta(&mut doc, seta).map_err(|e| format!("seta {}: {e}", i + 1))?;
    }
    if let Some(pasta) = caminho.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(pasta).map_err(|e| format!("não criei {}: {e}", pasta.display()))?;
    }
    gravar(&caminho, &doc)?;
    Ok(resumo(&caminho, caminho.parent()))
}

fn editar_no_doc(doc: &mut Value, id: &str, mudancas: &Value) -> Result<Value, String> {
    let tipo = doc["nodes"].as_array().and_then(|l| l.iter().find(|x| x["id"].as_str() == Some(id))).and_then(|x| x["type"].as_str());
    let tipo = tipo.unwrap_or("text").to_string();
    let no = editar_item(doc, "nodes", "nó", id, mudancas, |m, k, v| aplicar_campo_no(m, &tipo, k, v))?;
    Ok(json!({ "ok": true, "no": no }))
}

fn remover_no_doc(doc: &mut Value, id: &str) -> Result<Value, String> {
    let nos = doc["nodes"].as_array_mut().ok_or("o mapa não tem a lista \"nodes\"")?;
    let antes = nos.len();
    nos.retain(|x| x["id"].as_str() != Some(id));
    if nos.len() == antes {
        return Err(format!("não há nó com id \"{id}\""));
    }
    let setas = doc["edges"].as_array_mut().ok_or("o mapa não tem a lista \"edges\"")?;
    let total = setas.len();
    setas.retain(|x| x["fromNode"].as_str() != Some(id) && x["toNode"].as_str() != Some(id));
    Ok(json!({ "ok": true, "removido": id, "setas_removidas": total - setas.len() }))
}

fn editar_seta_doc(doc: &mut Value, id: &str, mudancas: &Value) -> Result<Value, String> {
    let nos = ids_de(doc, "nodes");
    let seta = editar_item(doc, "edges", "seta", id, mudancas, |m, k, v| {
        aplicar_campo_seta(m, k, v)?;
        match m.get(k).and_then(Value::as_str).filter(|n| matches!(k, "fromNode" | "toNode") && !nos.contains(*n)) {
            Some(n) => Err(format!("\"{k}\": não há nó com id \"{n}\"")),
            None => Ok(()),
        }
    })?;
    Ok(json!({ "ok": true, "seta": seta }))
}

fn remover_seta_doc(doc: &mut Value, id: &str) -> Result<Value, String> {
    let setas = doc["edges"].as_array_mut().ok_or("o mapa não tem a lista \"edges\"")?;
    let antes = setas.len();
    setas.retain(|x| x["id"].as_str() != Some(id));
    if setas.len() == antes {
        return Err(format!("não há seta com id \"{id}\""));
    }
    Ok(json!({ "ok": true, "removida": id }))
}

/// Acrescenta um nó (sem `x`/`y`, num lugar livre) e devolve o nó criado.
pub fn adicionar_no(caminho: &Path, no: Value) -> Result<Value, String> {
    modificar(caminho, |doc| Ok(json!({ "ok": true, "no": inserir_no(doc, &no)? })))
}

/// Muda só os campos enviados do nó `id`; `null` limpa um campo opcional.
pub fn editar_no(caminho: &Path, id: &str, mudancas: Value) -> Result<Value, String> {
    modificar(caminho, |doc| editar_no_doc(doc, id, &mudancas))
}

/// Remove o nó e as setas ligadas a ele.
pub fn remover_no(caminho: &Path, id: &str) -> Result<Value, String> {
    modificar(caminho, |doc| remover_no_doc(doc, id))
}

/// Acrescenta uma seta entre dois nós que existem e devolve a seta criada.
pub fn adicionar_seta(caminho: &Path, seta: Value) -> Result<Value, String> {
    modificar(caminho, |doc| Ok(json!({ "ok": true, "seta": inserir_seta(doc, &seta)? })))
}

/// Muda só os campos enviados da seta `id`; `null` limpa um campo opcional.
pub fn editar_seta(caminho: &Path, id: &str, mudancas: Value) -> Result<Value, String> {
    modificar(caminho, |doc| editar_seta_doc(doc, id, &mudancas))
}

pub fn remover_seta(caminho: &Path, id: &str) -> Result<Value, String> {
    modificar(caminho, |doc| remover_seta_doc(doc, id))
}

/// Executa uma lista de operações (`{ acao, no, no_id, seta, seta_id }`) sobre uma cópia em memória, em ordem, e grava
/// UMA vez, de forma atômica. Tudo-ou-nada: se a operação N falhar, nada vai para o disco. Um `id` explícito em
/// `adicionar_no` já vale para as operações seguintes do mesmo lote.
pub fn aplicar(caminho: &Path, operacoes: Vec<Value>) -> Result<Value, String> {
    modificar(caminho, |doc| {
        let mut resultados = Vec::with_capacity(operacoes.len());
        for (i, op) in operacoes.iter().enumerate() {
            let erro = |e: String| format!("operação {}: {e}", i + 1);
            let op = op.as_object().ok_or_else(|| erro("a operação precisa ser um objeto JSON".into()))?;
            let texto = |campo: &str| op.get(campo).and_then(Value::as_str).filter(|t| !t.is_empty()).ok_or_else(|| erro(format!("informe `{campo}`")));
            let objeto = |campo: &str| op.get(campo).filter(|v| v.is_object()).ok_or_else(|| erro(format!("informe `{campo}` (objeto)")));
            let acao = op.get("acao").and_then(Value::as_str).unwrap_or("");
            let r = match acao {
                "adicionar_no" => inserir_no(doc, objeto("no")?).map(|no| json!({ "ok": true, "no": no })),
                "editar_no" => editar_no_doc(doc, texto("no_id")?, objeto("no")?),
                "remover_no" => remover_no_doc(doc, texto("no_id")?),
                "adicionar_seta" => inserir_seta(doc, objeto("seta")?).map(|seta| json!({ "ok": true, "seta": seta })),
                "editar_seta" => editar_seta_doc(doc, texto("seta_id")?, objeto("seta")?),
                "remover_seta" => remover_seta_doc(doc, texto("seta_id")?),
                outra => Err(format!(
                    "ação desconhecida: {outra:?} (adicionar_no, editar_no, remover_no, adicionar_seta, editar_seta ou remover_seta)"
                )),
            };
            resultados.push(r.map_err(erro)?);
        }
        Ok(json!({
            "ok": true,
            "aplicadas": resultados.len(),
            "resultados": resultados,
            "nos": doc["nodes"].as_array().map_or(0, Vec::len),
            "setas": doc["edges"].as_array().map_or(0, Vec::len),
        }))
    })
}

// ---------------------------------------------------------------------------------------------------------------
// JSON Canvas (Obsidian)

/// Converte um `.canvas` do Obsidian em `.map.json` (por padrão `<nome>.map.json` na mesma pasta; nunca sobrescreve).
/// Fica o que for válido: nó com id único, tipo conhecido e posição; seta entre nós que ficaram.
pub fn importar_canvas(origem: &Path, destino: Option<&Path>) -> Result<Value, String> {
    if !eh_canvas(origem) {
        return Err("a origem precisa terminar em .canvas".into());
    }
    let destino = com_extensao_mapa(&destino.map_or_else(|| origem.with_file_name(nome_base(origem)), Path::to_path_buf));
    if destino.exists() {
        return Err(format!("{} já existe: informe outro `destino` ou apague o arquivo", destino.display()));
    }
    let canvas = ler(origem)?;
    let (mut nos, mut ignorados) = (Vec::new(), 0);
    let mut ids = HashSet::new();
    for no in canvas["nodes"].as_array().into_iter().flatten() {
        let valido = no["type"].as_str().is_some_and(|t| TIPOS.contains(&t) && t != "doc")
            && ["x", "y"].iter().all(|c| numero(&no[*c]).is_some())
            && ["width", "height"].iter().all(|c| numero(&no[*c]).is_some_and(|n| n > 0.0));
        match no["id"].as_str().filter(|_| valido) {
            Some(id) => {
                ids.insert(id.to_string());
                nos.push(no.clone());
            }
            None => ignorados += 1,
        }
    }
    let mut setas = Vec::new();
    for seta in canvas["edges"].as_array().into_iter().flatten() {
        let ponta = |c: &str| seta[c].as_str().is_some_and(|n| ids.contains(n));
        match seta.as_object().filter(|_| ponta("fromNode") && ponta("toNode")) {
            Some(m) => {
                let mut m = m.clone();
                // valor fora das listas do formato some (a seta fica); o resto é mantido
                m.retain(|k, v| ENUMS_SETA.iter().find(|(c, _)| c == k).is_none_or(|(_, validos)| v.as_str().is_some_and(|t| validos.contains(&t))));
                setas.push(Value::Object(m));
            }
            None => ignorados += 1,
        }
    }
    let titulo = nome_base(origem);
    let doc = json!({ "atelier": "mapa", "versao": 1, "titulo": titulo, "nodes": nos, "edges": setas });
    gravar(&destino, &doc)?;
    let mut r = resumo(&destino, destino.parent());
    r["importado_de"] = json!(origem);
    r["ignorados"] = json!(ignorados);
    Ok(r)
}

/// Gera o JSON Canvas puro (`{ nodes, edges }`) de um mapa, em `<nome>.canvas` ou `destino`. Tira o que é do atelier (`label` de file/link, `text` de link)
/// e troca nó `doc` por nó de texto com o link `atelier://doc/<código>`. Recusa um destino que já existe, salvo `sobrescrever`
/// (evita trocar por acidente um `.canvas` original do Obsidian).
pub fn exportar_canvas(origem: &Path, destino: Option<&Path>, sobrescrever: bool) -> Result<Value, String> {
    if !eh_mapa(origem) {
        return Err("a origem precisa terminar em .map.json".into());
    }
    let destino = match destino {
        Some(d) if eh_canvas(d) => d.to_path_buf(),
        Some(d) => d.with_file_name(format!("{}.canvas", d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
        None => origem.with_file_name(format!("{}.canvas", nome_base(origem))),
    };
    if destino.exists() && !sobrescrever {
        return Err(format!("{} já existe (use sobrescrever: true para substituir o .canvas existente)", destino.display()));
    }
    let mapa = ler(origem)?;
    let mut nos = mapa["nodes"].as_array().cloned().unwrap_or_default();
    for no in nos.iter_mut().filter_map(Value::as_object_mut) {
        // JSON Canvas 1.0 exige coordenadas e dimensões inteiras
        for campo in ["x", "y", "width", "height"] {
            if let Some(n) = no.get(campo).and_then(numero) {
                no.insert(campo.into(), json!(n.round() as i64));
            }
        }
        match no.get("type").and_then(Value::as_str) {
            Some("doc") => {
                let codigo = no.remove("doc").and_then(|d| d.as_str().map(String::from)).unwrap_or_default();
                let rotulo = no.remove("label").and_then(|l| l.as_str().filter(|l| !l.is_empty()).map(String::from));
                no.insert("type".into(), json!("text"));
                no.insert("text".into(), json!(format!("**{}**\n\natelier://doc/{codigo}", rotulo.unwrap_or_else(|| format!("#{codigo}")))));
            }
            // no JSON Canvas 1.0 o nó `file` não tem `label` e o `link` só tem `url`
            Some("file") => {
                no.remove("label");
            }
            Some("link") => {
                no.remove("label");
                no.remove("text");
            }
            // forma solta: no JSON Canvas vira cartão de texto (só o texto, sem forma nem preenchimento)
            Some("shape") => {
                no.insert("type".into(), json!("text"));
                no.remove("shape");
                no.remove("fill");
                no.entry("text").or_insert(json!(""));
            }
            _ => {}
        }
    }
    let mut setas = mapa["edges"].as_array().cloned().unwrap_or_default();
    for seta in setas.iter_mut().filter_map(Value::as_object_mut) {
        for extensao in ["style", "width", "curve"] {
            seta.remove(extensao);
        }
    }
    let existia = destino.exists();
    gravar(&destino, &json!({ "nodes": nos, "edges": setas }))?;
    Ok(json!({ "ok": true, "arquivo": destino, "nos": nos.len(), "setas": setas.len(), "sobrescreveu": existia }))
}

#[cfg(test)]
mod testes {
    use super::*;

    /// Pasta vazia só deste teste (os testes rodam em paralelo).
    fn pasta(nome: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("atelier-mapa-{}-{nome}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn ids(v: &Value, chave: &str) -> Vec<String> {
        v[chave].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn cria_le_e_resume() {
        let dir = pasta("cria");
        let p = dir.join("artefatos").join("historia");
        let nos = vec![
            json!({ "id": "a", "type": "text", "text": "# Cena", "color": 4 }),
            json!({ "id": "g", "type": "group", "label": "Ato 1" }),
            json!({ "type": "file", "file": "insumos/mapa.png", "subpath": "" }),
            json!({ "type": "doc", "doc": "#a3f9c21" }),
            json!({ "type": "link", "url": "https://jsoncanvas.org" }),
        ];
        let r = criar(&p, Some(" Minha história "), Some(nos), Some(vec![json!({ "fromNode": "a", "toNode": "g", "toEnd": "arrow" })]), false).unwrap();
        let p = dir.join("artefatos").join("historia.map.json");
        assert_eq!(r["relativo"], "historia.map.json");
        assert_eq!((r["nos"].clone(), r["grupos"].clone(), r["setas"].clone()), (json!(5), json!(1), json!(1)));
        assert_eq!(r["tipos"], json!({ "text": 1, "group": 1, "file": 1, "doc": 1, "link": 1 }));
        assert_eq!(r["titulo"], "Minha história");

        let v = ler(&p).unwrap();
        assert_eq!((v["atelier"].clone(), v["versao"].clone()), (json!("mapa"), json!(1)));
        let nos = v["nodes"].as_array().unwrap();
        // padrões de tamanho, cor da paleta como texto, doc sem "#", subpath vazio omitido, ids gerados
        assert_eq!((nos[0]["width"].clone(), nos[0]["height"].clone(), nos[0]["color"].clone()), (json!(280), json!(160), json!("4")));
        assert_eq!((nos[1]["width"].clone(), nos[1]["height"].clone()), (json!(480), json!(320)));
        assert!(nos[2].get("subpath").is_none());
        assert_eq!(nos[3]["doc"], "a3f9c21");
        assert!(nos[4]["id"].as_str().unwrap().starts_with("n-"));
        assert!(v["edges"][0]["id"].as_str().unwrap().starts_with("e-"));
        // o arquivo termina com quebra de linha e não deixa temporário para trás
        assert!(std::fs::read_to_string(&p).unwrap().ends_with("}\n"));
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);

        // não sobrescreve sem pedir
        assert!(criar(&p, None, None, None, false).unwrap_err().contains("já existe"));
        let r = criar(&p, None, None, None, true).unwrap();
        assert_eq!(r["nos"], 0);
        // erros de leitura
        std::fs::write(&p, "[1]").unwrap();
        assert!(resumo(&p, None)["erro"].as_str().unwrap().contains("objeto"));
        std::fs::write(&p, r#"{"nodes":[{"id":"a"},{"id":"a"}]}"#).unwrap();
        assert!(ler(&p).unwrap_err().contains("repetido"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extensao_do_mapa() {
        let mapa = |s: &str| com_extensao_mapa(Path::new(s)).to_string_lossy().to_string();
        assert_eq!(mapa("/a/plano"), "/a/plano.map.json");
        assert_eq!(mapa("/a/plano.json"), "/a/plano.map.json");
        assert_eq!(mapa("/a/plano.canvas"), "/a/plano.map.json");
        assert_eq!(mapa("/a/Plano.MAP.JSON"), "/a/Plano.MAP.JSON");
        assert_eq!(mapa("/a/plano.map"), "/a/plano.map.json");
        assert!(eh_mapa(Path::new("x/Y.Map.Json")) && !eh_mapa(Path::new("x.json")));
        assert!(eh_canvas(Path::new("x/Y.CANVAS")) && !eh_canvas(Path::new("x.map.json")));
    }

    #[test]
    fn acha_em_subpastas_pulando_ocultas() {
        let dir = pasta("acha");
        for d in ["artefatos", "a/b/c/d", ".git", "node_modules/x", "a/b/c/d/e"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["raiz.map.json", "artefatos/um.MAP.JSON", "a/b/c/d/quatro.map.json", "a/b/c/d/e/cinco.map.json", ".git/oculto.map.json", "node_modules/x/dep.map.json", "outro.json", "x.checklist.json"] {
            std::fs::write(dir.join(f), "{}").unwrap();
        }
        let achados: Vec<String> = achar(&dir).iter().map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(achados, ["a/b/c/d/quatro.map.json", "artefatos/um.MAP.JSON", "raiz.map.json"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn adiciona_edita_e_remove_no() {
        let dir = pasta("no");
        let p = dir.join("m.map.json");
        criar(&p, None, None, None, false).unwrap();

        let r = adicionar_no(&p, json!({ "id": "a", "type": "text", "text": "um", "x": 10, "y": 20 })).unwrap();
        assert_eq!((r["no"]["x"].clone(), r["no"]["y"].clone()), (json!(10), json!(20)));
        // sem x/y: lugar livre, sem sobrepor (e o id nasce sozinho)
        let b = adicionar_no(&p, json!({ "type": "text", "text": "dois" })).unwrap()["no"].clone();
        let c = adicionar_no(&p, json!({ "type": "doc", "doc": "#abc1234", "label": "Fulano" })).unwrap()["no"].clone();
        assert_eq!(c["doc"], "abc1234");
        let caixas: Vec<_> = ler(&p).unwrap()["nodes"].as_array().unwrap().iter().map(|n| [n["x"].as_f64().unwrap(), n["y"].as_f64().unwrap(), n["width"].as_f64().unwrap(), n["height"].as_f64().unwrap()]).collect();
        for (i, a) in caixas.iter().enumerate() {
            for z in &caixas[i + 1..] {
                assert!(a[0] + a[2] <= z[0] || z[0] + z[2] <= a[0] || a[1] + a[3] <= z[1] || z[1] + z[3] <= a[1], "nós sobrepostos: {a:?} {z:?}");
            }
        }
        // erros de validação
        for ruim in [
            json!({ "type": "outro" }),
            json!({ "text": "sem tipo" }),
            json!({ "id": "a", "type": "text" }),
            json!({ "type": "file" }),
            json!({ "type": "link", "url": "ftp://x" }),
            json!({ "type": "text", "color": "7" }),
            json!({ "type": "text", "width": 0 }),
            json!({ "type": "text", "url": "https://x.com" }),
            json!({ "type": "doc", "doc": "#" }),
        ] {
            assert!(adicionar_no(&p, ruim.clone()).is_err(), "devia recusar {ruim}");
        }

        // patch parcial: muda só o enviado; null limpa o opcional
        let r = editar_no(&p, "a", json!({ "text": "novo", "color": "#abc", "x": 99.5 })).unwrap();
        assert_eq!((r["no"]["text"].clone(), r["no"]["color"].clone(), r["no"]["x"].clone(), r["no"]["y"].clone()), (json!("novo"), json!("#abc"), json!(99.5), json!(20)));
        let r = editar_no(&p, "a", json!({ "color": null })).unwrap();
        assert!(r["no"].get("color").is_none());
        assert_eq!(editar_no(&p, "a", json!({ "text": null })).unwrap()["no"]["text"], "");
        assert!(editar_no(&p, "zz", json!({})).unwrap_err().contains("não há nó"));
        assert!(editar_no(&p, "a", json!({ "type": "group" })).unwrap_err().contains("type"));
        assert!(editar_no(&p, "a", json!({ "label": "x" })).is_err());
        assert!(editar_no(&p, c["id"].as_str().unwrap(), json!({ "doc": null })).is_err());
        assert_eq!(editar_no(&p, c["id"].as_str().unwrap(), json!({ "doc": "#ffff000", "label": null })).unwrap()["no"]["doc"], "ffff000");

        // remover leva as setas ligadas junto
        let bid = b["id"].as_str().unwrap();
        adicionar_seta(&p, json!({ "id": "s1", "fromNode": "a", "toNode": bid })).unwrap();
        adicionar_seta(&p, json!({ "id": "s2", "fromNode": bid, "toNode": "a" })).unwrap();
        adicionar_seta(&p, json!({ "id": "s3", "fromNode": "a", "toNode": c["id"] })).unwrap();
        let r = remover_no(&p, bid).unwrap();
        assert_eq!(r["setas_removidas"], 2);
        let v = ler(&p).unwrap();
        assert_eq!(ids(&v, "edges"), ["s3"]);
        assert_eq!(v["nodes"].as_array().unwrap().len(), 2);
        assert!(remover_no(&p, bid).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn adiciona_edita_e_remove_seta() {
        let dir = pasta("seta");
        let p = dir.join("m.map.json");
        let nos = vec![json!({ "id": "a", "type": "text" }), json!({ "id": "b", "type": "text" }), json!({ "id": "c", "type": "text" })];
        criar(&p, None, Some(nos), None, false).unwrap();

        let completa = json!({ "fromNode": "a", "fromSide": "right", "fromEnd": "none", "toNode": "b", "toSide": "left", "toEnd": "arrow",
            "color": "1", "label": "leva até", "style": "dashed", "width": 2, "curve": "straight" });
        let s = adicionar_seta(&p, completa.clone()).unwrap()["seta"].clone();
        assert!(s["id"].as_str().unwrap().starts_with("e-"));
        assert_eq!((s["style"].clone(), s["width"].clone(), s["curve"].clone()), (json!("dashed"), json!(2), json!("straight")));

        // nó que não existe, e cada validação
        assert!(adicionar_seta(&p, json!({ "fromNode": "a", "toNode": "nada" })).unwrap_err().contains("toNode"));
        assert!(adicionar_seta(&p, json!({ "fromNode": "nada", "toNode": "a" })).unwrap_err().contains("fromNode"));
        assert!(adicionar_seta(&p, json!({ "fromNode": "a" })).is_err());
        for (campo, valor) in [("fromSide", "meio"), ("toSide", "cima"), ("fromEnd", "seta"), ("toEnd", "x"), ("style", "tracejado"), ("curve", "reta"), ("width", "2"), ("color", "9")] {
            let mut ruim = completa.clone();
            ruim[campo] = json!(valor);
            assert!(adicionar_seta(&p, ruim).is_err(), "devia recusar {campo}={valor}");
        }
        for largura in [0.5, 5.0] {
            assert!(adicionar_seta(&p, json!({ "fromNode": "a", "toNode": "b", "width": largura })).is_err());
        }
        assert!(adicionar_seta(&p, json!({ "id": s["id"], "fromNode": "a", "toNode": "b" })).unwrap_err().contains("já existe"));
        assert!(adicionar_seta(&p, json!({ "fromNode": "a", "toNode": "b", "foo": 1 })).unwrap_err().contains("desconhecido"));
        assert_eq!(ler(&p).unwrap()["edges"].as_array().unwrap().len(), 1);

        // patch
        let id = s["id"].as_str().unwrap();
        let r = editar_seta(&p, id, json!({ "label": null, "style": "dotted", "toNode": "c", "width": 4 })).unwrap()["seta"].clone();
        assert!(r.get("label").is_none());
        assert_eq!((r["style"].clone(), r["toNode"].clone(), r["fromSide"].clone(), r["width"].clone()), (json!("dotted"), json!("c"), json!("right"), json!(4)));
        assert!(editar_seta(&p, id, json!({ "toNode": "nada" })).is_err());
        assert!(editar_seta(&p, id, json!({ "toNode": null })).is_err());
        assert!(editar_seta(&p, id, json!({ "curve": "x" })).is_err());
        assert!(editar_seta(&p, "zz", json!({})).unwrap_err().contains("não há seta"));
        // a seta não ficou pela metade depois dos erros
        assert_eq!(ler(&p).unwrap()["edges"][0]["toNode"], "c");

        assert_eq!(remover_seta(&p, id).unwrap()["removida"], id);
        assert!(remover_seta(&p, id).is_err());
        assert!(ler(&p).unwrap()["edges"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preserva_o_que_nao_conhece() {
        let dir = pasta("extras");
        let p = dir.join("m.map.json");
        std::fs::write(
            &p,
            r##"{ "atelier": "mapa", "versao": 1, "futuro": { "a": [1, 2] },
              "nodes": [
                { "id": "a", "type": "text", "x": 1, "y": 2, "width": 3, "height": 4, "text": "t", "styleAttributes": { "border": "dashed" }, "mover": true },
                { "id": "b", "type": "file", "x": 5, "y": 6, "width": 7, "height": 8, "file": "f.png", "extra": 1 }
              ],
              "edges": [ { "id": "e", "fromNode": "a", "toNode": "b", "rotulo_novo": "x", "fromEnd": "arrow" } ] }"##,
        )
        .unwrap();
        editar_no(&p, "a", json!({ "text": "mudou" })).unwrap();
        editar_seta(&p, "e", json!({ "label": "oi" })).unwrap();
        adicionar_no(&p, json!({ "type": "text", "text": "novo" })).unwrap();
        let v = ler(&p).unwrap();
        assert_eq!(v["futuro"], json!({ "a": [1, 2] }));
        assert_eq!((v["nodes"][0]["styleAttributes"].clone(), v["nodes"][0]["mover"].clone(), v["nodes"][0]["text"].clone()), (json!({ "border": "dashed" }), json!(true), json!("mudou")));
        assert_eq!(v["nodes"][1]["extra"], 1);
        assert_eq!((v["edges"][0]["rotulo_novo"].clone(), v["edges"][0]["fromEnd"].clone(), v["edges"][0]["label"].clone()), (json!("x"), json!("arrow"), json!("oi")));
        // a ordem das chaves do arquivo fica (atelier, versao, futuro, nodes, edges)
        let chaves: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(chaves, ["atelier", "versao", "futuro", "nodes", "edges"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn importa_canvas_do_obsidian() {
        let dir = pasta("importa");
        let origem = dir.join("Ideias.canvas");
        std::fs::write(
            &origem,
            r##"{ "nodes": [
                  { "id": "1", "type": "text", "text": "oi", "x": 0, "y": 0, "width": 250, "height": 60, "color": "#ff0000" },
                  { "id": "2", "type": "file", "file": "a.md", "subpath": "#Titulo", "x": 300, "y": 0, "width": 250, "height": 60 },
                  { "id": "3", "type": "group", "label": "G", "x": -50, "y": -50, "width": 700, "height": 300 },
                  { "id": "4", "type": "link", "url": "https://x.com", "x": 0, "y": 100, "width": 250, "height": 60 },
                  { "id": "5", "type": "desconhecido", "x": 0, "y": 0, "width": 1, "height": 1 },
                  { "id": "6", "type": "text", "text": "sem posição" }
                ],
                "edges": [
                  { "id": "e1", "fromNode": "1", "fromSide": "right", "toNode": "2", "toSide": "esquerda", "toEnd": "arrow", "label": "vai" },
                  { "id": "e2", "fromNode": "1", "toNode": "5" }
                ] }"##,
        )
        .unwrap();
        assert!(importar_canvas(&dir.join("x.map.json"), None).is_err());
        let r = importar_canvas(&origem, None).unwrap();
        let destino = dir.join("Ideias.map.json");
        assert_eq!((r["arquivo"].clone(), r["nos"].clone(), r["setas"].clone(), r["ignorados"].clone()), (json!(destino), json!(4), json!(1), json!(3)));
        let v = ler(&destino).unwrap();
        assert_eq!((v["atelier"].clone(), v["titulo"].clone()), (json!("mapa"), json!("Ideias")));
        assert_eq!(v["nodes"][1]["subpath"], "#Titulo");
        // a lado inválido some, o resto da seta fica
        assert!(v["edges"][0].get("toSide").is_none());
        assert_eq!((v["edges"][0]["fromSide"].clone(), v["edges"][0]["label"].clone()), (json!("right"), json!("vai")));
        // nunca sobrescreve
        assert!(importar_canvas(&origem, None).unwrap_err().contains("já existe"));
        let outro = dir.join("sub").join("outro");
        std::fs::create_dir_all(outro.parent().unwrap()).unwrap();
        importar_canvas(&origem, Some(&outro)).unwrap();
        assert!(dir.join("sub").join("outro.map.json").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lote_aplicar_atomico() {
        let dir = pasta("lote");
        let p = dir.join("lote.map.json");
        criar(&p, Some("Lote"), Some(vec![json!({ "id": "base", "type": "text", "text": "x" })]), None, false).unwrap();
        let ops = vec![
            json!({ "acao": "adicionar_no", "no": { "id": "a", "type": "text", "text": "A" } }),
            json!({ "acao": "adicionar_no", "no": { "id": "b", "type": "text", "text": "B" } }),
            json!({ "acao": "adicionar_no", "no": { "id": "c", "type": "text", "text": "C" } }),
            json!({ "acao": "adicionar_seta", "seta": { "id": "s1", "fromNode": "a", "toNode": "b" } }),
            json!({ "acao": "adicionar_seta", "seta": { "id": "s2", "fromNode": "b", "toNode": "c" } }),
            json!({ "acao": "editar_no", "no_id": "a", "no": { "text": "A2" } }),
        ];
        let r = aplicar(&p, ops).unwrap();
        assert_eq!((r["aplicadas"].clone(), r["nos"].clone(), r["setas"].clone()), (json!(6), json!(4), json!(2)));
        assert_eq!(r["resultados"].as_array().unwrap().len(), 6);
        let doc = ler(&p).unwrap();
        assert_eq!(ids(&doc, "nodes"), ["base", "a", "b", "c"]);
        assert_eq!(ids(&doc, "edges"), ["s1", "s2"]);
        assert_eq!(doc["nodes"][1]["text"], "A2");
        // rollback: a última operação falha, nada muda no disco
        let antes = std::fs::read_to_string(&p).unwrap();
        let ops = vec![
            json!({ "acao": "adicionar_no", "no": { "id": "d", "type": "text" } }),
            json!({ "acao": "remover_seta", "seta_id": "s1" }),
            json!({ "acao": "adicionar_seta", "seta": { "fromNode": "d", "toNode": "nao-existe" } }),
        ];
        let e = aplicar(&p, ops).unwrap_err();
        assert!(e.starts_with("operação 3:") && e.contains("nao-existe"), "{e}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), antes);
        assert!(aplicar(&p, vec![json!({ "acao": "x" })]).unwrap_err().starts_with("operação 1:"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exporta_canvas_protege_sobrescrita() {
        let dir = pasta("protege");
        let p = dir.join("plano.map.json");
        criar(&p, None, Some(vec![json!({ "id": "t", "type": "text", "text": "novo" })]), None, false).unwrap();
        let canvas = dir.join("plano.canvas");
        std::fs::write(&canvas, "original do obsidian").unwrap();
        let e = exportar_canvas(&p, None, false).unwrap_err();
        assert!(e.contains("já existe") && e.contains("sobrescrever: true"), "{e}");
        assert_eq!(std::fs::read_to_string(&canvas).unwrap(), "original do obsidian");
        let r = exportar_canvas(&p, None, true).unwrap();
        assert_eq!(r["sobrescreveu"], true);
        assert!(std::fs::read_to_string(&canvas).unwrap().contains("novo"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exporta_canvas_puro() {
        let dir = pasta("exporta");
        let p = dir.join("plano.map.json");
        let nos = vec![
            json!({ "id": "t", "type": "text", "text": "oi", "color": "2" }),
            json!({ "id": "g", "type": "group", "label": "Ato 1" }),
            json!({ "id": "f", "type": "file", "file": "a.png", "subpath": "#x", "label": "Mapa" }),
            json!({ "id": "d", "type": "doc", "doc": "a3f9c21", "label": "Personagem" }),
            json!({ "id": "d2", "type": "doc", "doc": "b000001" }),
            json!({ "id": "l", "type": "link", "url": "https://x.com", "label": "Site", "text": "nota" }),
        ];
        let setas = vec![json!({ "id": "s", "fromNode": "t", "toNode": "d", "toEnd": "arrow", "label": "vai", "style": "dashed", "width": 3, "curve": "curved", "color": "1" })];
        criar(&p, Some("Plano"), Some(nos), Some(setas), false).unwrap();
        let r = exportar_canvas(&p, None, false).unwrap();
        let destino = dir.join("plano.canvas");
        assert_eq!((r["arquivo"].clone(), r["nos"].clone(), r["setas"].clone(), r["sobrescreveu"].clone()), (json!(destino), json!(6), json!(1), json!(false)));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&destino).unwrap()).unwrap();
        assert_eq!(v.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), ["nodes", "edges"]);
        let no = |id: &str| v["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap().clone();
        assert_eq!((no("d")["type"].clone(), no("d")["text"].clone()), (json!("text"), json!("**Personagem**\n\natelier://doc/a3f9c21")));
        assert!(no("d").get("doc").is_none() && no("d").get("label").is_none());
        assert_eq!(no("d2")["text"], "**#b000001**\n\natelier://doc/b000001");
        assert!(no("f").get("label").is_none() && no("l").get("label").is_none() && no("l").get("text").is_none());
        assert_eq!(no("l")["url"], "https://x.com");
        assert_eq!((no("f")["subpath"].clone(), no("g")["label"].clone(), no("t")["color"].clone()), (json!("#x"), json!("Ato 1"), json!("2")));
        let seta = &v["edges"][0];
        for extensao in ["style", "width", "curve"] {
            assert!(seta.get(extensao).is_none());
        }
        assert_eq!((seta["label"].clone(), seta["color"].clone(), seta["toEnd"].clone()), (json!("vai"), json!("1"), json!("arrow")));
        // refazer troca o arquivo e avisa; destino sem .canvas ganha a extensão
        assert_eq!(exportar_canvas(&p, None, true).unwrap()["sobrescreveu"], true);
        assert_eq!(exportar_canvas(&p, Some(&dir.join("fora")), false).unwrap()["arquivo"], json!(dir.join("fora.canvas")));
        assert!(exportar_canvas(&destino, None, true).is_err());
        // o canvas exportado volta como mapa
        let volta = importar_canvas(&destino, Some(&dir.join("volta.map.json"))).unwrap();
        assert_eq!((volta["nos"].clone(), volta["setas"].clone(), volta["ignorados"].clone()), (json!(6), json!(1), json!(0)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_shape_criacao_edicao_e_validacao() {
        let dir = pasta("shape");
        let p = dir.join("f.map.json");
        criar(&p, None, None, None, false).unwrap();
        // padrões
        let n = adicionar_no(&p, json!({ "type": "shape", "id": "a" })).unwrap()["no"].clone();
        assert_eq!((n["shape"].clone(), n["fill"].clone(), n["width"].clone(), n["height"].clone()), (json!("rounded"), json!("soft"), json!(200), json!(100)));
        assert!(n.get("text").is_none());
        let d = adicionar_no(&p, json!({ "type": "shape", "id": "d", "shape": "diamond", "text": "Ok?" })).unwrap()["no"].clone();
        assert_eq!((d["width"].clone(), d["height"].clone(), d["text"].clone()), (json!(160), json!(120), json!("Ok?")));
        let d2 = adicionar_no(&p, json!({ "type": "shape", "id": "d2", "shape": "diamond", "width": 300, "height": 50 })).unwrap()["no"].clone();
        assert_eq!((d2["width"].clone(), d2["height"].clone()), (json!(300), json!(50)));
        // todos os valores
        for (i, f) in FORMAS.iter().enumerate() {
            for (j, p_) in PREENCHIMENTOS.iter().enumerate() {
                let n = adicionar_no(&p, json!({ "type": "shape", "id": format!("s{i}{j}"), "shape": f, "fill": p_ })).unwrap()["no"].clone();
                assert_eq!((n["shape"].clone(), n["fill"].clone()), (json!(f), json!(p_)));
            }
        }
        // inválidos
        assert!(adicionar_no(&p, json!({ "type": "shape", "shape": "triangle" })).is_err());
        assert!(adicionar_no(&p, json!({ "type": "shape", "fill": "gradient" })).is_err());
        assert!(adicionar_no(&p, json!({ "type": "shape", "shape": 3 })).is_err());
        assert!(adicionar_no(&p, json!({ "type": "shape", "label": "x" })).is_err());
        assert!(editar_no(&p, "a", json!({ "shape": "hexagon" })).is_err());
        assert!(editar_no(&p, "a", json!({ "shape": null })).is_err());
        // edição
        let e = editar_no(&p, "a", json!({ "shape": "ellipse", "fill": "solid", "text": "Início", "color": "4" })).unwrap()["no"].clone();
        assert_eq!((e["shape"].clone(), e["fill"].clone(), e["text"].clone()), (json!("ellipse"), json!("solid"), json!("Início")));
        let e = editar_no(&p, "a", json!({ "text": null, "fill": null })).unwrap()["no"].clone();
        assert!(e.get("text").is_none() && e.get("fill").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exporta_shape_como_texto() {
        let dir = pasta("exporta-shape");
        let p = dir.join("f.map.json");
        criar(&p, None, Some(vec![
            json!({ "id": "a", "type": "shape", "shape": "ellipse", "fill": "solid", "text": "Início", "color": "3", "x": 10.6, "y": -4.4, "width": 200.5, "height": 99.4 }),
            json!({ "id": "b", "type": "shape", "shape": "plain" }),
        ]), None, false).unwrap();
        exportar_canvas(&p, None, false).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("f.canvas")).unwrap()).unwrap();
        let a = &v["nodes"][0];
        assert_eq!(a, &json!({ "id": "a", "type": "text", "text": "Início", "color": "3", "x": 11, "y": -4, "width": 201, "height": 99 }));
        let b = &v["nodes"][1];
        assert_eq!((b["type"].clone(), b["text"].clone()), (json!("text"), json!("")));
        assert!(b.get("shape").is_none() && b.get("fill").is_none());
        assert!(b["x"].is_i64() && b["width"].is_i64() && b["height"].is_i64());
        std::fs::remove_dir_all(&dir).ok();
    }
}
