//! O que a tela pergunta, lido dos arquivos SQLite por dia (um por vez, soltando cada conexão logo depois).

use super::arquivos::{self, data_de, Dia};
use super::banco;
use chrono::{Local, NaiveDate, Offset, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Período (milissegundos, `de` incluído e `ate` não) e, se pedidos, a versão e o computador.
#[derive(Debug, Clone, Default)]
pub struct Filtro {
    pub de: i64,
    pub ate: i64,
    pub versao: Option<String>,
    pub maquina: Option<String>,
}

const DIA: i64 = 86_400_000;
/// Com menos que isto de cada lado não dá para dizer que piorou.
const AMOSTRAS_PARA_COMPARAR: i64 = 5;
/// Diferença menor que esta (ms) é ruído, por maior que seja a proporção.
const RUIDO_MS: f64 = 5.0;

type Res<T> = Result<T, String>;

#[derive(Clone, Copy)]
struct Numeros {
    contagem: i64,
    mediana: f64,
    p95: f64,
    pior: f64,
}

/// Mediana, p95 (interpolação linear como `quantile_cont`) e pior valor em O(n), sem ordenar tudo.
fn estatisticas(v: &mut [f64]) -> Numeros {
    let n = v.len();
    debug_assert!(n > 0);
    let cmp = f64::total_cmp;

    let (p95, limite_95) = {
        let pos = 0.95 * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let (antes, mid, _) = v.select_nth_unstable_by(hi, cmp);
        let v_hi = *mid;
        let v_lo = if lo == hi {
            v_hi
        } else {
            antes.iter().copied().max_by(cmp).unwrap_or(v_hi)
        };
        (v_lo + (pos - lo as f64) * (v_hi - v_lo), hi)
    };

    let pior = v[limite_95..].iter().copied().max_by(cmp).unwrap_or(p95);

    let mediana = {
        let pos = 0.5 * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        let (antes, mid, _) = v[..=limite_95].select_nth_unstable_by(hi, cmp);
        let v_hi = *mid;
        let v_lo = if lo == hi {
            v_hi
        } else {
            antes.iter().copied().max_by(cmp).unwrap_or(v_hi)
        };
        v_lo + (pos - lo as f64) * (v_hi - v_lo)
    };

    Numeros { contagem: n as i64, mediana, p95, pior }
}

/// "0.3.10" vem depois de "0.3.9".
fn numero(v: &str) -> Vec<u64> {
    v.split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).collect()
}

struct Origem {
    id: usize,
    versao: String,
    maquina: String,
}

fn ler_origens(c: &Connection) -> rusqlite::Result<Vec<Origem>> {
    let mut s = c.prepare("SELECT id, versao, maquina FROM origens")?;
    let mut rows = s.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if id >= 0 {
            out.push(Origem { id: id as usize, versao: r.get(1)?, maquina: r.get(2)? });
        }
    }
    Ok(out)
}

fn ler_etapas(c: &Connection) -> rusqlite::Result<Vec<(usize, String)>> {
    let mut s = c.prepare("SELECT id, nome FROM etapas")?;
    let mut rows = s.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if id >= 0 {
            out.push((id as usize, r.get(1)?));
        }
    }
    Ok(out)
}

/// Máscara de origens indexada por `origem_id`. Retorna `(mascara, todas_passam, alguma_passa)`.
fn mascara_origens(origens: &[Origem], versao: Option<&str>, maquina: Option<&str>) -> (Vec<bool>, bool, bool) {
    let max_id = origens.iter().map(|o| o.id).max().unwrap_or(0);
    let mut mask = vec![false; max_id + 1];
    let mut alguma = false;
    let mut todas = !origens.is_empty();
    for o in origens {
        let ok = versao.is_none_or(|v| o.versao == v) && maquina.is_none_or(|m| o.maquina == m);
        mask[o.id] = ok;
        alguma |= ok;
        todas &= ok;
    }
    (mask, todas, alguma)
}

fn data_min(ms: i64) -> NaiveDate {
    data_de(ms).pred_opt().unwrap_or(NaiveDate::MIN)
}

fn data_max(ms: i64) -> NaiveDate {
    data_de(ms).succ_opt().unwrap_or(NaiveDate::MAX)
}

struct AcumuladorEtapas {
    indice: HashMap<String, usize>,
    nomes: Vec<String>,
    valores: Vec<Vec<f64>>,
}

impl AcumuladorEtapas {
    fn novo() -> Self {
        Self { indice: HashMap::new(), nomes: Vec::new(), valores: Vec::new() }
    }

    /// Mapeia `etapa_id` local do arquivo para o índice global no acumulador.
    fn mapear(&mut self, locais: &[(usize, String)]) -> Vec<Option<usize>> {
        let max_id = locais.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let mut mapa = vec![None; max_id + 1];
        for (id, nome) in locais {
            let idx = match self.indice.get(nome) {
                Some(&i) => i,
                None => {
                    let i = self.nomes.len();
                    self.indice.insert(nome.clone(), i);
                    self.nomes.push(nome.clone());
                    self.valores.push(Vec::new());
                    i
                }
            };
            mapa[*id] = Some(idx);
        }
        mapa
    }

    fn fechar(self) -> BTreeMap<String, Numeros> {
        self.nomes
            .into_iter()
            .zip(self.valores)
            .filter_map(|(nome, mut vals)| (!vals.is_empty()).then(|| (nome, estatisticas(&mut vals))))
            .collect()
    }
}

#[derive(Clone, Copy)]
struct AcumRecurso {
    soma: f64,
    contagem: i64,
    pico: f64,
}

impl AcumRecurso {
    const VAZIO: Self = Self { soma: 0.0, contagem: 0, pico: f64::NEG_INFINITY };

    fn somar(&mut self, v: f64) {
        self.soma += v;
        self.contagem += 1;
        if v > self.pico {
            self.pico = v;
        }
    }
}

struct AcumuladorRecursos {
    indice: HashMap<String, usize>,
    nomes: Vec<String>,
    /// `grade[rec_idx][bucket]`, com `bucket = (quando - de) / trecho` (no máximo ~241)
    grade: Vec<Vec<AcumRecurso>>,
    n_buckets: usize,
}

impl AcumuladorRecursos {
    fn novo(de: i64, ate: i64, trecho: i64) -> Self {
        let n_buckets = (((ate - de).max(0) / trecho) + 2) as usize;
        Self { indice: HashMap::new(), nomes: Vec::new(), grade: Vec::new(), n_buckets }
    }

    fn mapear(&mut self, locais: &[(usize, String)]) -> (Vec<Option<usize>>, bool) {
        let max_id = locais.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let mut mapa = vec![None; max_id + 1];
        let mut tem = false;
        for (id, nome) in locais {
            let Some(curto) = nome.strip_prefix("recurso.") else { continue };
            let idx = match self.indice.get(curto) {
                Some(&i) => i,
                None => {
                    let i = self.nomes.len();
                    self.indice.insert(curto.to_string(), i);
                    self.nomes.push(curto.to_string());
                    self.grade.push(vec![AcumRecurso::VAZIO; self.n_buckets]);
                    i
                }
            };
            mapa[*id] = Some(idx);
            tem = true;
        }
        (mapa, tem)
    }

    fn em_json(self, de: i64, trecho: i64) -> Vec<Value> {
        let mut out = Vec::new();
        for b in 0..self.n_buckets {
            let mut obj = serde_json::Map::new();
            for (r, nome) in self.nomes.iter().enumerate() {
                let a = self.grade[r][b];
                if a.contagem > 0 {
                    obj.insert(nome.clone(), (a.soma / a.contagem as f64).into());
                    obj.insert(format!("{nome}_pico"), a.pico.into());
                }
            }
            if !obj.is_empty() {
                obj.insert("t".into(), (de + b as i64 * trecho).into());
                out.push(Value::Object(obj));
            }
        }
        out
    }
}

fn acumular_recursos(
    c: &Connection,
    f: &Filtro,
    trecho: i64,
    etapas_locais: &[(usize, String)],
    mask_agora: &[bool],
    todas_agora: bool,
    acum: &mut AcumuladorRecursos,
) -> rusqlite::Result<()> {
    let (mapa, tem_rec) = acum.mapear(etapas_locais);
    if !tem_rec {
        return Ok(());
    }
    let n_buckets = acum.n_buckets;

    if todas_agora {
        let mut s = c.prepare("SELECT quando, etapa_id, valor FROM amostras WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![f.de, f.ate])?;
        while let Some(r) = rows.next()? {
            let eid: i64 = r.get(1)?;
            let Some(Some(ridx)) = usize::try_from(eid).ok().and_then(|i| mapa.get(i).copied()) else {
                continue;
            };
            let q: i64 = r.get(0)?;
            let val: f64 = r.get(2)?;
            let b = ((q - f.de) / trecho) as usize;
            if b < n_buckets {
                acum.grade[ridx][b].somar(val);
            }
        }
    } else {
        let mut s = c.prepare("SELECT quando, etapa_id, origem_id, valor FROM amostras WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![f.de, f.ate])?;
        while let Some(r) = rows.next()? {
            let oid: i64 = r.get(2)?;
            if !usize::try_from(oid).ok().and_then(|i| mask_agora.get(i).copied()).unwrap_or(false) {
                continue;
            }
            let eid: i64 = r.get(1)?;
            let Some(Some(ridx)) = usize::try_from(eid).ok().and_then(|i| mapa.get(i).copied()) else {
                continue;
            };
            let q: i64 = r.get(0)?;
            let val: f64 = r.get(3)?;
            let b = ((q - f.de) / trecho) as usize;
            if b < n_buckets {
                acum.grade[ridx][b].somar(val);
            }
        }
    }
    Ok(())
}

fn ler_eventos_faixa(
    c: &Connection,
    de: i64,
    ate: i64,
    mapa_etapa: &[Option<usize>],
    mask: &[bool],
    todas: bool,
    destino: &mut [Vec<f64>],
) -> rusqlite::Result<()> {
    if todas {
        let mut s = c.prepare("SELECT etapa_id, duracao_ms FROM eventos WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![de, ate])?;
        while let Some(r) = rows.next()? {
            let eid: i64 = r.get(0)?;
            let dur: f64 = r.get(1)?;
            if let Some(Some(idx)) = usize::try_from(eid).ok().and_then(|i| mapa_etapa.get(i)) {
                destino[*idx].push(dur);
            }
        }
    } else {
        let mut s = c.prepare("SELECT etapa_id, origem_id, duracao_ms FROM eventos WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![de, ate])?;
        while let Some(r) = rows.next()? {
            let oid: i64 = r.get(1)?;
            if !usize::try_from(oid).ok().and_then(|i| mask.get(i).copied()).unwrap_or(false) {
                continue;
            }
            let eid: i64 = r.get(0)?;
            let dur: f64 = r.get(2)?;
            if let Some(Some(idx)) = usize::try_from(eid).ok().and_then(|i| mapa_etapa.get(i)) {
                destino[*idx].push(dur);
            }
        }
    }
    Ok(())
}

/// Visão geral: cada etapa no período, comparada com o período anterior do mesmo tamanho (ou, filtrando por versão,
/// com a versão anterior), e a memória e a CPU ao longo dele.
pub fn geral(pasta: &Path, f: &Filtro) -> Res<Value> {
    let dias = arquivos::listar(pasta);
    if dias.is_empty() {
        return Ok(json!({ "de": f.de, "ate": f.ate, "etapas": [], "versoes": [], "maquinas": [], "recursos": [], "comparado_com": null }));
    }

    let tamanho = (f.ate - f.de).max(1);
    let trecho = ((f.ate - f.de) / 240).max(30_000);
    let mut versoes_set: BTreeSet<String> = BTreeSet::new();
    let mut maquinas_set: BTreeSet<String> = BTreeSet::new();
    let mut acum_agora = AcumuladorEtapas::novo();
    let mut acum_antes = AcumuladorEtapas::novo();
    let mut rec_pontos = AcumuladorRecursos::novo(f.de, f.ate, trecho);
    let mut algum_valido = false;

    let d_agora_min = data_min(f.de);
    let d_agora_max = data_max(f.ate);

    let comparado_com = if let Some(versao_alvo) = &f.versao {
        // passada rápida só em `origens` para descobrir a lista completa de versões e a versão anterior
        let mut validos: Vec<(&Dia, Vec<Origem>)> = Vec::with_capacity(dias.len());
        for d in &dias {
            let Ok(c) = banco::abrir_leitura(&d.caminho) else { continue };
            let Ok(origens) = ler_origens(&c) else { continue };
            algum_valido = true;
            for o in &origens {
                versoes_set.insert(o.versao.clone());
                maquinas_set.insert(o.maquina.clone());
            }
            validos.push((d, origens));
        }

        if !algum_valido {
            return Ok(json!({ "de": f.de, "ate": f.ate, "etapas": [], "versoes": [], "maquinas": [], "recursos": [], "comparado_com": null }));
        }

        let mut versoes_ord: Vec<String> = versoes_set.iter().cloned().collect();
        versoes_ord.sort_by_key(|v| numero(v));
        let versao_anterior = versoes_ord.iter().rev().find(|x| numero(x) < numero(versao_alvo)).cloned();

        for (d, origens) in validos {
            let no_periodo = d.data >= d_agora_min && d.data <= d_agora_max;
            let (mask_agora, todas_agora, tem_agora) = if no_periodo {
                mascara_origens(&origens, Some(versao_alvo.as_str()), f.maquina.as_deref())
            } else {
                (Vec::new(), false, false)
            };
            let (mask_antes, todas_antes, tem_antes) = match versao_anterior.as_deref() {
                Some(va) => mascara_origens(&origens, Some(va), f.maquina.as_deref()),
                None => (Vec::new(), false, false),
            };
            if !tem_agora && !tem_antes {
                continue;
            }
            let Ok(c) = banco::abrir_leitura(&d.caminho) else { continue };
            let Ok(etapas_locais) = ler_etapas(&c) else { continue };

            if tem_agora {
                let mapa = acum_agora.mapear(&etapas_locais);
                let _ = ler_eventos_faixa(&c, f.de, f.ate, &mapa, &mask_agora, todas_agora, &mut acum_agora.valores);
                let _ = acumular_recursos(&c, f, trecho, &etapas_locais, &mask_agora, todas_agora, &mut rec_pontos);
            }
            if tem_antes {
                let mapa = acum_antes.mapear(&etapas_locais);
                let _ = ler_eventos_faixa(&c, i64::MIN, i64::MAX, &mapa, &mask_antes, todas_antes, &mut acum_antes.valores);
            }
        }

        match versao_anterior {
            Some(anterior) => json!({ "versao": anterior }),
            None => Value::Null,
        }
    } else {
        let antes_de = f.de - tamanho;
        let antes_ate = f.de;
        let d_antes_min = data_min(antes_de);
        let d_antes_max = data_max(antes_ate);

        for d in &dias {
            let Ok(c) = banco::abrir_leitura(&d.caminho) else { continue };
            let Ok(origens) = ler_origens(&c) else { continue };
            algum_valido = true;
            for o in &origens {
                versoes_set.insert(o.versao.clone());
                maquinas_set.insert(o.maquina.clone());
            }

            let cai_agora = d.data >= d_agora_min && d.data <= d_agora_max;
            let cai_antes = d.data >= d_antes_min && d.data <= d_antes_max;
            if !cai_agora && !cai_antes {
                continue;
            }

            let (mask, todas, alguma) = mascara_origens(&origens, None, f.maquina.as_deref());
            if !alguma {
                continue;
            }
            let Ok(etapas_locais) = ler_etapas(&c) else { continue };

            if cai_agora && cai_antes {
                let mapa_ag = acum_agora.mapear(&etapas_locais);
                let mapa_an = acum_antes.mapear(&etapas_locais);
                let _ = ler_eventos_duas_faixas(
                    &c,
                    antes_de,
                    f.de,
                    f.ate,
                    &mapa_an,
                    &mapa_ag,
                    &mask,
                    todas,
                    &mut acum_antes.valores,
                    &mut acum_agora.valores,
                );
            } else if cai_agora {
                let mapa_ag = acum_agora.mapear(&etapas_locais);
                let _ = ler_eventos_faixa(&c, f.de, f.ate, &mapa_ag, &mask, todas, &mut acum_agora.valores);
            } else if cai_antes {
                let mapa_an = acum_antes.mapear(&etapas_locais);
                let _ = ler_eventos_faixa(&c, antes_de, antes_ate, &mapa_an, &mask, todas, &mut acum_antes.valores);
            }

            if cai_agora {
                let _ = acumular_recursos(&c, f, trecho, &etapas_locais, &mask, todas, &mut rec_pontos);
            }
        }

        if !algum_valido {
            return Ok(json!({ "de": f.de, "ate": f.ate, "etapas": [], "versoes": [], "maquinas": [], "recursos": [], "comparado_com": null }));
        }

        json!({ "de": antes_de, "ate": antes_ate })
    };

    let mut versoes: Vec<String> = versoes_set.into_iter().collect();
    versoes.sort_by_key(|v| numero(v));
    let maquinas: Vec<String> = maquinas_set.into_iter().collect();

    let agora = acum_agora.fechar();
    let antes = acum_antes.fechar();

    let etapas: Vec<Value> = agora
        .iter()
        .map(|(etapa, n)| {
            let a = antes.get(etapa);
            // quanto a mediana mudou (0.5 = 50% mais lenta); só com amostras dos dois lados
            let mudou = a
                .filter(|a| a.contagem >= AMOSTRAS_PARA_COMPARAR && n.contagem >= AMOSTRAS_PARA_COMPARAR && a.mediana > 0.0)
                .map(|a| if (n.mediana - a.mediana).abs() < RUIDO_MS { 0.0 } else { n.mediana / a.mediana - 1.0 });
            json!({
                "etapa": etapa, "contagem": n.contagem, "mediana": n.mediana, "p95": n.p95, "pior": n.pior,
                "antes": a.map(|a| json!({ "contagem": a.contagem, "mediana": a.mediana, "p95": a.p95 })),
                "mudou": mudou,
            })
        })
        .collect();

    let recursos = rec_pontos.em_json(f.de, trecho);

    Ok(json!({
        "de": f.de, "ate": f.ate, "etapas": etapas, "comparado_com": comparado_com,
        "versoes": versoes, "maquinas": maquinas, "recursos": recursos,
    }))
}

#[allow(clippy::too_many_arguments)]
fn ler_eventos_duas_faixas(
    c: &Connection,
    antes_de: i64,
    corte: i64,
    agora_ate: i64,
    mapa_an: &[Option<usize>],
    mapa_ag: &[Option<usize>],
    mask: &[bool],
    todas: bool,
    dest_an: &mut [Vec<f64>],
    dest_ag: &mut [Vec<f64>],
) -> rusqlite::Result<()> {
    if todas {
        let mut s = c.prepare("SELECT quando, etapa_id, duracao_ms FROM eventos WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![antes_de, agora_ate])?;
        while let Some(r) = rows.next()? {
            let q: i64 = r.get(0)?;
            let eid: i64 = r.get(1)?;
            let dur: f64 = r.get(2)?;
            let Some(eu) = usize::try_from(eid).ok() else { continue };
            if q >= corte {
                if let Some(Some(idx)) = mapa_ag.get(eu) {
                    dest_ag[*idx].push(dur);
                }
            } else if let Some(Some(idx)) = mapa_an.get(eu) {
                dest_an[*idx].push(dur);
            }
        }
    } else {
        let mut s = c.prepare("SELECT quando, etapa_id, origem_id, duracao_ms FROM eventos WHERE quando >= ?1 AND quando < ?2")?;
        let mut rows = s.query(params![antes_de, agora_ate])?;
        while let Some(r) = rows.next()? {
            let oid: i64 = r.get(2)?;
            if !usize::try_from(oid).ok().and_then(|i| mask.get(i).copied()).unwrap_or(false) {
                continue;
            }
            let q: i64 = r.get(0)?;
            let eid: i64 = r.get(1)?;
            let dur: f64 = r.get(3)?;
            let Some(eu) = usize::try_from(eid).ok() else { continue };
            if q >= corte {
                if let Some(Some(idx)) = mapa_ag.get(eu) {
                    dest_ag[*idx].push(dur);
                }
            } else if let Some(Some(idx)) = mapa_an.get(eu) {
                dest_an[*idx].push(dur);
            }
        }
    }
    Ok(())
}

struct CasoItem {
    quando: i64,
    etapa: String,
    duracao_ms: f64,
    detalhe: Option<String>,
    versao: String,
    maquina: String,
}

impl CasoItem {
    fn em_json(self) -> Value {
        json!({
            "quando": self.quando,
            "etapa": self.etapa,
            "duracao_ms": self.duracao_ms,
            "detalhe": self.detalhe,
            "versao": self.versao,
            "maquina": self.maquina,
        })
    }
}

/// Uma etapa: mediana e p95 por hora, dia ou semana, e os piores casos.
pub fn etapa(pasta: &Path, f: &Filtro, etapa: &str, grao: &str) -> Res<Value> {
    let d_min = data_min(f.de);
    let d_max = data_max(f.ate);
    let dias: Vec<_> = arquivos::listar(pasta).into_iter().filter(|d| d.data >= d_min && d.data <= d_max).collect();
    if dias.is_empty() {
        return Ok(json!({ "serie": [], "piores": [] }));
    }

    let fuso = i64::from(Local.timestamp_millis_opt(f.ate).earliest().map(|d| d.offset().fix().local_minus_utc()).unwrap_or(0)) * 1000;
    let bucket_de = |quando: i64| -> i64 {
        let local = quando + fuso;
        match grao {
            "hora" => local.div_euclid(3_600_000) * 3_600_000 - fuso,
            "semana" => (((local.div_euclid(DIA) + 3).div_euclid(7) * 7) - 3) * DIA - fuso,
            _ => local.div_euclid(DIA) * DIA - fuso,
        }
    };

    let mut por_bucket: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
    let mut piores: Vec<CasoItem> = Vec::new();
    let mut limiar_pior = f64::NEG_INFINITY;

    for d in dias {
        let Ok(c) = banco::abrir_leitura(&d.caminho) else { continue };
        let Ok(Some(etapa_id)) = c.query_row("SELECT id FROM etapas WHERE nome = ?1", params![etapa], |r| r.get::<_, i64>(0)).optional() else {
            continue;
        };
        let Ok(origens) = ler_origens(&c) else { continue };
        let (mask, _, alguma) = mascara_origens(&origens, f.versao.as_deref(), f.maquina.as_deref());
        if !alguma {
            continue;
        }
        let max_oid = origens.iter().map(|o| o.id).max().unwrap_or(0);
        let mut origem_info: Vec<Option<(&str, &str)>> = vec![None; max_oid + 1];
        for o in &origens {
            origem_info[o.id] = Some((o.versao.as_str(), o.maquina.as_str()));
        }

        let Ok(mut s) = c.prepare("SELECT quando, duracao_ms, detalhe, origem_id FROM eventos WHERE etapa_id = ?1 AND quando >= ?2 AND quando < ?3") else {
            continue;
        };
        let Ok(mut rows) = s.query(params![etapa_id, f.de, f.ate]) else { continue };
        let mut adicionou_pior = false;
        while let Ok(Some(r)) = rows.next() {
            let Ok(oid) = r.get::<_, i64>(3) else { continue };
            let Some(ou) = usize::try_from(oid).ok() else { continue };
            if !mask.get(ou).copied().unwrap_or(false) {
                continue;
            }
            let Ok(quando) = r.get::<_, i64>(0) else { continue };
            let Ok(dur) = r.get::<_, f64>(1) else { continue };
            por_bucket.entry(bucket_de(quando)).or_default().push(dur);

            if piores.len() < 30 || dur > limiar_pior {
                let detalhe: Option<String> = r.get(2).ok().flatten();
                if let Some(Some((v, m))) = origem_info.get(ou) {
                    piores.push(CasoItem {
                        quando,
                        etapa: etapa.to_string(),
                        duracao_ms: dur,
                        detalhe,
                        versao: (*v).to_string(),
                        maquina: (*m).to_string(),
                    });
                    adicionou_pior = true;
                }
            }
        }
        if adicionou_pior && piores.len() > 30 {
            piores.sort_by(|a, b| b.duracao_ms.total_cmp(&a.duracao_ms));
            piores.truncate(30);
            limiar_pior = piores.last().map(|p| p.duracao_ms).unwrap_or(f64::NEG_INFINITY);
        }
    }

    piores.sort_by(|a, b| b.duracao_ms.total_cmp(&a.duracao_ms));
    piores.truncate(30);

    let serie: Vec<Value> = por_bucket
        .into_iter()
        .map(|(t, mut vals)| {
            let n = estatisticas(&mut vals);
            json!({ "t": t, "contagem": n.contagem, "mediana": n.mediana, "p95": n.p95 })
        })
        .collect();

    Ok(json!({
        "serie": serie,
        "piores": piores.into_iter().map(CasoItem::em_json).collect::<Vec<_>>(),
    }))
}

/// O que mais acontecia enquanto um caso rodava (de 1 s antes a 1 s depois), e a memória e a CPU daquela hora.
/// `inicio` é o `quando` gravado por `Evento::duracao`, que já desconta a duração do horário de término.
pub fn caso(pasta: &Path, inicio: i64, duracao_ms: f64) -> Res<Value> {
    let fim = inicio.saturating_add(duracao_ms as i64);
    let rec_de = inicio.saturating_sub(60_000);
    let rec_ate = fim.saturating_add(60_000);
    let junto_de = inicio.saturating_sub(1000);
    let junto_ate = fim.saturating_add(1000);

    let d_min = data_min(rec_de);
    let d_max = data_max(rec_ate);
    let dias: Vec<_> = arquivos::listar(pasta).into_iter().filter(|d| d.data >= d_min && d.data <= d_max).collect();
    if dias.is_empty() {
        return Ok(json!({ "junto": [], "recursos": {} }));
    }

    let mut junto: Vec<CasoItem> = Vec::new();
    let mut recursos: BTreeMap<String, (i64, f64)> = BTreeMap::new();

    for d in dias {
        let Ok(c) = banco::abrir_leitura(&d.caminho) else { continue };
        let Ok(origens) = ler_origens(&c) else { continue };
        let Ok(etapas_locais) = ler_etapas(&c) else { continue };

        let max_oid = origens.iter().map(|o| o.id).max().unwrap_or(0);
        let mut origem_info: Vec<Option<(&str, &str)>> = vec![None; max_oid + 1];
        for o in &origens {
            origem_info[o.id] = Some((o.versao.as_str(), o.maquina.as_str()));
        }

        let max_eid = etapas_locais.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let mut etapa_nome: Vec<Option<&str>> = vec![None; max_eid + 1];
        for (id, nome) in &etapas_locais {
            etapa_nome[*id] = Some(nome.as_str());
        }

        if let Ok(mut s) = c.prepare(
            "SELECT quando, etapa_id, duracao_ms, detalhe, origem_id FROM eventos \
             WHERE quando <= ?1 AND (quando + duracao_ms) >= ?2 ORDER BY duracao_ms DESC LIMIT 40",
        ) {
            if let Ok(mut rows) = s.query(params![junto_ate, junto_de as f64]) {
                while let Ok(Some(r)) = rows.next() {
                    let (Ok(quando), Ok(eid), Ok(dur), Ok(oid)) = (r.get::<_, i64>(0), r.get::<_, i64>(1), r.get::<_, f64>(2), r.get::<_, i64>(4)) else {
                        continue;
                    };
                    let Some(Some(nome)) = usize::try_from(eid).ok().and_then(|i| etapa_nome.get(i)) else { continue };
                    let Some(Some((v, m))) = usize::try_from(oid).ok().and_then(|i| origem_info.get(i)) else { continue };
                    let detalhe: Option<String> = r.get(3).ok().flatten();
                    junto.push(CasoItem {
                        quando,
                        etapa: (*nome).to_string(),
                        duracao_ms: dur,
                        detalhe,
                        versao: (*v).to_string(),
                        maquina: (*m).to_string(),
                    });
                }
            }
        }

        if let Ok(mut s) = c.prepare("SELECT etapa_id, valor, abs(quando - ?1) FROM amostras WHERE quando BETWEEN ?2 AND ?3") {
            if let Ok(mut rows) = s.query(params![fim, rec_de, rec_ate]) {
                while let Ok(Some(r)) = rows.next() {
                    let (Ok(eid), Ok(val), Ok(dist)) = (r.get::<_, i64>(0), r.get::<_, f64>(1), r.get::<_, i64>(2)) else {
                        continue;
                    };
                    let Some(Some(nome)) = usize::try_from(eid).ok().and_then(|i| etapa_nome.get(i)) else { continue };
                    let Some(curto) = nome.strip_prefix("recurso.") else { continue };
                    match recursos.get_mut(curto) {
                        Some((melhor_dist, melhor_val)) => {
                            if dist < *melhor_dist {
                                *melhor_dist = dist;
                                *melhor_val = val;
                            }
                        }
                        None => {
                            recursos.insert(curto.to_string(), (dist, val));
                        }
                    }
                }
            }
        }
    }

    junto.sort_by(|a, b| b.duracao_ms.total_cmp(&a.duracao_ms));
    junto.truncate(40);

    let rec_map: serde_json::Map<String, Value> = recursos.into_iter().map(|(k, (_, v))| (k, json!(v))).collect();

    Ok(json!({
        "junto": junto.into_iter().map(CasoItem::em_json).collect::<Vec<_>>(),
        "recursos": rec_map,
    }))
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::telemetria::Evento;

    #[test]
    fn caso_busca_atividade_simultanea_e_recursos_perto_do_termino() {
        let pasta = std::env::temp_dir().join(format!("atelier-teste-janela-caso-{}", std::process::id()));
        std::fs::create_dir(&pasta).unwrap();
        let fim = 1_800_000_000_000;
        let principal = Evento::duracao(fim, "caso", 5000.0, None);
        let inicio = principal.quando;
        let eventos = vec![
            principal,
            Evento::duracao(fim - 3000, "durante", 200.0, None),
            Evento::duracao(fim + 3200, "depois", 200.0, None),
            Evento::duracao(fim + 4000, "atravessa", 12000.0, None),
            Evento::valor(inicio, "recurso.memoria", 100.0),
            Evento::valor(fim, "recurso.memoria", 200.0),
            Evento::valor(fim + 5000, "recurso.memoria", 300.0),
            Evento::valor(fim, "recurso.cpu", 25.0),
        ];

        let resultado = arquivos::gravar(&pasta, "0.4.8", "maquina-a", eventos)
            .map_err(|(_, erro)| erro)
            .and_then(|()| caso(&pasta, inicio, 5000.0));
        std::fs::remove_dir_all(&pasta).unwrap();

        let volta = resultado.unwrap();
        assert_eq!(inicio, fim - 5000);
        let etapas: Vec<_> = volta["junto"].as_array().unwrap().iter()
            .map(|evento| evento["etapa"].as_str().unwrap())
            .collect();
        assert_eq!(etapas, ["atravessa", "caso", "durante"]);
        assert_eq!(volta["recursos"], json!({ "memoria": 200.0, "cpu": 25.0 }));
    }
}
