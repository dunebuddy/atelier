//! Histórico local da orquestração. O banco é independente dos workspaces e do sync.

use super::orquestra::CATALOGO;
use chrono::{TimeDelta, Utc};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const TIPOS: [&str; 9] = [
    "correcao",
    "funcionalidade",
    "tela",
    "teste",
    "revisao",
    "pesquisa",
    "documento",
    "edicao",
    "outro",
];

pub(super) fn tipos_de(t: Option<&str>, titulo: &str) -> &'static str {
    let de = |s: &str| match s.trim().to_lowercase().as_str() {
        "correcao" | "correção" | "corrigir" | "bug" | "fix" | "ajustar-bug" => "correcao",
        "funcionalidade" | "feature" | "implementar" => "funcionalidade",
        "tela" | "ui" | "interface" => "tela",
        "teste" | "testes" | "testar" | "test" => "teste",
        "revisao" | "revisão" | "revisar" | "review" => "revisao",
        "pesquisa" | "pesquisar" | "research" | "investigar" => "pesquisa",
        "documento" | "documentacao" | "documentação" | "documentar" | "docs" => "documento",
        "edicao" | "edição" | "editar" | "edit" => "edicao",
        _ => "outro",
    };
    t.map(de).unwrap_or_else(|| {
        titulo
            .split(|c: char| !c.is_alphanumeric())
            .find(|s| !s.is_empty())
            .map(de)
            .unwrap_or("outro")
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Modelo {
    pub id: &'static str,
    pub provedor: &'static str,
    pub agente: &'static str,
    pub nome: &'static str,
    pub gasto: u64,
    pub desligado: bool,
    preco: &'static Value,
}

pub(super) fn modelos() -> impl Iterator<Item = Modelo> {
    CATALOGO["provedores"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|p| {
            p["modelos"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |m| {
                    Some(Modelo {
                        id: m["id"].as_str()?,
                        provedor: p["id"].as_str()?,
                        agente: p["agente"].as_str()?,
                        nome: m["nome"].as_str()?,
                        gasto: m["gasto"].as_u64()?,
                        desligado: !m["desligado"].is_null(),
                        preco: &m["preco_api"],
                    })
                })
        })
}

pub fn calcular_custo_equiv_usd(
    modelo_id: &str,
    entrada: Option<u64>,
    saida: Option<u64>,
    cache_leitura: Option<u64>,
    cache_escrita: Option<u64>,
) -> Option<f64> {
    let preco = modelos().find(|m| m.id == modelo_id)?.preco;
    let custo = entrada? as f64 * preco["entrada"].as_f64()?
        + saida? as f64 * preco["saida"].as_f64()?
        + cache_leitura.unwrap_or_default() as f64 * preco["cache_leitura"].as_f64()?
        + cache_escrita.unwrap_or_default() as f64 * preco["cache_escrita"].as_f64()?;
    Some(custo / 1_000_000.0)
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Uso {
    pub entrada: Option<u64>,
    pub saida: Option<u64>,
    pub cache_leitura: Option<u64>,
    pub cache_escrita: Option<u64>,
    pub total: Option<u64>,
    pub custo_usd: Option<f64>,
}

impl Uso {
    pub fn ler(v: &Value) -> Self {
        // ACP, extensões dos adaptadores e os envelopes nativos dos provedores.
        let blocos = [
            &v["usage"],
            &v["usageMetadata"],
            &v["_meta"]["usage"],
            &v["_meta"],
            v,
        ];
        let token = |nomes: &[&str]| {
            blocos
                .iter()
                .find_map(|b| nomes.iter().find_map(|n| b[*n].as_u64()))
        };
        let cache_leitura = token(&[
            "cachedReadTokens",
            "cache_read_input_tokens",
            "cachedInputTokens",
            "cached_input_tokens",
            "cachedContentTokenCount",
        ])
        .or_else(|| {
            blocos.iter().find_map(|b| {
                b["input_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| b["prompt_tokens_details"]["cached_tokens"].as_u64())
            })
        });
        let cache_escrita = token(&[
            "cachedWriteTokens",
            "cache_creation_input_tokens",
            "cacheWriteTokens",
            "cacheWriteInputTokens",
        ]);
        let entrada = token(&[
            "inputTokens",
            "input_tokens",
            "promptTokens",
            "prompt_tokens",
            "promptTokenCount",
        ]);
        let saida = token(&[
            "outputTokens",
            "output_tokens",
            "completionTokens",
            "completion_tokens",
        ])
        .or_else(|| token(&["candidatesTokenCount"]))
        .map(|n| {
            n.saturating_add(token(&["thoughtTokens", "thoughtsTokenCount"]).unwrap_or_default())
        });
        let total = token(&["totalTokens", "total_tokens", "totalTokenCount"]);
        let cache = cache_leitura
            .unwrap_or_default()
            .saturating_add(cache_escrita.unwrap_or_default());
        let entrada = entrada.map(|n| {
            let total_inclusivo = saida
                .zip(total)
                .is_some_and(|(s, t)| n.saturating_add(s) == t);
            let formato_nativo_inclusivo = token(&[
                "promptTokens",
                "prompt_tokens",
                "promptTokenCount",
                "cachedInputTokens",
                "cached_input_tokens",
            ])
            .is_some()
                || blocos.iter().any(|b| b["input_tokens_details"].is_object());
            // ACP informa a entrada líquida. Nos formatos nativos de Codex e Gemini,
            // o cache pode vir incluído na entrada e deve ser tarifado separadamente.
            if formato_nativo_inclusivo || total_inclusivo {
                n.saturating_sub(cache)
            } else {
                n
            }
        });
        let custo_usd = blocos.iter().find_map(|b| {
            let c = &b["cost"];
            b["totalCostUsd"]
                .as_f64()
                .or_else(|| b["total_cost_usd"].as_f64())
                .or_else(|| {
                    if c["currency"]
                        .as_str()
                        .is_some_and(|m| m.eq_ignore_ascii_case("usd"))
                    {
                        c["amount"].as_f64()
                    } else {
                        c.as_f64()
                    }
                })
                .filter(|n| n.is_finite() && *n >= 0.0)
        });
        Self {
            entrada,
            saida,
            cache_leitura,
            cache_escrita,
            total,
            custo_usd,
        }
    }

    /// Atualizações e resposta final podem repetir o mesmo acumulado do turno.
    pub fn atualizar(&mut self, novo: Self) {
        self.entrada = novo.entrada.or(self.entrada);
        self.saida = novo.saida.or(self.saida);
        self.cache_leitura = novo.cache_leitura.or(self.cache_leitura);
        self.cache_escrita = novo.cache_escrita.or(self.cache_escrita);
        self.total = novo.total.or(self.total);
        self.custo_usd = novo.custo_usd.or(self.custo_usd);
    }

    fn custo(&self, modelo: &str) -> Option<f64> {
        calcular_custo_equiv_usd(
            modelo,
            self.entrada,
            self.saida,
            self.cache_leitura,
            self.cache_escrita,
        )
        .or(self.custo_usd)
    }
}

#[cfg(not(test))]
pub(crate) fn caminho() -> PathBuf {
    crate::workspace::pasta_atelier()
        .join("telemetria")
        .join("orquestracao.db")
}

#[cfg(test)]
pub(crate) fn caminho() -> PathBuf {
    static PASTA: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        std::env::temp_dir().join(format!("atelier-test-orq-{}", uuid::Uuid::new_v4()))
    });
    PASTA.join("orquestracao.db")
}

pub(crate) fn abrir() -> crate::db::Res<Connection> {
    abrir_em(&caminho())
}

pub(crate) fn abrir_em(caminho: &Path) -> crate::db::Res<Connection> {
    if caminho != Path::new(":memory:")
        && let Some(pasta) = caminho.parent().filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(pasta).map_err(|e| crate::db::Erro::Invalido(e.to_string()))?;
    }
    let conn = Connection::open(caminho)?;
    conn.busy_timeout(Duration::from_millis(2000))?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    if conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? == 0 {
        conn.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS tarefas_medidas (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace TEXT NOT NULL, workspace_caminho TEXT NOT NULL,
                conversa_pai INTEGER NOT NULL, tarefa_id INTEGER NOT NULL,
                titulo TEXT NOT NULL, tipo TEXT NOT NULL, modelo TEXT NOT NULL, provedor TEXT NOT NULL,
                esforco TEXT, estado TEXT NOT NULL, voltas INTEGER NOT NULL DEFAULT 1,
                escalonada_de INTEGER, duracao_ms INTEGER, tokens_entrada INTEGER, tokens_saida INTEGER,
                tokens_cache_leitura INTEGER, tokens_cache_escrita INTEGER, custo_equiv_usd REAL, tokens_total INTEGER,
                cota_antes_pct REAL, cota_depois_pct REAL, cota_delta_pct REAL,
                aceita_primeira INTEGER, aceita_orquestrador INTEGER,
                testes TEXT, nota_orquestrador INTEGER, motivo_orquestrador TEXT,
                nota_paulo INTEGER, motivo_paulo TEXT, voltou_depois INTEGER NOT NULL DEFAULT 0,
                motivo_retorno TEXT, criada_em TEXT NOT NULL, concluida_em TEXT,
                UNIQUE(workspace_caminho, tarefa_id)
             );
             CREATE INDEX IF NOT EXISTS medicoes_equipe ON tarefas_medidas(workspace_caminho, conversa_pai);
             CREATE TABLE IF NOT EXISTS sugestoes_dispensadas (
                id TEXT PRIMARY KEY, amostra_dispensada INTEGER NOT NULL, dispensada_em TEXT NOT NULL
             );
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    Ok(conn)
}

fn agora() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ModoDespacho {
    Novo,
    Continuacao,
    AcrescimoNaFila,
}

pub(super) struct Despacho<'a> {
    pub workspace: &'a str,
    pub caminho: &'a str,
    pub pai: i64,
    pub tarefa: i64,
    pub titulo: &'a str,
    pub tipo: Option<&'a str>,
    pub modelo: &'a str,
    pub provedor: &'a str,
    pub esforco: Option<&'a str>,
    pub escalonada_de: Option<i64>,
    pub cota: Option<f64>,
    pub modo: ModoDespacho,
}

pub(super) fn registrar(conn: &mut Connection, d: Despacho<'_>) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let tipo = tipos_de(d.tipo, d.titulo);
    if d.modo == ModoDespacho::AcrescimoNaFila
        && tx.execute(
            "UPDATE tarefas_medidas SET titulo = ?4, tipo = coalesce(?5, tipo)
             WHERE workspace_caminho = ?1 AND tarefa_id = ?2 AND conversa_pai = ?3",
            params![d.caminho, d.tarefa, d.pai, d.titulo, d.tipo.map(|_| tipo)],
        )? != 0
    {
        return tx.commit();
    }
    let anterior = if d.modo != ModoDespacho::Novo {
        None
    } else {
        // IDs da tarefa têm prioridade. IDs da medição são aceitos quando não há tarefa com esse número.
        let mut q = tx.prepare(
            "SELECT id, tarefa_id, modelo, titulo,
                    estado <> 'rodando' AND (estado IN ('falhou','parada','interrompida') OR coalesce(aceita_orquestrador = 0, 0) OR voltou_depois)
             FROM tarefas_medidas
             WHERE workspace_caminho = ?1 AND conversa_pai = ?2 AND tarefa_id <> ?3
               AND (?4 IS NULL OR tarefa_id = ?4 OR id = ?4)
             ORDER BY id DESC",
        )?;
        let l = q
            .query_map(params![d.caminho, d.pai, d.tarefa, d.escalonada_de], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let gasto = modelos().find(|m| m.id == d.modelo).map_or(0, |m| m.gasto);
        let mais_barato = |m: &str| modelos().any(|x| x.id == m && x.gasto < gasto);
        if let Some(id) = d.escalonada_de {
            match l
                .iter()
                .find(|t| t.1 == id)
                .or_else(|| l.iter().find(|t| t.0 == id))
            {
                Some(t) => mais_barato(&t.2).then_some(t.1),
                // O orquestrador pode escalar uma tarefa de antes da medição local.
                None => Some(id),
            }
        } else {
            let titulo = d.titulo.trim().to_lowercase();
            l.iter()
                .find(|t| t.3.trim().to_lowercase() == titulo)
                .filter(|t| t.4 && mais_barato(&t.2))
                .map(|t| t.1)
        }
    };
    if d.modo == ModoDespacho::Novo {
        let antiga = tx
            .query_row(
                "UPDATE tarefas_medidas SET tarefa_id = -id
             WHERE workspace_caminho = ?1 AND tarefa_id = ?2 RETURNING id, conversa_pai",
                params![d.caminho, d.tarefa],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        if let Some((id, pai)) = antiga {
            tx.execute(
                "UPDATE tarefas_medidas SET escalonada_de = ?4
                 WHERE workspace_caminho = ?1 AND conversa_pai = ?2 AND escalonada_de = ?3 AND id > ?5",
                params![d.caminho, pai, d.tarefa, -id, id],
            )?;
        }
    }
    let continuacao = d.modo == ModoDespacho::Continuacao;
    tx.execute(
        "INSERT INTO tarefas_medidas
         (workspace, workspace_caminho, conversa_pai, tarefa_id, titulo, tipo, modelo, provedor,
          esforco, escalonada_de, cota_antes_pct, estado, voltas, criada_em)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'rodando',?12,?13)
         ON CONFLICT(workspace_caminho,tarefa_id) DO UPDATE SET
          titulo = excluded.titulo, tipo = CASE WHEN ?14 THEN excluded.tipo ELSE tarefas_medidas.tipo END,
          voltas = tarefas_medidas.voltas + 1, estado = 'rodando', concluida_em = NULL,
          cota_depois_pct = NULL, cota_delta_pct = NULL,
          aceita_primeira = CASE WHEN aceita_primeira IS NOT NULL THEN 0 END
         WHERE tarefas_medidas.conversa_pai = excluded.conversa_pai AND ?15",
        params![d.workspace,d.caminho,d.pai,d.tarefa,d.titulo,tipo,d.modelo,d.provedor,
            d.esforco,anterior,d.cota,if continuacao { 2 } else { 1 },agora(),d.tipo.is_some(),continuacao],
    )?;
    if let Some(id) = anterior {
        tx.execute(
            "UPDATE tarefas_medidas SET aceita_primeira = 0
             WHERE workspace_caminho = ?1 AND conversa_pai = ?2 AND tarefa_id = ?3 AND aceita_primeira IS NOT NULL",
            params![d.caminho, d.pai, id],
        )?;
    }
    tx.commit()
}

pub(super) fn somar_turno(
    conn: &Connection,
    caminho: &str,
    tarefa: i64,
    modelo: &str,
    duracao: Option<Duration>,
    uso: Uso,
) -> rusqlite::Result<()> {
    let duracao_ms = duracao.map(|d| d.as_millis().min(i64::MAX as u128) as i64);
    conn.execute(
        "UPDATE tarefas_medidas SET
          duracao_ms = coalesce(duracao_ms + ?3, duracao_ms, ?3),
          tokens_entrada = coalesce(tokens_entrada + ?4, tokens_entrada, ?4),
          tokens_saida = coalesce(tokens_saida + ?5, tokens_saida, ?5),
          tokens_cache_leitura = coalesce(tokens_cache_leitura + ?6, tokens_cache_leitura, ?6),
          tokens_cache_escrita = coalesce(tokens_cache_escrita + ?7, tokens_cache_escrita, ?7),
          custo_equiv_usd = coalesce(custo_equiv_usd + ?8, custo_equiv_usd, ?8),
          tokens_total = coalesce(tokens_total + ?9, tokens_total, ?9)
         WHERE workspace_caminho = ?1 AND tarefa_id = ?2",
        params![
            caminho,
            tarefa,
            duracao_ms,
            uso.entrada,
            uso.saida,
            uso.cache_leitura,
            uso.cache_escrita,
            uso.custo(modelo),
            uso.total
        ],
    )?;
    Ok(())
}

pub(super) fn concluir(
    conn: &Connection,
    caminho: &str,
    tarefa: i64,
    estado: &str,
    esforco: Option<&str>,
    cota: Option<f64>,
    ainda_vale: impl FnOnce() -> bool,
) -> rusqlite::Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if !ainda_vale() {
        return Ok(());
    }
    let id = tx
        .query_row(
            "UPDATE tarefas_medidas SET estado = ?3, esforco = coalesce(?4, esforco),
          cota_depois_pct = ?5,
          cota_delta_pct = CASE WHEN cota_antes_pct >= ?5 THEN cota_antes_pct - ?5 END,
          concluida_em = ?6
         WHERE workspace_caminho = ?1 AND tarefa_id = ?2 AND estado = 'rodando' RETURNING id",
            params![caminho, tarefa, estado, esforco, cota, agora()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = id {
        atualizar_primeira(&tx, id)?;
    }
    tx.commit()
}

pub(crate) fn nota_valida(nota: &Value) -> Result<i64, &'static str> {
    nota.as_i64()
        .filter(|n| (1..=5).contains(n))
        .ok_or("a nota deve ser um inteiro de 1 a 5")
}

pub(super) fn avaliar_tarefa(
    conn: &mut Connection,
    caminho: &str,
    pai: i64,
    a: &Value,
) -> Result<i64, String> {
    let tarefa = a["tarefa_id"]
        .as_i64()
        .ok_or("informe `tarefa_id` inteiro")?;
    let nota = nota_valida(&a["nota"])?;
    let aceita = a["aceita"]
        .as_bool()
        .ok_or("informe `aceita` como true ou false")?;
    let motivo = a["motivo"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("informe `motivo`")?;
    let testes = match a["testes"].as_str() {
        Some(s @ ("passou" | "falhou" | "nao_rodou")) => Some(s),
        None if a["testes"].is_null() => None,
        _ => return Err("testes deve ser passou, falhou ou nao_rodou".into()),
    };
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let id = tx
        .query_row(
            "UPDATE tarefas_medidas SET nota_orquestrador = ?4, motivo_orquestrador = ?5,
          aceita_orquestrador = ?6, testes = coalesce(?7, testes),
          voltou_depois = CASE WHEN ?8 THEN 1 ELSE voltou_depois END,
          motivo_retorno = coalesce(?9, motivo_retorno)
         WHERE workspace_caminho = ?1 AND conversa_pai = ?2 AND tarefa_id = ?3 RETURNING id",
            params![
                caminho,
                pai,
                tarefa,
                nota,
                motivo,
                aceita,
                testes,
                a["voltou_depois"].as_bool(),
                a["motivo_retorno"].as_str()
            ],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("medição da tarefa não encontrada nesta conversa")?;
    atualizar_primeira(&tx, id).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(tarefa)
}

fn atualizar_primeira(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tarefas_medidas AS t SET aceita_primeira = CASE
          WHEN voltou_depois THEN 0
          ELSE min(
            coalesce(aceita_orquestrador, CASE WHEN estado = 'pronta' AND nota_paulo IS NOT NULL
              THEN CASE WHEN nota_paulo >= 4 THEN 1 ELSE 0 END END),
            CASE WHEN estado <> 'falhou' AND voltas = 1 AND escalonada_de IS NULL AND NOT EXISTS (
            SELECT 1 FROM tarefas_medidas f WHERE f.workspace_caminho = t.workspace_caminho
              AND f.conversa_pai = t.conversa_pai AND f.escalonada_de = t.tarefa_id
            ) THEN 1 ELSE 0 END)
          END
         WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

pub(crate) fn avaliar_paulo(
    conn: &mut Connection,
    id: i64,
    workspace: Option<&str>,
    a: &Value,
) -> crate::db::Res<Option<Registro>> {
    let invalido = |campo: &str| crate::db::Erro::Invalido(format!("valor inválido em {campo}"));
    if let Some(n) = a.get("nota_paulo").filter(|n| !n.is_null()) {
        nota_valida(n).map_err(|e| crate::db::Erro::Invalido(e.into()))?;
    }
    for campo in ["motivo_paulo", "motivo_retorno"] {
        if a.get(campo).is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err(invalido(campo));
        }
    }
    if a.get("voltou_depois").is_some_and(|v| !v.is_boolean()) {
        return Err(invalido("voltou_depois"));
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let alvo = tx
        .query_row(
            "UPDATE tarefas_medidas SET
          nota_paulo = CASE WHEN ?2 THEN ?3 ELSE nota_paulo END,
          motivo_paulo = CASE WHEN ?4 THEN ?5 ELSE motivo_paulo END,
          voltou_depois = coalesce(?6, voltou_depois),
          motivo_retorno = CASE WHEN ?7 THEN ?8 ELSE motivo_retorno END
         WHERE (?9 IS NOT NULL AND workspace_caminho = ?9 AND tarefa_id = ?1)
            OR (?9 IS NULL AND id = ?1)
         RETURNING id, workspace_caminho, conversa_pai",
            params![
                id,
                a.get("nota_paulo").is_some(),
                a["nota_paulo"].as_i64(),
                a.get("motivo_paulo").is_some(),
                a["motivo_paulo"].as_str(),
                a["voltou_depois"].as_bool(),
                a.get("motivo_retorno").is_some(),
                a["motivo_retorno"].as_str(),
                workspace
            ],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    let resultado = if let Some((medicao, caminho, pai)) = alvo {
        atualizar_primeira(&tx, medicao)?;
        carregar(&tx, Some((&caminho, pai)))?
            .into_iter()
            .find(|t| match workspace {
                Some(w) => t.caminho == w && t.tarefa_id == id,
                None => t.id == id,
            })
    } else {
        None
    };
    tx.commit()?;
    Ok(resultado)
}

pub(crate) fn dispensar(conn: &Connection, id: &str, amostra: u64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO sugestoes_dispensadas VALUES (?1,?2,?3)
         ON CONFLICT(id) DO UPDATE SET amostra_dispensada = max(amostra_dispensada, excluded.amostra_dispensada),
                                     dispensada_em = excluded.dispensada_em",
        params![id,amostra,agora()],
    )?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Registro {
    id: i64,
    tarefa_id: i64,
    workspace: String,
    #[serde(skip)]
    pub(crate) caminho: String,
    #[serde(skip)]
    pub(crate) pai: i64,
    titulo: String,
    tipo: String,
    modelo: String,
    provedor: String,
    nome_modelo: String,
    esforco: Option<String>,
    estado: String,
    voltas: u64,
    escalonada_de: Option<i64>,
    escalonada_para: Option<i64>,
    duracao_seg: Option<f64>,
    tokens_entrada: Option<u64>,
    tokens_saida: Option<u64>,
    tokens_cache_leitura: Option<u64>,
    tokens_cache_escrita: Option<u64>,
    custo_equiv_usd: Option<f64>,
    custo_cadeia_usd: Option<f64>,
    cota_delta_pct: Option<f64>,
    aceita_primeira: Option<bool>,
    testes: Option<String>,
    nota_orquestrador: Option<i64>,
    motivo_orquestrador: Option<String>,
    nota_paulo: Option<i64>,
    motivo_paulo: Option<String>,
    voltou_depois: bool,
    motivo_retorno: Option<String>,
    criada_em: String,
    concluida_em: Option<String>,
}

impl Registro {
    fn tem_tokens(&self) -> bool {
        self.tokens_entrada.is_some()
            || self.tokens_saida.is_some()
            || self.tokens_cache_leitura.is_some()
            || self.tokens_cache_escrita.is_some()
    }

    fn primeira(&self) -> bool {
        self.aceita_primeira == Some(true)
            && self.estado != "falhou"
            && self.voltas == 1
            && !self.voltou_depois
            && self.escalonada_de.is_none()
            && self.escalonada_para.is_none()
    }

    fn avaliada(&self) -> bool {
        self.nota_paulo.is_some()
            || self.nota_orquestrador.is_some()
            || self.aceita_primeira.is_some()
    }

    fn desfecho(&self) -> bool {
        self.aceita_primeira.is_some()
            || self.estado == "falhou"
            || self.voltas > 1
            || self.escalonada_de.is_some()
            || self.escalonada_para.is_some()
            || self.voltou_depois
    }
}

fn carregar(conn: &Connection, conversa: Option<(&str, i64)>) -> rusqlite::Result<Vec<Registro>> {
    let mut st = conn.prepare(
        "SELECT id, tarefa_id, workspace, workspace_caminho, conversa_pai, titulo, tipo, modelo, provedor,
         esforco, estado, voltas, escalonada_de, duracao_ms / 1000.0, tokens_entrada, tokens_saida,
         tokens_cache_leitura, tokens_cache_escrita, custo_equiv_usd, cota_delta_pct, aceita_primeira,
         testes, nota_orquestrador, motivo_orquestrador, nota_paulo, motivo_paulo, voltou_depois,
         motivo_retorno, criada_em, concluida_em FROM tarefas_medidas
         WHERE ?1 IS NULL OR (workspace_caminho = ?1 AND conversa_pai = ?2) ORDER BY id",
    )?;
    let mut registros = st
        .query_map(
            params![conversa.map(|(w, _)| w), conversa.map(|(_, p)| p)],
            |r| {
                let modelo: String = r.get(7)?;
                let nome_modelo = modelos()
                    .find(|m| m.id == modelo)
                    .map(|m| m.nome)
                    .unwrap_or(&modelo)
                    .to_owned();
                Ok(Registro {
                    id: r.get(0)?,
                    tarefa_id: r.get(1)?,
                    workspace: r.get(2)?,
                    caminho: r.get(3)?,
                    pai: r.get(4)?,
                    titulo: r.get(5)?,
                    tipo: r.get(6)?,
                    modelo,
                    provedor: r.get(8)?,
                    nome_modelo,
                    esforco: r.get(9)?,
                    estado: r.get(10)?,
                    voltas: r.get(11)?,
                    escalonada_de: r.get(12)?,
                    escalonada_para: None,
                    duracao_seg: r.get(13)?,
                    tokens_entrada: r.get(14)?,
                    tokens_saida: r.get(15)?,
                    tokens_cache_leitura: r.get(16)?,
                    tokens_cache_escrita: r.get(17)?,
                    custo_equiv_usd: r.get(18)?,
                    custo_cadeia_usd: r.get(18)?,
                    cota_delta_pct: r.get(19)?,
                    aceita_primeira: r.get(20)?,
                    testes: r.get(21)?,
                    nota_orquestrador: r.get(22)?,
                    motivo_orquestrador: r.get(23)?,
                    nota_paulo: r.get(24)?,
                    motivo_paulo: r.get(25)?,
                    voltou_depois: r.get(26)?,
                    motivo_retorno: r.get(27)?,
                    criada_em: r.get(28)?,
                    concluida_em: r.get(29)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let por_tarefa: HashMap<_, _> = registros
        .iter()
        .enumerate()
        .map(|(i, t)| ((t.caminho.clone(), t.pai, t.tarefa_id), i))
        .collect();
    // O despacho só pode apontar para um registro anterior do mesmo workspace e conversa.
    for i in (0..registros.len()).rev() {
        let t = &registros[i];
        if let Some(pai) = t
            .escalonada_de
            .and_then(|de| por_tarefa.get(&(t.caminho.clone(), t.pai, de)).copied())
            .filter(|pai| *pai < i)
        {
            let (tarefa, custo) = (t.tarefa_id, t.custo_cadeia_usd);
            let p = &mut registros[pai];
            p.escalonada_para = Some(tarefa);
            p.custo_cadeia_usd = p.custo_cadeia_usd.zip(custo).map(|(a, b)| a + b);
        }
    }
    Ok(registros)
}

/// Uma consulta para as tarefas do card. Abre em somente leitura e sem esperar por locks.
pub(super) fn equipe(
    caminho: &Path,
    caminho_workspace: &str,
    pai: i64,
) -> rusqlite::Result<HashMap<i64, Value>> {
    let conn = Connection::open_with_flags(caminho, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::ZERO)?;
    let mut st = conn.prepare(
        "SELECT tarefa_id, tipo, tokens_entrada, tokens_saida, tokens_cache_leitura, tokens_cache_escrita,
                custo_equiv_usd, nota_orquestrador, nota_paulo, voltou_depois
         FROM tarefas_medidas WHERE workspace_caminho = ?1 AND conversa_pai = ?2",
    )?;
    st.query_map(params![caminho_workspace,pai], |r| Ok((r.get(0)?, json!({
        "tipo":r.get::<_, String>(1)?,
        "tokens_entrada":r.get::<_, Option<u64>>(2)?, "tokens_saida":r.get::<_, Option<u64>>(3)?,
        "tokens_cache_leitura":r.get::<_, Option<u64>>(4)?, "tokens_cache_escrita":r.get::<_, Option<u64>>(5)?,
        "custo_equiv_usd":r.get::<_, Option<f64>>(6)?,
        "nota_orquestrador":r.get::<_, Option<i64>>(7)?, "nota_paulo":r.get::<_, Option<i64>>(8)?,
        "voltou_depois":r.get::<_, bool>(9)?,
    }))))?.collect()
}

fn media(ns: impl Iterator<Item = f64>) -> Option<f64> {
    let (soma, n) = ns.fold((0.0, 0), |(soma, n), x| (soma + x, n + 1));
    (n > 0).then(|| soma / f64::from(n))
}

fn mediana(mut valores: Vec<f64>) -> Option<f64> {
    let i = valores.len() / 2;
    valores.sort_by(f64::total_cmp);
    let meio = *valores.get(i)?;
    Some(if valores.len() % 2 == 0 {
        (meio + valores[i - 1]) / 2.0
    } else {
        meio
    })
}

fn taxa(tarefas: &[&Registro]) -> Option<f64> {
    media(
        tarefas
            .iter()
            .filter(|t| t.desfecho())
            .map(|t| if t.primeira() { 100.0 } else { 0.0 }),
    )
}

#[derive(Serialize)]
pub(super) struct Celula<'a> {
    pub modelo: &'a str,
    provedor: &'a str,
    nome_modelo: &'a str,
    gasto: u64,
    pub tipo: &'a str,
    esforco_comum: Option<&'a str>,
    pub tarefas: usize,
    avaliadas: usize,
    pub desfechos: usize,
    aceitas_primeira: usize,
    pub taxa_primeira_pct: Option<f64>,
    escalonadas: usize,
    retornos_depois: usize,
    voltas_medias: Option<f64>,
    pub tempo_mediano_seg: Option<f64>,
    pub nota_media: Option<f64>,
    #[serde(skip)]
    notas: usize,
    pub custo_equiv_medio_usd: Option<f64>,
    pub custo_efetivo_medio_usd: Option<f64>,
    pub tarefas_com_tokens: usize,
    cota_delta_medio_pct: Option<f64>,
    tokens_entrada_medio: Option<f64>,
    tokens_saida_medio: Option<f64>,
    tokens_cache_medio: Option<f64>,
}

impl<'a> Celula<'a> {
    fn de(tarefas: &[&'a Registro]) -> Self {
        let t = tarefas[0];
        let n = tarefas.len();
        let mut esforcos = BTreeMap::new();
        for e in tarefas.iter().filter_map(|t| t.esforco.as_deref()) {
            *esforcos.entry(e).or_insert(0) += 1;
        }
        Self {
            modelo: &t.modelo,
            provedor: &t.provedor,
            nome_modelo: &t.nome_modelo,
            tipo: &t.tipo,
            gasto: modelos().find(|m| m.id == t.modelo).map_or(0, |m| m.gasto),
            esforco_comum: esforcos.into_iter().max_by_key(|(_, n)| *n).map(|(e, _)| e),
            tarefas: n,
            avaliadas: tarefas.iter().filter(|t| t.avaliada()).count(),
            desfechos: tarefas.iter().filter(|t| t.desfecho()).count(),
            aceitas_primeira: tarefas.iter().filter(|t| t.primeira()).count(),
            taxa_primeira_pct: taxa(tarefas),
            escalonadas: tarefas
                .iter()
                .filter(|t| t.escalonada_para.is_some())
                .count(),
            retornos_depois: tarefas.iter().filter(|t| t.voltou_depois).count(),
            voltas_medias: media(tarefas.iter().map(|t| t.voltas as f64)),
            tempo_mediano_seg: mediana(tarefas.iter().filter_map(|t| t.duracao_seg).collect()),
            nota_media: media(
                tarefas
                    .iter()
                    .filter_map(|t| t.nota_paulo.or(t.nota_orquestrador))
                    .map(|n| n as f64),
            ),
            notas: tarefas
                .iter()
                .filter(|t| t.nota_paulo.or(t.nota_orquestrador).is_some())
                .count(),
            custo_equiv_medio_usd: media(tarefas.iter().filter_map(|t| t.custo_equiv_usd)),
            custo_efetivo_medio_usd: media(tarefas.iter().filter_map(|t| t.custo_cadeia_usd)),
            tarefas_com_tokens: tarefas.iter().filter(|t| t.tem_tokens()).count(),
            cota_delta_medio_pct: media(tarefas.iter().filter_map(|t| t.cota_delta_pct)),
            tokens_entrada_medio: media(
                tarefas
                    .iter()
                    .filter_map(|t| t.tokens_entrada)
                    .map(|n| n as f64),
            ),
            tokens_saida_medio: media(
                tarefas
                    .iter()
                    .filter_map(|t| t.tokens_saida)
                    .map(|n| n as f64),
            ),
            tokens_cache_medio: media(tarefas.iter().filter_map(|t| {
                match (t.tokens_cache_leitura, t.tokens_cache_escrita) {
                    (None, None) => None,
                    (l, e) => Some(l.unwrap_or_default() as f64 + e.unwrap_or_default() as f64),
                }
            })),
        }
    }
}

fn matriz<'a>(tarefas: &[&'a Registro]) -> Vec<Celula<'a>> {
    let mut grupos: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for &t in tarefas {
        grupos.entry((&t.modelo, &t.tipo)).or_default().push(t);
    }
    grupos.values().map(|l| Celula::de(l)).collect()
}

fn sugestoes(
    conn: &Connection,
    m: &[Celula<'_>],
    liberados: &[Modelo],
) -> rusqlite::Result<Vec<Value>> {
    let mut st = conn.prepare("SELECT id, amostra_dispensada FROM sugestoes_dispensadas")?;
    let dispensadas = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut l = Vec::new();
    for c in m {
        let subir = (c.tarefas >= 4
            && ((c.desfechos >= 4 && c.taxa_primeira_pct.is_some_and(|p| p < 60.0))
                || (c.notas >= 4 && c.nota_media.is_some_and(|n| n < 3.5))
                || c.retornos_depois >= 2))
            .then(|| {
                liberados
                    .iter()
                    .filter(|x| x.gasto > c.gasto)
                    .min_by_key(|x| (x.provedor != c.provedor, x.gasto, x.id))
            })
            .flatten();
        let baixar = (subir.is_none() && c.gasto >= 2 && c.tarefas >= 5)
            .then(|| {
                m.iter()
                    .filter(|b| {
                        b.tipo == c.tipo
                            && b.gasto < c.gasto
                            && b.desfechos >= 4
                            && b.notas >= 4
                            && b.retornos_depois == 0
                            && b.taxa_primeira_pct.is_some_and(|p| p >= 80.0)
                            && b.nota_media.is_some_and(|n| n >= 4.0)
                    })
                    .filter_map(|b| liberados.iter().find(|x| x.id == b.modelo))
                    .min_by_key(|x| (x.gasto, x.id))
            })
            .flatten();
        for (acao, alvo) in [("subir", subir), ("baixar", baixar)] {
            let Some(alvo) = alvo else { continue };
            let id = format!("{acao}:{}:{}", c.modelo, c.tipo);
            if dispensadas
                .get(&id)
                .is_some_and(|n| c.tarefas < n.saturating_add(5))
            {
                continue;
            }
            let taxa = c
                .taxa_primeira_pct
                .map(|p| format!("{p:.0}%"))
                .unwrap_or_else(|| "taxa desconhecida".into());
            let nota = c
                .nota_media
                .map(|n| format!("{n:.1}"))
                .unwrap_or_else(|| "desconhecida".into());
            let resumo = if acao == "subir" {
                format!(
                    "{} acertou {} de primeira em {} desfechos de {} ({taxa}, nota {nota}, {} retorno(s)): considere subir para {}.",
                    c.nome_modelo,
                    c.aceitas_primeira,
                    c.desfechos,
                    c.tipo,
                    c.retornos_depois,
                    alvo.nome
                )
            } else {
                format!(
                    "Para {}, considere {}: tem histórico de qualidade com gasto menor que {}.",
                    c.tipo, alvo.nome, c.nome_modelo
                )
            };
            l.push(json!({
                "id":id,"acao":acao,"modelo":c.modelo,"provedor":c.provedor,"nome_modelo":c.nome_modelo,
                "tipo":c.tipo,"modelo_alvo":alvo.id,"nome_modelo_alvo":alvo.nome,"amostra":c.tarefas,
                "taxa_primeira_pct":c.taxa_primeira_pct,"nota_media":c.nota_media,"resumo":resumo,
            }));
        }
    }
    Ok(l)
}

#[derive(Serialize)]
pub(super) struct Reteste {
    pub tipo: &'static str,
    modelo_sugerido: &'static str,
    pub nome_modelo_sugerido: &'static str,
    tarefas_desde_ultimo: usize,
    pub motivo: String,
}

fn retestes(tarefas: &[&Registro], liberados: &[Modelo]) -> Vec<Reteste> {
    let catalogo: HashMap<_, _> = modelos().map(|m| (m.id, m.gasto)).collect();
    let mut retestes = Vec::new();
    for tipo in TIPOS {
        let recentes: Vec<_> = tarefas
            .iter()
            .filter(|t| t.tipo == tipo && t.estado != "rodando")
            .collect();
        let ultimas: Vec<_> = recentes.iter().take(8).collect();
        if ultimas.len() < 8 {
            continue;
        }
        let piso = ultimas
            .iter()
            .map(|t| catalogo.get(t.modelo.as_str()).copied().unwrap_or(0))
            .min()
            .unwrap_or(0);
        if piso < 2 {
            continue;
        }
        if let Some(m) = liberados
            .iter()
            .filter(|m| m.gasto < piso)
            .min_by_key(|m| (m.gasto, m.id))
        {
            let n = recentes.iter().take_while(|t| t.modelo != m.id).count();
            retestes.push(Reteste {
                tipo, modelo_sugerido:m.id,nome_modelo_sugerido:m.nome,tarefas_desde_ultimo:n,
                motivo:format!("{n} tarefas de {tipo} desde a última tentativa com {}. Sondar em um caso simples e conferir o resultado.", m.nome),
            });
        }
    }
    retestes.sort_by_key(|r| std::cmp::Reverse(r.tarefas_desde_ultimo));
    retestes
}

fn no_periodo(registros: &[Registro], dias: u32) -> Vec<&Registro> {
    let limite = (dias != 0).then(|| Utc::now() - TimeDelta::days(i64::from(dias.min(365_000))));
    let mut tarefas: Vec<_> = registros
        .iter()
        .filter(|t| {
            limite.is_none_or(|l| {
                chrono::DateTime::parse_from_rfc3339(&t.criada_em).is_ok_and(|d| d >= l)
            })
        })
        .collect();
    tarefas.sort_by(|a, b| b.criada_em.cmp(&a.criada_em).then_with(|| b.id.cmp(&a.id)));
    tarefas
}

pub(super) fn com_historico<T>(
    conn: &Connection,
    liberados: &[Modelo],
    mostrar: impl FnOnce(&[Celula<'_>], &[Reteste]) -> T,
) -> rusqlite::Result<T> {
    let registros = carregar(conn, None)?;
    Ok(mostrar(
        &matriz(&no_periodo(&registros, 60)),
        &retestes(&no_periodo(&registros, 0), liberados),
    ))
}

pub(crate) fn qualidade(
    conn: &Connection,
    dias: u32,
    liberados: &[Modelo],
) -> rusqlite::Result<Value> {
    let registros = carregar(conn, None)?;
    let tarefas = no_periodo(&registros, dias);
    let medidas = matriz(&tarefas);
    let concluidas: Vec<_> = tarefas
        .iter()
        .copied()
        .filter(|t| t.estado != "rodando")
        .collect();
    let sugestoes = sugestoes(conn, &matriz(&concluidas), liberados)?;
    let retestes = retestes(&no_periodo(&registros, 0), liberados);
    let custos: Vec<_> = tarefas.iter().filter_map(|t| t.custo_equiv_usd).collect();
    Ok(json!({
        "dias":dias,"precos_atualizados_em":CATALOGO["precos_atualizados_em"],
        "resumo":{
            "total_tarefas":tarefas.len(),"avaliadas":tarefas.iter().filter(|t| t.avaliada()).count(),
            "taxa_primeira_pct":taxa(&tarefas),"voltas_medias":media(tarefas.iter().map(|t| t.voltas as f64)),
            "custo_equiv_total_usd":(!custos.is_empty()).then(|| custos.iter().sum::<f64>()),
            "custo_efetivo_medio_usd":media(tarefas.iter().filter(|t| t.escalonada_de.is_none()).filter_map(|t| t.custo_cadeia_usd)),
            "tarefas_com_custo":custos.len(),"tarefas_sem_tokens":tarefas.iter().filter(|t| !t.tem_tokens()).count(),
            "retornos_depois":tarefas.iter().filter(|t| t.voltou_depois).count(),
        },
        "tipos":TIPOS,"matriz":medidas,"sugestoes":sugestoes,"retestes":retestes,
        "recentes":tarefas.into_iter().take(100).collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod testes {
    use super::*;

    const HAIKU: &str = "claude-haiku-5-5";
    const SONNET: &str = "claude-sonnet-5-5";
    const OPUS: &str = "claude-opus-5-5";

    fn despacho(tarefa: i64, modelo: &str, tipo: &'static str) -> Despacho<'static> {
        Despacho {
            workspace: "atelier",
            caminho: "/atelier",
            pai: 7,
            tarefa,
            titulo: "Conferir as mudanças",
            tipo: Some(tipo),
            modelo: modelos().find(|m| m.id == modelo).unwrap().id,
            provedor: "anthropic",
            esforco: Some("medium"),
            escalonada_de: None,
            cota: Some(80.0),
            modo: ModoDespacho::Novo,
        }
    }

    fn avaliacao(tarefa: i64, nota: i64, aceita: bool) -> Value {
        json!({"tarefa_id":tarefa, "nota":nota, "aceita":aceita, "testes":"passou", "motivo":"Conferi o resultado."})
    }

    fn concluir(
        conn: &Connection,
        caminho: &str,
        tarefa: i64,
        estado: &str,
        esforco: Option<&str>,
        cota: Option<f64>,
    ) -> rusqlite::Result<()> {
        super::concluir(conn, caminho, tarefa, estado, esforco, cota, || true)
    }

    fn painel(c: &Connection) -> Value {
        qualidade(
            c,
            30,
            &modelos().filter(|m| !m.desligado).collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn linha<'a>(v: &'a Value, modelo: &str, tipo: &str) -> &'a Value {
        v["matriz"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["modelo"] == modelo && c["tipo"] == tipo)
            .unwrap()
    }

    #[test]
    fn acp_preserva_ausencias_e_zero_reportado_sem_contar_cache_duas_vezes() {
        let vazio = Uso::ler(
            &json!({"used":7000, "size":100000, "cost":{"currency":"credits","amount":4}}),
        );
        assert_eq!(vazio, Uso::default());
        assert_eq!(
            calcular_custo_equiv_usd(HAIKU, None, None, Some(100), None),
            None
        );
        assert_eq!(
            calcular_custo_equiv_usd(HAIKU, Some(0), None, None, None),
            None
        );
        assert_eq!(
            calcular_custo_equiv_usd(HAIKU, None, Some(0), None, None),
            None
        );
        assert_eq!(
            calcular_custo_equiv_usd(HAIKU, Some(0), Some(0), None, None),
            Some(0.0)
        );

        let mut turno = Uso::ler(
            &json!({"input_tokens":15000,"output_tokens":500,"cache_read_input_tokens":4000}),
        );
        turno.atualizar(Uso::ler(&json!({"usage":{"inputTokens":18000,"outputTokens":1000,"cachedReadTokens":4000,"cachedWriteTokens":2000,"totalTokens":25000},"totalCostUsd":500.0})));
        assert_eq!(turno.entrada, Some(18000));
        assert_eq!(turno.saida, Some(1000));
        assert!((turno.custo(SONNET).unwrap() - 0.0514).abs() < 1e-9);
        let codex = Uso::ler(
            &json!({"usage":{"inputTokens":800,"outputTokens":150,"thoughtTokens":50,"cachedReadTokens":100,"totalTokens":1100}}),
        );
        assert_eq!(codex.entrada, Some(800));
        assert_eq!(codex.saida, Some(200));
        assert_eq!(codex.total, Some(1100));
        let openai = Uso::ler(
            &json!({"prompt_tokens":900,"completion_tokens":200,"prompt_tokens_details":{"cached_tokens":100}}),
        );
        assert_eq!(openai.entrada, Some(800));
        let gemini = Uso::ler(
            &json!({"usageMetadata":{"promptTokenCount":900,"candidatesTokenCount":150,"thoughtsTokenCount":50,"cachedContentTokenCount":100}}),
        );
        assert_eq!(gemini.entrada, Some(800));
        assert_eq!(gemini.saida, Some(200));
        assert_eq!(
            Uso::ler(&json!({"inputTokens":100,"cost":{"currency":"USD","amount":0.2}}))
                .custo(OPUS),
            Some(0.2)
        );
    }

    #[test]
    fn classificacao_aceita_acentos_e_sinonimos() {
        for (s, tipo) in [
            ("Correção", "correcao"),
            ("feature", "funcionalidade"),
            ("ui", "tela"),
            ("revisão", "revisao"),
            ("docs", "documento"),
            ("edição", "edicao"),
        ] {
            assert_eq!(tipos_de(Some(s), ""), tipo);
        }
        assert_eq!(tipos_de(None, "Corrigir falha nos testes"), "correcao");
        assert_eq!(tipos_de(None, "Preparar pedido"), "outro");
    }

    #[test]
    fn voltas_cadeia_e_cota_preservam_o_custo_e_o_desfecho() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        registrar(&mut c, despacho(101, HAIKU, "teste")).unwrap();
        somar_turno(
            &c,
            "/atelier",
            101,
            HAIKU,
            Some(Duration::from_secs(3)),
            Uso::default(),
        )
        .unwrap();
        let v = painel(&c);
        assert_eq!(v["recentes"][0]["tokens_entrada"], Value::Null);
        assert_eq!(v["recentes"][0]["custo_equiv_usd"], Value::Null);
        assert_eq!(v["resumo"]["tarefas_sem_tokens"], 1);
        concluir(&c, "/atelier", 101, "falhou", None, Some(79.0)).unwrap();
        registrar(
            &mut c,
            Despacho {
                modo: ModoDespacho::Continuacao,
                ..despacho(101, HAIKU, "teste")
            },
        )
        .unwrap();
        somar_turno(
            &c,
            "/atelier",
            101,
            HAIKU,
            Some(Duration::from_secs(5)),
            Uso {
                entrada: Some(1_000_000),
                saida: Some(0),
                cache_leitura: Some(100),
                ..Uso::default()
            },
        )
        .unwrap();
        concluir(&c, "/atelier", 101, "falhou", None, Some(70.0)).unwrap();
        registrar(
            &mut c,
            Despacho {
                escalonada_de: Some(101),
                ..despacho(102, SONNET, "teste")
            },
        )
        .unwrap();
        somar_turno(
            &c,
            "/atelier",
            102,
            SONNET,
            None,
            Uso {
                entrada: Some(0),
                saida: Some(100_000),
                ..Uso::default()
            },
        )
        .unwrap();
        concluir(&c, "/atelier", 102, "falhou", None, None).unwrap();
        // Mesmo título e modelo de gasto maior vinculam a tentativa anterior na mesma conversa.
        registrar(&mut c, despacho(103, OPUS, "teste")).unwrap();
        somar_turno(
            &c,
            "/atelier",
            103,
            OPUS,
            None,
            Uso {
                entrada: Some(0),
                saida: Some(100_000),
                ..Uso::default()
            },
        )
        .unwrap();
        concluir(&c, "/atelier", 103, "pronta", Some("high"), None).unwrap();
        avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(103, 5, true)).unwrap();

        let v = painel(&c);
        let haiku = linha(&v, HAIKU, "teste");
        assert!((haiku["custo_equiv_medio_usd"].as_f64().unwrap() - 0.100001).abs() < 1e-9);
        assert!((haiku["custo_efetivo_medio_usd"].as_f64().unwrap() - 3.100001).abs() < 1e-9);
        assert_eq!(haiku["escalonadas"], 1);
        assert_eq!(haiku["avaliadas"], 0);
        assert_eq!(haiku["taxa_primeira_pct"], 0.0);
        assert_eq!(haiku["tokens_entrada_medio"], 1_000_000.0);
        assert_eq!(haiku["tokens_saida_medio"], 0.0);
        assert_eq!(haiku["tokens_cache_medio"], 100.0);
        assert_eq!(haiku["tempo_mediano_seg"], 8.0);
        assert_eq!(haiku["cota_delta_medio_pct"], 10.0);
        assert_eq!(haiku["voltas_medias"], 2.0);
        assert_eq!(linha(&v, OPUS, "teste")["taxa_primeira_pct"], 0.0);
        assert_eq!(linha(&v, OPUS, "teste")["esforco_comum"], "high");
        let filho = v["recentes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["tarefa_id"] == 103)
            .unwrap();
        assert_eq!(filho["escalonada_de"], 102);
        assert_eq!(filho["aceita_primeira"], false);
    }

    #[test]
    fn retorno_e_nota_do_paulo_recalculam_a_qualidade() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        registrar(&mut c, despacho(101, HAIKU, "edicao")).unwrap();
        concluir(&c, "/atelier", 101, "pronta", None, None).unwrap();
        assert_eq!(painel(&c)["resumo"]["taxa_primeira_pct"], Value::Null);
        avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(101, 5, true)).unwrap();
        assert_eq!(painel(&c)["resumo"]["taxa_primeira_pct"], 100.0);
        let r = avaliar_paulo(
            &mut c,
            101,
            Some("/atelier"),
            &json!({
                "nota_paulo":2,"voltou_depois":true,"motivo_retorno":"Falhou no CI."
            }),
        )
        .unwrap()
        .unwrap();
        assert_eq!(r.aceita_primeira, Some(false));
        assert_eq!(r.nota_orquestrador, Some(5));
        let mut confirmacao = avaliacao(101, 5, true);
        confirmacao["voltou_depois"] = json!(false);
        avaliar_tarefa(&mut c, "/atelier", 7, &confirmacao).unwrap();
        assert_eq!(linha(&painel(&c), HAIKU, "edicao")["nota_media"], 2.0);
        assert_eq!(painel(&c)["resumo"]["taxa_primeira_pct"], 0.0);
        avaliar_paulo(
            &mut c,
            1,
            None,
            &json!({"nota_paulo":null,"voltou_depois":false,"motivo_retorno":null}),
        )
        .unwrap();
        assert_eq!(linha(&painel(&c), HAIKU, "edicao")["nota_media"], 5.0);
        assert_eq!(painel(&c)["resumo"]["taxa_primeira_pct"], 100.0);
    }

    #[test]
    fn despacho_novo_com_id_reusado_preserva_a_medicao_anterior() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        registrar(&mut c, despacho(101, HAIKU, "teste")).unwrap();
        somar_turno(
            &c,
            "/atelier",
            101,
            HAIKU,
            Some(Duration::from_secs(2)),
            Uso {
                entrada: Some(1000),
                saida: Some(40),
                ..Uso::default()
            },
        )
        .unwrap();
        concluir(&c, "/atelier", 101, "falhou", None, None).unwrap();
        registrar(
            &mut c,
            Despacho {
                escalonada_de: Some(101),
                ..despacho(102, SONNET, "teste")
            },
        )
        .unwrap();
        let antes = carregar(&c, None).unwrap();

        registrar(
            &mut c,
            Despacho {
                titulo: "Novo pedido",
                pai: 9,
                ..despacho(101, HAIKU, "edicao")
            },
        )
        .unwrap();
        registrar(
            &mut c,
            Despacho {
                titulo: "Pedido ampliado",
                pai: 9,
                modo: ModoDespacho::AcrescimoNaFila,
                ..despacho(101, HAIKU, "edicao")
            },
        )
        .unwrap();
        let registros = carregar(&c, None).unwrap();
        let [antiga, escalada, nova] = registros.as_slice() else {
            panic!("esperava três medições")
        };
        assert_eq!(antiga.id, antes[0].id);
        assert_eq!(antiga.tarefa_id, -antiga.id);
        assert_eq!(antiga.pai, 7);
        assert_eq!(antiga.estado, "falhou");
        assert_eq!(antiga.tokens_entrada, Some(1000));
        assert_eq!(antiga.tokens_saida, Some(40));
        assert_eq!(antiga.duracao_seg, Some(2.0));
        assert_eq!(antiga.escalonada_para, Some(102));
        assert_eq!(escalada.escalonada_de, Some(antiga.tarefa_id));
        assert_eq!(nova.tarefa_id, 101);
        assert_eq!(nova.pai, 9);
        assert_eq!(nova.titulo, "Pedido ampliado");
        assert_eq!(nova.voltas, 1);
        assert_eq!(nova.tokens_entrada, None);
        assert_eq!(nova.tokens_saida, None);
        assert_eq!(nova.custo_equiv_usd, None);
        assert_eq!(linha(&painel(&c), HAIKU, "teste")["tarefas"], 1);
    }

    #[test]
    fn nota_do_paulo_na_primeira_volta_basta_para_registrar_o_acerto() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        registrar(&mut c, despacho(101, HAIKU, "edicao")).unwrap();
        concluir(&c, "/atelier", 101, "pronta", None, None).unwrap();
        registrar(&mut c, despacho(102, HAIKU, "edicao")).unwrap();
        concluir(&c, "/atelier", 102, "pronta", None, None).unwrap();
        let registro = avaliar_paulo(&mut c, 101, Some("/atelier"), &json!({"nota_paulo":5}))
            .unwrap()
            .unwrap();
        assert_eq!(registro.aceita_primeira, Some(true));
        let v = painel(&c);
        assert_eq!(v["resumo"]["taxa_primeira_pct"], 100.0);
        assert_eq!(linha(&v, HAIKU, "edicao")["desfechos"], 1);
    }

    #[test]
    fn delta_de_cota_fica_ausente_sem_leitura_ou_apos_virada() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        for (id, cota) in [(101, Some(85.0)), (102, None), (103, Some(80.0))] {
            registrar(&mut c, despacho(id, HAIKU, "teste")).unwrap();
            concluir(&c, "/atelier", id, "pronta", None, cota).unwrap();
        }
        let r = carregar(&c, None).unwrap();
        assert_eq!(r[0].cota_delta_pct, None);
        assert_eq!(r[1].cota_delta_pct, None);
        assert_eq!(r[2].cota_delta_pct, Some(0.0));
    }

    #[test]
    fn sugestoes_exigem_amostras_reais_e_priorizam_subir() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        for (inicio, modelo) in [(10, HAIKU), (20, SONNET)] {
            for id in inicio..inicio + 5 {
                registrar(
                    &mut c,
                    Despacho {
                        titulo: "Trabalho independente",
                        ..despacho(id, modelo, "teste")
                    },
                )
                .unwrap();
                concluir(&c, "/atelier", id, "pronta", None, None).unwrap();
            }
        }
        avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(10, 5, true)).unwrap();
        avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(20, 2, false)).unwrap();
        assert_eq!(painel(&c)["sugestoes"], json!([]));

        for id in 11..14 {
            avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(id, 5, true)).unwrap();
        }
        let v = painel(&c);
        assert_eq!(v["sugestoes"].as_array().unwrap().len(), 1);
        assert_eq!(v["sugestoes"][0]["acao"], "baixar");
        assert_eq!(v["sugestoes"][0]["modelo_alvo"], HAIKU);

        for id in 21..24 {
            avaliar_tarefa(&mut c, "/atelier", 7, &avaliacao(id, 2, false)).unwrap();
        }
        let v = painel(&c);
        assert_eq!(v["sugestoes"].as_array().unwrap().len(), 1);
        assert_eq!(v["sugestoes"][0]["acao"], "subir");
        assert_eq!(v["sugestoes"][0]["modelo_alvo"], OPUS);
        assert_eq!(linha(&v, SONNET, "teste")["desfechos"], 4);
    }

    #[test]
    fn cartela_sobe_desce_e_so_reabre_dispensa_com_cinco_novas_amostras() {
        let mut c = abrir_em(Path::new(":memory:")).unwrap();
        let adicionar = |c: &mut Connection, id, modelo, tipo, boa| {
            registrar(
                c,
                Despacho {
                    titulo: "Trabalho independente",
                    ..despacho(id, modelo, tipo)
                },
            )
            .unwrap();
            concluir(c, "/atelier", id, "pronta", None, None).unwrap();
            avaliar_tarefa(
                c,
                "/atelier",
                7,
                &avaliacao(id, if boa { 5 } else { 2 }, boa),
            )
            .unwrap();
        };
        for n in 0..4 {
            adicionar(&mut c, 10 + n, HAIKU, "teste", false);
            adicionar(&mut c, 20 + n, HAIKU, "edicao", true);
        }
        for n in 0..8 {
            adicionar(&mut c, 30 + n, SONNET, "edicao", true);
            adicionar(&mut c, 50 + n, SONNET, "pesquisa", true);
        }
        let v = painel(&c);
        let achar = |v: &Value, id: &str| {
            v["sugestoes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .cloned()
        };
        let id = "subir:claude-haiku-5-5:teste";
        assert_eq!(achar(&v, id).unwrap()["modelo_alvo"], SONNET);
        assert_eq!(
            achar(&v, "baixar:claude-sonnet-5-5:edicao").unwrap()["modelo_alvo"],
            HAIKU
        );
        let r = v["retestes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["tipo"] == "pesquisa")
            .unwrap();
        assert_eq!(r["tarefas_desde_ultimo"], 8);

        dispensar(&c, id, 4).unwrap();
        for n in 0..4 {
            adicionar(&mut c, 60 + n, HAIKU, "teste", false);
        }
        assert!(achar(&painel(&c), id).is_none());
        adicionar(&mut c, 64, HAIKU, "teste", false);
        assert_eq!(achar(&painel(&c), id).unwrap()["amostra"], 9);
        let m = modelos()
            .filter(|m| m.id == HAIKU || m.id == SONNET)
            .collect::<Vec<_>>();
        adicionar(&mut c, 65, HAIKU, "pesquisa", true);
        assert!(
            !qualidade(&c, 0, &m).unwrap()["retestes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["tipo"] == "pesquisa")
        );
    }
}
