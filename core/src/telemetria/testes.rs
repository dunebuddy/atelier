use super::*;
use chrono::{Days, Local};

const DIA: i64 = 86_400_000;

fn pasta(nome: &str) -> PathBuf {
    // um apóstrofo no caminho: os literais de SQL têm de aguentar
    let p = std::env::temp_dir().join(format!("atelier-teste-telemetria-d'{nome}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

fn coletor_em(p: &std::path::Path) -> Coletor {
    Coletor::novo(p.to_path_buf(), "0.3.2", "maquina-a", &Config::default())
}

/// Meio-dia de hoje menos `atras` dias, na hora daqui.
fn meio_dia(atras: u64) -> i64 {
    let d = Local::now().date_naive().checked_sub_days(Days::new(atras)).unwrap();
    d.and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).unwrap().timestamp_millis()
}

fn evento(quando: i64, etapa: &str, ms: f64) -> Evento {
    Evento { quando, etapa: etapa.into(), duracao_ms: Some(ms), valor: None, detalhe: None }
}

#[test]
fn buffer_tem_fim_e_conta_o_que_perdeu() {
    let mut b = Buffer::novo(3);
    for i in 0..10 {
        b.por(evento(i, "x", 1.0));
    }
    assert_eq!(b.len(), 3);
    let (lote, perdidos) = b.tirar();
    assert_eq!((lote.iter().map(|e| e.quando).collect::<Vec<_>>(), perdidos), (vec![7, 8, 9], 7));
    assert_eq!(b.len(), 0);

    // a gravação falhou: volta para a frente, sem passar do limite
    b.por(evento(100, "x", 1.0));
    b.devolver(lote);
    let (lote, perdidos) = b.tirar();
    assert_eq!((lote.iter().map(|e| e.quando).collect::<Vec<_>>(), perdidos), (vec![8, 9, 100], 1));
}

#[test]
fn grava_um_arquivo_por_dia_e_acrescenta() {
    let p = pasta("dias");
    let c = coletor_em(&p);
    c.registrar(evento(meio_dia(1), "a", 10.0));
    c.registrar(evento(meio_dia(0), "a", 20.0));
    c.despejar().unwrap();
    c.registrar(evento(meio_dia(0) + 1, "a", 30.0));
    c.despejar().unwrap();
    c.despejar().unwrap();
    let dias = arquivos::listar(&p);
    assert_eq!(dias.len(), 2, "{dias:?}");
    assert_eq!(std::fs::read_dir(&p).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().ends_with(".db")).count(), 2);
    let v = c.geral(&Filtro { de: meio_dia(5), ate: meio_dia(0) + DIA, ..Default::default() }).unwrap();
    assert_eq!(v["etapas"][0]["contagem"], 3);
    assert_eq!(v["dias_gravados"], 2);
    assert_eq!(v["versoes"], serde_json::json!(["0.3.2"]));
    assert_eq!(v["maquinas"], serde_json::json!(["maquina-a"]));
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn arquivo_estragado_fica_de_lado() {
    let p = pasta("estragado");
    let c = coletor_em(&p);
    std::fs::create_dir_all(&p).unwrap();
    let hoje = Local::now().date_naive();
    std::fs::write(p.join(format!("{hoje}.db")), b"isto nao e sqlite").unwrap();
    std::fs::write(p.join(format!("{}.db", hoje.pred_opt().unwrap())), b"nem isto").unwrap();
    c.registrar(evento(meio_dia(0), "a", 10.0));
    c.despejar().unwrap();
    let v = c.geral(&Filtro { de: meio_dia(5), ate: meio_dia(0) + DIA, ..Default::default() }).unwrap();
    assert_eq!(v["etapas"][0]["contagem"], 1);
    assert!(p.join(format!("{hoje}.quebrado")).exists());
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn retencao_apaga_os_dias_velhos() {
    let p = pasta("retencao");
    let c = coletor_em(&p);
    for atras in [0, 1, 6, 7, 40] {
        c.registrar(evento(meio_dia(atras), "a", 1.0));
    }
    c.despejar().unwrap();
    assert_eq!(arquivos::listar(&p).len(), 5);
    c.configurar(&Config { dias: 7, ..Default::default() });
    let ficaram: Vec<_> = arquivos::listar(&p).iter().map(|d| d.data).collect();
    assert_eq!(ficaram, [6, 1, 0].map(|a| arquivos::data_de(meio_dia(a))));
    // passando do tamanho, saem os mais velhos; o de hoje nunca
    assert_eq!(arquivos::limpar(&p, Local::now().date_naive(), 30, 1), 2);
    assert_eq!(arquivos::listar(&p).len(), 1);
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn desligada_nao_anota() {
    let p = pasta("desligada");
    let c = coletor_em(&p);
    c.configurar(&Config { ativa: false, ..Default::default() });
    c.etapa("a", Duration::from_millis(3), None);
    c.despejar().unwrap();
    assert!(arquivos::listar(&p).is_empty());
    let v = c.geral(&Filtro { de: 0, ate: i64::MAX / 2, ..Default::default() }).unwrap();
    assert_eq!(v["etapas"], serde_json::json!([]));
}

#[test]
fn mediana_p95_e_o_que_piorou() {
    let p = pasta("consulta");
    let c = coletor_em(&p);
    // semana anterior: 100 ms; esta semana: 1..=100 ms vezes 3
    for i in 0..10 {
        c.registrar(evento(meio_dia(9) + i, "abrir.documento", 100.0));
    }
    for i in 1..=100 {
        c.registrar(evento(meio_dia(1) + i, "abrir.documento", 3.0 * i as f64));
    }
    c.registrar(Evento::valor(meio_dia(1), "recurso.memoria", 200.0));
    c.registrar(Evento::valor(meio_dia(1) + 1, "recurso.memoria", 300.0));
    c.despejar().unwrap();
    let f = Filtro { de: meio_dia(0) - 7 * DIA, ate: meio_dia(0), ..Default::default() };
    let v = c.geral(&f).unwrap();
    assert_eq!(v["etapas"].as_array().unwrap().len(), 1, "as amostras não são etapa");
    let e = &v["etapas"][0];
    assert_eq!(e["contagem"], 100);
    assert!((e["mediana"].as_f64().unwrap() - 151.5).abs() < 1e-6, "{e}");
    assert!((e["p95"].as_f64().unwrap() - 285.15).abs() < 1e-6, "{e}");
    assert_eq!(e["antes"]["mediana"], 100.0);
    assert!((e["mudou"].as_f64().unwrap() - 0.515).abs() < 1e-6);
    assert_eq!(v["recursos"][0]["memoria"], 250.0);
    assert_eq!(v["recursos"][0]["memoria_pico"], 300.0);

    let s = c.serie(&f, "abrir.documento", "dia").unwrap();
    assert_eq!(s["serie"].as_array().unwrap().len(), 1);
    assert_eq!(s["serie"][0]["contagem"], 100);
    assert_eq!(s["piores"][0]["duracao_ms"], 300.0);
    assert_eq!(s["piores"].as_array().unwrap().len(), 30);
    for grao in ["hora", "semana"] {
        assert!(!c.serie(&f, "abrir.documento", grao).unwrap()["serie"].as_array().unwrap().is_empty());
    }
    // um nome de etapa com aspas não quebra a consulta
    assert_eq!(c.serie(&f, "a' OR '1'='1", "dia").unwrap()["serie"], serde_json::json!([]));

    let k = c.em_volta(meio_dia(1) + 100, 300.0).unwrap();
    assert!(!k["junto"].as_array().unwrap().is_empty());
    assert!(k["recursos"]["memoria"].is_number(), "{k}");

    let outra = c.geral(&Filtro { maquina: Some("outra".into()), ..f }).unwrap();
    assert_eq!(outra["etapas"], serde_json::json!([]));
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn filtrando_a_versao_compara_com_a_anterior() {
    let p = pasta("versao");
    for (versao, ms) in [("0.3.9", 50.0), ("0.3.10", 100.0)] {
        let c = Coletor::novo(p.clone(), versao, "m", &Config::default());
        for i in 0..6 {
            c.registrar(evento(meio_dia(0) + i, "a", ms));
        }
        c.despejar().unwrap();
    }
    let v = coletor_em(&p).geral(&Filtro { de: meio_dia(1), ate: meio_dia(0) + DIA, versao: Some("0.3.10".into()), ..Default::default() }).unwrap();
    assert_eq!(v["comparado_com"]["versao"], "0.3.9");
    assert_eq!(v["etapas"][0]["mudou"], 1.0);
    assert_eq!(v["versoes"], serde_json::json!(["0.3.9", "0.3.10"]));
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn amostra_de_memoria_e_cpu() {
    let mut a = recursos::Amostrador::novo();
    let primeira = a.amostra();
    assert_eq!(primeira.iter().map(|e| e.etapa.as_str()).collect::<Vec<_>>(), ["recurso.memoria", "recurso.memoria_total"]);
    assert!(primeira[0].valor.unwrap() > 1.0);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(a.amostra().len(), 4);
}

#[test]
fn mediana_p95_atravessando_varios_dias() {
    let p = pasta("varios-dias");
    let c = coletor_em(&p);
    // 1..=100 divididos em 4 arquivos de dia diferentes (1..=25, 26..=50, 51..=75, 76..=100)
    for d in 0..4u64 {
        for j in 1..=25 {
            let v = (d as usize * 25 + j) as f64 * 2.0;
            c.registrar(evento(meio_dia(d) + j as i64, "abrir.visao", v));
        }
    }
    // recursos em dois dias com contagens diferentes (1 e 3) para garantir média ponderada, não média de médias
    let base = meio_dia(2);
    c.registrar(Evento::valor(base, "recurso.cpu", 10.0));
    c.registrar(Evento::valor(base + 1_000, "recurso.cpu", 50.0));
    c.registrar(Evento::valor(base + 2_000, "recurso.cpu", 50.0));
    c.registrar(Evento::valor(base + 3_000, "recurso.cpu", 50.0));
    c.despejar().unwrap();
    assert_eq!(arquivos::listar(&p).len(), 4);

    let f = Filtro { de: meio_dia(5), ate: meio_dia(0) + DIA, ..Default::default() };
    let v = c.geral(&f).unwrap();
    let e = &v["etapas"][0];
    assert_eq!(e["contagem"], 100);
    // 2, 4, ..., 200 -> mediana = 101.0, p95 = 190.1, pior = 200.0
    assert!((e["mediana"].as_f64().unwrap() - 101.0).abs() < 1e-6, "{e}");
    assert!((e["p95"].as_f64().unwrap() - 190.1).abs() < 1e-6, "{e}");
    assert_eq!(e["pior"], 200.0);
    assert_eq!(v["recursos"][0]["cpu"], 40.0);
    assert_eq!(v["recursos"][0]["cpu_pico"], 50.0);

    let s = c.serie(&f, "abrir.visao", "dia").unwrap();
    assert_eq!(s["serie"].as_array().unwrap().len(), 4);
    assert_eq!(s["piores"][0]["duracao_ms"], 200.0);
    std::fs::remove_dir_all(&p).unwrap();
}

#[test]
fn resumo_de_sql_sem_conteudo() {
    let s = sql::esqueleto("SELECT id, titulo FROM itens WHERE titulo LIKE '%dívida do João%' AND id IN (?1, ?2, ?3) -- segredo\n LIMIT 50");
    assert_eq!(s, "SELECT id, titulo FROM itens WHERE titulo LIKE ? AND id IN (?) LIMIT ?");
    let s = sql::esqueleto("select nome as joao, \"Minha Coluna\" from tipos t where x = 123.45 /* cpf */");
    for vaza in ["joao", "Minha", "123", "cpf"] {
        assert!(!s.contains(vaza), "{s}");
    }
    assert!(sql::esqueleto(&"SELECT id FROM itens UNION ".repeat(50)).len() <= 200);
}
