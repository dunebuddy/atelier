//! Testes de instrumentação atômica das mutações em `db.rs` e `consultas.rs`
//! (Frente A da Fatia 1 da v0.5.0).

use atelier_core::consultas;
use atelier_core::db;
use atelier_core::sync::aplicador::{aplicar_op_remota, ResultadoAplicacao};
use atelier_core::sync::identidade::{agora_ms, DeviceLocal};
use atelier_core::sync::log::ler_ops_desde;
use rusqlite::Connection;
use serde_json::{json, Value};
use uuid::Uuid;

fn limpar_tabelas_dominio(conn: &Connection) {
    conn.execute_batch(
        "DELETE FROM versoes;
         DELETE FROM notas;
         DELETE FROM itens;
         DELETE FROM modelos;
         DELETE FROM tipo_propriedades;
         DELETE FROM visoes;
         DELETE FROM tipos;
         DELETE FROM propriedades;
         DELETE FROM consultas;
         DELETE FROM sync_ops;
         DELETE FROM sync_tombstones;",
    )
    .unwrap();
}

#[test]
fn mutacoes_db_emitem_sync_ops_props_hlc_seletivo_contexto_causal_e_tombstones() {
    let dev = DeviceLocal::para_teste("dev-frente-a", "linux");
    let conn = db::abrir_em_memoria_com_device(&dev).unwrap();

    // Boot limpo não deve poluir sync_ops
    assert!(ler_ops_desde(&conn, 0, 100).unwrap().is_empty());

    // 1. Tipo, propriedades, associação, modelo e visão
    let tipo = db::criar_tipo(&conn, &json!({ "nome": "Projeto", "icone": "🚀" })).unwrap();
    let p_prio = db::criar_propriedade(
        &conn,
        &json!({ "nome": "Urgência", "especie": "selecao", "opcoes": [{"nome": "Alta", "cor": "red"}, {"nome": "Baixa", "cor": "gray"}] }),
    )
    .unwrap();
    let p_dono = db::criar_propriedade(&conn, &json!({ "nome": "Dono", "especie": "texto" })).unwrap();
    db::tipo_por_propriedade(&conn, tipo, p_prio, &json!({})).unwrap();
    db::tipo_por_propriedade(&conn, tipo, p_dono, &json!({})).unwrap();
    let _modelo = db::criar_modelo(
        &conn,
        &json!({ "tipo_id": tipo, "nome": "Padrão", "corpo": "Base", "padrao": true }),
    )
    .unwrap();
    let visao = db::criar_visao(
        &conn,
        &json!({ "nome": "Projetos ativos", "layout": "lista", "filtro": { "tipos": [tipo] } }),
    )
    .unwrap();
    db::atualizar_visao(&conn, visao, &json!({ "icone": "📌" })).unwrap();

    // 2. Criar item com 2 propriedades
    let item = db::criar_item(
        &conn,
        &json!({
            "titulo": "Migrar sync",
            "tipo_id": tipo,
            "corpo": "Linha 1\nLinha 2",
            "props": {
                p_prio.to_string(): "Baixa",
                p_dono.to_string(): "Paulo"
            },
            "autor": "Paulo"
        }),
    )
    .unwrap();

    let (hlc_item_v1, phlc_v1_str): (String, String) = conn
        .query_row("SELECT hlc, props_hlc FROM itens WHERE id = ?", [item], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let phlc_v1: Value = serde_json::from_str(&phlc_v1_str).unwrap();
    assert!(!hlc_item_v1.is_empty());
    assert!(phlc_v1[p_prio.to_string()].is_string());
    assert!(phlc_v1[p_dono.to_string()].is_string());

    let seq_antes_upd = ler_ops_desde(&conn, 0, 1000).unwrap().last().unwrap().seq;

    // 3. Atualizar apenas 1 propriedade: props_hlc seletivo + contexto_causal
    db::atualizar_item(
        &conn,
        item,
        &json!({
            "props": { p_prio.to_string(): "Alta" },
            "autor": "Claude"
        }),
    )
    .unwrap();

    let (hlc_item_v2, phlc_v2_str): (String, String) = conn
        .query_row("SELECT hlc, props_hlc FROM itens WHERE id = ?", [item], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let phlc_v2: Value = serde_json::from_str(&phlc_v2_str).unwrap();
    assert!(hlc_item_v2 > hlc_item_v1);
    assert_ne!(
        phlc_v2[p_prio.to_string()],
        phlc_v1[p_prio.to_string()],
        "propriedade alterada deve receber novo HLC"
    );
    assert_eq!(
        phlc_v2[p_dono.to_string()],
        phlc_v1[p_dono.to_string()],
        "propriedade inalterada deve preservar o HLC antigo"
    );

    let ops_upd = ler_ops_desde(&conn, seq_antes_upd, 100).unwrap();
    let op_item_upd = ops_upd
        .iter()
        .find(|o| o.tabela == "itens" && o.tipo_op == "upsert")
        .expect("deve ter emitido upsert do item");
    assert_eq!(op_item_upd.device_id, "dev-frente-a");
    assert_eq!(op_item_upd.contexto_causal["hlc_anterior"], json!(hlc_item_v1));
    assert_eq!(op_item_upd.contexto_causal["device_anterior"], json!("dev-frente-a"));

    // 4. Anotar, editar nota (gera versão de nota) e editar trecho (gera versão de item)
    let nota = db::anotar(&conn, item, "Primeira anotação", "Paulo").unwrap();
    db::editar_nota(&conn, nota, "Anotação revisada", "Paulo").unwrap();
    db::editar_trecho(&conn, item, &[("Linha 2".into(), "Linha 2 editada".into(), false)], "Claude").unwrap();

    let todas = ler_ops_desde(&conn, 0, 1000).unwrap();
    assert!(todas.iter().all(|o| o.device_id == "dev-frente-a"));
    assert!(todas.iter().any(|o| o.tabela == "versoes" && o.payload["alvo"] == "nota"));
    assert!(todas.iter().any(|o| o.tabela == "versoes" && o.payload["alvo"] == "item"));

    // 5. Soft-delete + apagar_de_vez deve emitir tombstones para item, notas e versões
    let item_uuid: String = conn
        .query_row("SELECT uuid FROM itens WHERE id = ?", [item], |r| r.get(0))
        .unwrap();
    let nota_uuid: String = conn
        .query_row("SELECT uuid FROM notas WHERE id = ?", [nota], |r| r.get(0))
        .unwrap();
    db::apagar_item(&conn, item, "Paulo").unwrap();
    let seq_antes_del = ler_ops_desde(&conn, 0, 1000).unwrap().last().unwrap().seq;
    db::apagar_de_vez(&conn, item).unwrap();

    let ops_del = ler_ops_desde(&conn, seq_antes_del, 100).unwrap();
    assert!(ops_del
        .iter()
        .any(|o| o.tabela == "itens" && o.tipo_op == "tombstone" && o.entidade_uuid == item_uuid));
    assert!(ops_del
        .iter()
        .any(|o| o.tabela == "notas" && o.tipo_op == "tombstone" && o.entidade_uuid == nota_uuid));
    assert!(ops_del.iter().any(|o| o.tabela == "versoes" && o.tipo_op == "tombstone"));

    let tomb_item: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_tombstones WHERE tabela = 'itens' AND entidade_uuid = ?",
            [&item_uuid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tomb_item, 1);

    // 6. Consultas: salvar (create + update) e apagar (tombstone)
    let cid = consultas::salvar(&conn, None, "Abertos", "SELECT codigo, titulo FROM documentos").unwrap();
    let (c_uuid, c_hlc1): (String, String) = conn
        .query_row("SELECT uuid, hlc FROM consultas WHERE id = ?", [cid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let seq_c = ler_ops_desde(&conn, 0, 1000).unwrap().last().unwrap().seq;
    consultas::salvar(&conn, Some(cid), "Abertos v2", "SELECT codigo FROM documentos").unwrap();
    let ops_c_upd = ler_ops_desde(&conn, seq_c, 10).unwrap();
    assert_eq!(ops_c_upd.len(), 1);
    assert_eq!(ops_c_upd[0].tabela, "consultas");
    assert_eq!(ops_c_upd[0].contexto_causal["hlc_anterior"], json!(c_hlc1));

    consultas::apagar(&conn, cid).unwrap();
    let tomb_c: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_tombstones WHERE tabela = 'consultas' AND entidade_uuid = ?",
            [&c_uuid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tomb_c, 1);
}

#[test]
fn ponta_a_ponta_replica_a_para_replica_b_via_aplicar_op_remota() {
    let dev_a = DeviceLocal::para_teste("replica-a", "linux");
    let dev_b = DeviceLocal::para_teste("replica-b", "windows");
    let conn_a = db::abrir_em_memoria_com_device(&dev_a).unwrap();
    let conn_b = db::abrir_em_memoria_com_device(&dev_b).unwrap();

    // Ambas começam completamente vazias para validar replicação 100% via sync_ops
    limpar_tabelas_dominio(&conn_a);
    limpar_tabelas_dominio(&conn_b);

    // Mutações reais na réplica A usando db::* e consultas::*
    let p_status = db::criar_propriedade(
        &conn_a,
        &json!({
            "nome": "Status",
            "especie": "status",
            "opcoes": [{"nome": "Aberto", "cor": "blue"}, {"nome": "Fechado", "cor": "green", "historico": true}]
        }),
    )
    .unwrap();
    let p_tags = db::criar_propriedade(
        &conn_a,
        &json!({ "nome": "Tags", "especie": "multisselecao", "opcoes": [{"nome": "sync", "cor": "purple"}] }),
    )
    .unwrap();
    let p_rel = db::criar_propriedade(
        &conn_a,
        &json!({ "nome": "Pai", "especie": "relacao", "config": { "inverso": "Filhos", "um_so": true } }),
    )
    .unwrap();

    let tipo = db::criar_tipo(&conn_a, &json!({ "nome": "Tarefa", "icone": "✅" })).unwrap();
    db::atualizar_tipo(&conn_a, tipo, &json!({ "cor": "blue" })).unwrap();
    db::tipo_por_propriedade(&conn_a, tipo, p_tags, &json!({})).unwrap();
    db::tipo_por_propriedade(&conn_a, tipo, p_rel, &json!({})).unwrap();

    let modelo = db::criar_modelo(
        &conn_a,
        &json!({
            "tipo_id": tipo,
            "nome": "Tarefa padrão",
            "titulo": "",
            "corpo": "## Passos\n- [ ] Um",
            "props": { p_status.to_string(): "A fazer" },
            "padrao": true
        }),
    )
    .unwrap();
    db::atualizar_modelo(&conn_a, modelo, &json!({ "titulo": "Nova tarefa" })).unwrap();

    let visao = db::criar_visao(
        &conn_a,
        &json!({
            "nome": "Kanban Tarefas",
            "layout": "kanban",
            "filtro": { "tipos": [tipo] },
            "config": { "agrupar_por": p_status }
        }),
    )
    .unwrap();

    let pai_id = db::criar_item(
        &conn_a,
        &json!({
            "titulo": "Épico Sync",
            "tipo_id": tipo,
            "corpo": "Descrição inicial",
            "props": { p_tags.to_string(): ["sync"] },
            "autor": "Paulo"
        }),
    )
    .unwrap();
    let filho_id = db::criar_item(
        &conn_a,
        &json!({
            "titulo": "Instrumentar db.rs",
            "tipo_id": tipo,
            "props": { p_status.to_string(): "Em andamento" },
            "autor": "Claude"
        }),
    )
    .unwrap();
    db::ligar(&conn_a, filho_id, p_rel, pai_id, false, "Claude").unwrap();
    db::atualizar_item(&conn_a, pai_id, &json!({ "favorito": true, "autor": "Paulo" })).unwrap();
    db::atualizar_item(&conn_a, pai_id, &json!({ "corpo": "Descrição atualizada", "autor": "Paulo" })).unwrap();
    let nota_id = db::anotar(&conn_a, pai_id, "Nota inicial", "Paulo").unwrap();
    db::editar_nota(&conn_a, nota_id, "Nota final editada", "Paulo").unwrap();
    db::mudar_opcao(&conn_a, None, p_tags, "sync", &json!({ "nome": "p2p" })).unwrap();

    let consulta_id = consultas::salvar(
        &conn_a,
        None,
        "Todas tarefas",
        "SELECT codigo, titulo FROM documentos WHERE tipo = 'Tarefa'",
    )
    .unwrap();

    // Replica todas as ops de A para B via aplicador
    let ops = ler_ops_desde(&conn_a, 0, 1000).unwrap();
    assert!(!ops.is_empty());
    let mut ultimo_seq = 0;
    for op in &ops {
        ultimo_seq = op.seq;
        let res = aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
        assert!(
            matches!(res, ResultadoAplicacao::Aplicada { .. }),
            "op {} ({} {}) deveria aplicar direto, veio {:?}",
            op.seq,
            op.tabela,
            op.tipo_op,
            res
        );
    }

    // Conferência fiel na réplica B
    let esq_a = db::esquema(&conn_a).unwrap();
    let esq_b = db::esquema(&conn_b).unwrap();
    assert_eq!(esq_b["tipos"].as_array().unwrap().len(), esq_a["tipos"].as_array().unwrap().len());
    assert_eq!(esq_b["tipos"][0]["nome"], "Tarefa");
    assert_eq!(esq_b["tipos"][0]["cor"], "blue");
    assert_eq!(
        esq_b["propriedades"].as_array().unwrap().len(),
        esq_a["propriedades"].as_array().unwrap().len()
    );
    assert_eq!(esq_b["modelos"].as_array().unwrap().len(), 1);
    assert_eq!(esq_b["modelos"][0]["titulo"], "Nova tarefa");
    assert_eq!(esq_b["modelos"][0]["padrao"], true);

    let visoes_a = db::listar_visoes(&conn_a).unwrap();
    let visoes_b = db::listar_visoes(&conn_b).unwrap();
    assert_eq!(visoes_b.len(), visoes_a.len());
    assert!(visoes_b.iter().any(|v| v.nome == "Kanban Tarefas" && v.layout == "kanban"));

    let pai_a = db::ler_item(&conn_a, pai_id).unwrap();
    let pai_b_id = db::id_por_codigo(&conn_b, &pai_a.codigo).unwrap();
    let pai_b = db::ler_item(&conn_b, pai_b_id).unwrap();
    assert_eq!(pai_b.titulo, "Épico Sync");
    assert_eq!(pai_b.corpo.as_deref(), Some("Descrição atualizada"));
    assert!(pai_b.favorito);

    // Confere propriedade renomeada ("sync" -> "p2p") e props_hlc populado em B
    let p_tags_b = db::prop_por_nome_ou_id(&conn_b, &json!("Tags")).unwrap();
    assert_eq!(pai_b.props[p_tags_b.to_string()], json!(["p2p"]));
    let phlc_b: Value = serde_json::from_str(
        &conn_b
            .query_row("SELECT props_hlc FROM itens WHERE id = ?", [pai_b_id], |r| r.get::<_, String>(0))
            .unwrap(),
    )
    .unwrap();
    assert!(phlc_b[p_tags_b.to_string()].is_string());

    // Notas e versões replicadas
    let notas_b = pai_b.notas.as_ref().unwrap();
    assert!(notas_b.iter().any(|n| n.texto == "Nota final editada" && n.editado_em.is_some()));
    let versoes_item_b = db::versoes(&conn_b, "item", pai_b_id).unwrap();
    assert!(versoes_item_b.iter().any(|v| v.conteudo == "Descrição inicial"));
    let nota_b_id = notas_b.iter().find(|n| n.texto == "Nota final editada").unwrap().id;
    let versoes_nota_b = db::versoes(&conn_b, "nota", nota_b_id).unwrap();
    assert!(versoes_nota_b.iter().any(|v| v.conteudo == "Nota inicial"));

    // Consultas replicadas
    let consultas_b = consultas::listar(&conn_b).unwrap();
    assert_eq!(consultas_b.len(), 1);
    assert_eq!(consultas_b[0]["nome"], "Todas tarefas");

    // Fase 2: exclusões (visão, consulta, item na lixeira + apagar_de_vez) replicam como tombstones
    db::apagar_visao(&conn_a, visao).unwrap();
    consultas::apagar(&conn_a, consulta_id).unwrap();
    db::apagar_item(&conn_a, filho_id, "Paulo").unwrap();
    db::apagar_de_vez(&conn_a, filho_id).unwrap();

    let ops_fase2 = ler_ops_desde(&conn_a, ultimo_seq, 1000).unwrap();
    assert!(!ops_fase2.is_empty());
    for op in &ops_fase2 {
        let res = aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(res, ResultadoAplicacao::Aplicada { .. }), "{res:?}");
    }

    assert!(!db::listar_visoes(&conn_b).unwrap().iter().any(|v| v.nome == "Kanban Tarefas"));
    assert!(consultas::listar(&conn_b).unwrap().is_empty());
    let qtd_itens_b: i64 = conn_b.query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0)).unwrap();
    assert_eq!(qtd_itens_b, 1, "apenas o item pai deve permanecer em B");
}

#[test]
fn abrir_com_device_em_disco_sem_tempestade_no_boot_e_multi_conexao() {
    let dir = std::env::temp_dir().join(format!("atelier-sync-frente-a-{}", Uuid::new_v4()));
    let caminho = dir.join("atelier.db");
    let dev = DeviceLocal::para_teste("dev-disco-1", "linux");

    {
        let conn1 = db::abrir_com_device(&caminho, &dev).unwrap();
        // Boot de bancada nova (com limpar_marca_historico + limpar_sementes) não emite tempestade de ops
        assert!(
            ler_ops_desde(&conn1, 0, 100).unwrap().is_empty(),
            "boot em disco não deve gerar tempestade de sync_ops"
        );

        // Segunda conexão no mesmo arquivo (simula processo separado atelier-mcp)
        let conn2 = db::abrir_com_device(&caminho, &dev).unwrap();
        let id = db::criar_item(&conn2, &json!({ "titulo": "Criado pelo MCP", "autor": "Claude" })).unwrap();
        consultas::salvar(&conn2, None, "Do MCP", "SELECT codigo FROM documentos").unwrap();

        // Primeira conexão enxerga imediatamente o item, a consulta e as sync_ops
        let it = db::ler_item(&conn1, id).unwrap();
        assert_eq!(it.titulo, "Criado pelo MCP");
        let ops = ler_ops_desde(&conn1, 0, 100).unwrap();
        assert!(ops.iter().any(|o| o.tabela == "itens" && o.device_id == "dev-disco-1"));
        assert!(ops.iter().any(|o| o.tabela == "notas" && o.device_id == "dev-disco-1"));
        assert!(ops.iter().any(|o| o.tabela == "consultas" && o.device_id == "dev-disco-1"));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_apagar_propriedade_e_tipo_limpa_modelos_visoes_e_props_sem_quebrar_escrita_local() {
    let dev = DeviceLocal::para_teste("dev-c1", "linux");
    let conn = db::abrir_em_memoria_com_device(&dev).unwrap();

    let t1 = db::criar_tipo(&conn, &json!({ "nome": "TipoA" })).unwrap();
    let t2 = db::criar_tipo(&conn, &json!({ "nome": "TipoB" })).unwrap();
    let p1 = db::criar_propriedade(&conn, &json!({ "nome": "PropA", "especie": "texto" })).unwrap();
    let p2 = db::criar_propriedade(
        &conn,
        &json!({ "nome": "PropLista", "especie": "lista", "config": { "tipos": [t1, t2], "relacao": p1, "ordenar": p1 } }),
    )
    .unwrap();
    let mod_id = db::criar_modelo(
        &conn,
        &json!({ "tipo_id": t2, "nome": "ModB", "props": { p1.to_string(): "v1" } }),
    )
    .unwrap();
    let vis_id = db::criar_visao(
        &conn,
        &json!({
            "nome": "VisaoMista",
            "layout": "tabela",
            "filtro": { "tipos": [t1, t2], "props": { p1.to_string(): ["v1"] }, "livres": [p1] },
            "config": {
                "agrupar_por": p1,
                "colunas": [p1],
                "larguras": { "titulo": 200, p1.to_string(): 140 },
                "ordenar": { "prop": p1, "asc": true },
                "arvore": { "prop": p1, "sentido": "aponta" },
                "secoes": [{ "titulo": "S1", "filtro": { "tipos": [t1, t2], "props": { p1.to_string(): ["v1"] } } }]
            }
        }),
    )
    .unwrap();
    let item_id = db::criar_item(&conn, &json!({ "titulo": "Doc", "tipo_id": t2, "props": { p1.to_string(): "x" } })).unwrap();

    // Apaga p1 e t1: todas as referências em modelos, visões, propriedades e itens devem ser limpas
    db::apagar_propriedade(&conn, p1).unwrap();
    db::apagar_tipo(&conn, t1).unwrap();

    // Escritas locais posteriores NÃO podem falhar por causa de referências órfãs
    db::atualizar_item(&conn, item_id, &json!({ "titulo": "Doc editado" })).unwrap();
    db::atualizar_modelo(&conn, mod_id, &json!({ "nome": "ModB editado" })).unwrap();
    db::atualizar_visao(&conn, vis_id, &json!({ "icone": "⭐" })).unwrap();
    db::atualizar_propriedade(&conn, p2, &json!({ "nome": "PropLista2" })).unwrap();

    let m_props: String = conn.query_row("SELECT props FROM modelos WHERE id = ?", [mod_id], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&m_props).unwrap(), json!({}));

    let (vf, vc): (String, String) = conn
        .query_row("SELECT filtro, config FROM visoes WHERE id = ?", [vis_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    let vfv: Value = serde_json::from_str(&vf).unwrap();
    let vcv: Value = serde_json::from_str(&vc).unwrap();
    assert_eq!(vfv["tipos"], json!([t2]));
    assert_eq!(vfv["props"], json!({}));
    assert_eq!(vfv["livres"], json!([]));
    assert!(vcv.get("agrupar_por").is_none());
    assert_eq!(vcv["colunas"], json!([]));
    assert!(vcv.get("ordenar").is_none());
    assert!(vcv.get("arvore").is_none());
    assert_eq!(vcv["secoes"][0]["filtro"]["tipos"], json!([t2]));

    let p2_cfg: String = conn.query_row("SELECT config FROM propriedades WHERE id = ?", [p2], |r| r.get(0)).unwrap();
    let p2v: Value = serde_json::from_str(&p2_cfg).unwrap();
    assert_eq!(p2v["tipos"], json!([t2]));
    assert!(p2v.get("relacao").is_none());
    assert!(p2v.get("ordenar").is_none());
}

#[test]
fn m1_e_m5_contexto_unificado_conversa_sem_ruido_local_e_recuperacao_streaming() {
    use atelier_core::conversa::banco as cbanco;

    let dev = DeviceLocal::para_teste("dev-unificado-m1", "linux");
    let conn = db::abrir_em_memoria_com_device(&dev).unwrap();

    let item_id = db::criar_item(&conn, &json!({ "titulo": "Doc M1" })).unwrap();
    let conv_id = cbanco::criar(&conn, Some(item_id), "claude", Some("/tmp/repo"), "Conv M1", &json!({})).unwrap();

    // M1: todos os sync_ops de db e conversa::banco usam o MESMO device_id de _sync_ctx
    let ops_ini = ler_ops_desde(&conn, 0, 100).unwrap();
    assert!(!ops_ini.is_empty());
    for op in &ops_ini {
        assert_eq!(op.device_id, "dev-unificado-m1", "device_id divergente em {}: {}", op.tabela, op.device_id);
    }
    let mand_dev: String = conn
        .query_row("SELECT mandatario_device_id FROM conversas WHERE id = ?", [conv_id], |r| r.get(0))
        .unwrap();
    assert_eq!(mand_dev, "dev-unificado-m1");

    // M5a: banco::gravar alterando APENAS campos locais (sessao, sessao_agente, cwd, yolo + atualizada_em)
    // grava no SQLite SEM emitir sync_ops!
    let seq_antes = ler_ops_desde(&conn, 0, 1000).unwrap().last().unwrap().seq;
    let mut linha = cbanco::ler(&conn, conv_id).unwrap();
    linha.sessao = Some("sid-local-123".into());
    linha.sessao_agente = Some("claude".into());
    linha.cwd = Some("/outro/dir/local".into());
    linha.yolo = !linha.yolo;
    linha.atualizada_em = db::agora();
    cbanco::gravar(&conn, &linha).unwrap();

    let ops_local = ler_ops_desde(&conn, seq_antes, 100).unwrap();
    assert!(ops_local.is_empty(), "mudança apenas em campos locais não deve emitir sync_ops: {ops_local:?}");
    let l_lida = cbanco::ler(&conn, conv_id).unwrap();
    assert_eq!(l_lida.sessao.as_deref(), Some("sid-local-123"));
    assert_eq!(l_lida.cwd.as_deref(), Some("/outro/dir/local"));

    // Alterar título (sincronizável) DEVE emitir sync_ops
    let mut linha2 = l_lida;
    linha2.titulo = "Conv M1 renomeada".into();
    cbanco::gravar(&conn, &linha2).unwrap();
    let ops_tit = ler_ops_desde(&conn, seq_antes, 100).unwrap();
    assert_eq!(ops_tit.len(), 1);
    assert_eq!(ops_tit[0].tabela, "conversas");
    assert_eq!(ops_tit[0].device_id, "dev-unificado-m1");

    // M5b: evento gravado em streaming (emitir_sync = false) tem evento_uuid, 0 sync_ops,
    // e recuperação pós-crash (`finalizar_eventos_pendentes_sync`) fecha e emite exatamente 1 sync_op.
    let seq_ev = ops_tit[0].seq;
    cbanco::gravar_evento_com_sync(
        &conn,
        conv_id,
        0,
        &json!({ "tipo": "ferramenta", "id": "tc-1", "status": "in_progress", "saida": "parcial", "hora": "2026-06-01" }),
        false,
    )
    .unwrap();
    let (ev_uuid_1, ev_hlc_1): (Option<String>, String) = conn
        .query_row(
            "SELECT evento_uuid, hlc FROM conversa_eventos WHERE conversa_id = ?1 AND seq = 0",
            [conv_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(ev_uuid_1.as_deref().is_some_and(|s| !s.is_empty()), "evento em streaming deve manter evento_uuid preenchido");
    assert!(ev_hlc_1.is_empty(), "evento em streaming não deve ter hlc ainda");
    assert!(ler_ops_desde(&conn, seq_ev, 100).unwrap().is_empty(), "streaming não pode emitir sync_ops");

    // Simula recuperação pós-crash ao reabrir a conversa
    let fechados = cbanco::finalizar_eventos_pendentes_sync(&conn, conv_id).unwrap();
    assert_eq!(fechados, 1);
    let ops_rec = ler_ops_desde(&conn, seq_ev, 100).unwrap();
    assert_eq!(ops_rec.len(), 1);
    assert_eq!(ops_rec[0].tabela, "conversa_eventos");
    assert_eq!(ops_rec[0].entidade_uuid, ev_uuid_1.unwrap());
    assert_eq!(ops_rec[0].device_id, "dev-unificado-m1");
    // Chamar de novo é idempotente (0 pendentes)
    assert_eq!(cbanco::finalizar_eventos_pendentes_sync(&conn, conv_id).unwrap(), 0);
}

#[test]
fn conflitos_texto_listar_dispensar_restaurar_e_convergir() {
    let dev_a = DeviceLocal::para_teste("dev-conf-a", "linux");
    let dev_b = DeviceLocal::para_teste("dev-conf-b", "windows");
    let conn_a = db::abrir_em_memoria_com_device(&dev_a).unwrap();
    let conn_b = db::abrir_em_memoria_com_device(&dev_b).unwrap();

    // 1. Cria documento e nota em A e replica para B
    let item_a = db::criar_item(&conn_a, &json!({
        "titulo": "Doc concorrente",
        "corpo": "Base comum",
        "modelo_id": null,
    }))
    .unwrap();
    let nota_a = db::anotar(&conn_a, item_a, "Nota base", "Paulo").unwrap();

    let ops_init = ler_ops_desde(&conn_a, 0, 100).unwrap();
    let seq_a_0 = ops_init.last().unwrap().seq;
    for op in &ops_init {
        let r = aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }), "{r:?}");
    }
    let seq_b_0 = ler_ops_desde(&conn_b, 0, 100).unwrap().last().map(|o| o.seq).unwrap_or(0);

    let item_b: i64 = conn_b
        .query_row("SELECT id FROM itens WHERE titulo = 'Doc concorrente'", [], |r| r.get(0))
        .unwrap();
    let nota_b: i64 = conn_b
        .query_row("SELECT id FROM notas WHERE item_id = ?1 AND texto = 'Nota base'", [item_b], |r| r.get(0))
        .unwrap();

    // 2. Edições concorrentes offline em A e B no corpo do item e na nota
    db::atualizar_item(&conn_a, item_a, &json!({ "corpo": "Versao de A", "autor": "Paulo" })).unwrap();
    db::editar_nota(&conn_a, nota_a, "Nota editada em A", "Paulo").unwrap();

    db::atualizar_item(&conn_b, item_b, &json!({ "corpo": "Versao de B", "autor": "Paulo" })).unwrap();
    db::editar_nota(&conn_b, nota_b, "Nota editada em B", "Paulo").unwrap();

    // 3. Troca de ops concorrentes A <-> B
    let ops_a_conc = ler_ops_desde(&conn_a, seq_a_0, 100).unwrap();
    let ops_b_conc = ler_ops_desde(&conn_b, seq_b_0, 100).unwrap();
    let mut seq_a = ops_a_conc.last().unwrap().seq;
    let mut seq_b = ops_b_conc.last().unwrap().seq;

    for op in &ops_a_conc {
        aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
    }
    for op in &ops_b_conc {
        aplicar_op_remota(&conn_a, op, &dev_a, agora_ms(), None).unwrap();
    }
    seq_a = ler_ops_desde(&conn_a, seq_a, 100).unwrap().last().map(|o| o.seq).unwrap_or(seq_a);
    let _ = seq_b;

    // 4. Ambas as réplicas detectam 2 conflitos (1 do item, 1 da nota)
    let conf_a = db::listar_conflitos_texto(&conn_a).unwrap();
    let conf_b = db::listar_conflitos_texto(&conn_b).unwrap();
    assert_eq!(conf_a.len(), 2, "A deve listar 2 conflitos (item + nota): {conf_a:?}");
    assert_eq!(conf_b.len(), 2, "B deve listar 2 conflitos (item + nota): {conf_b:?}");

    let lido_a = db::ler_item(&conn_a, item_a).unwrap();
    assert_eq!(lido_a.conflitos_count, 2);
    assert!(lido_a.notas.as_ref().unwrap().iter().any(|n| n.id == nota_a && n.tem_conflito));
    assert_eq!(db::listar_itens(&conn_a, &db::Filtro::default()).unwrap()[0].conflitos_count, 2);

    // 5. Dispensar o conflito da nota em A: preserva texto no histórico e propaga conflito=0 para B
    let conf_nota_a = conf_a.iter().find(|c| c.alvo == "nota").unwrap();
    let conteudo_nota_conf = conf_nota_a.conteudo.clone();
    db::dispensar_conflito_versao(&conn_a, conf_nota_a.id).unwrap();

    // Erro NaoEncontrado para versão inexistente
    assert!(matches!(db::dispensar_conflito_versao(&conn_a, 999_999), Err(db::Erro::NaoEncontrado(_))));

    // Versão preservada no histórico de A com conflito = false
    let vs_nota_a = db::versoes(&conn_a, "nota", nota_a).unwrap();
    assert!(vs_nota_a.iter().any(|v| v.id == conf_nota_a.id && !v.conflito && v.conteudo == conteudo_nota_conf));
    assert_eq!(db::listar_conflitos_texto(&conn_a).unwrap().len(), 1);
    assert!(!db::ler_item(&conn_a, item_a).unwrap().notas.unwrap().into_iter().find(|n| n.id == nota_a).unwrap().tem_conflito);

    // Replica a dispensa A -> B
    let ops_dispensa = ler_ops_desde(&conn_a, seq_a, 100).unwrap();
    assert!(ops_dispensa.iter().any(|o| o.tabela == "versoes" && o.tipo_op == "upsert"));
    seq_a = ops_dispensa.last().unwrap().seq;
    for op in &ops_dispensa {
        let r = aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }), "{r:?}");
    }
    assert_eq!(db::listar_conflitos_texto(&conn_b).unwrap().len(), 1, "dispensa deve limpar conflito em B");
    assert!(!db::ler_item(&conn_b, item_b).unwrap().notas.unwrap().into_iter().find(|n| n.id == nota_b).unwrap().tem_conflito);

    // 6. Restaurar o conflito do item em A: atualiza corpo, limpa conflito=0 e converge em B
    let conf_item_a = db::listar_conflitos_texto(&conn_a).unwrap().into_iter().find(|c| c.alvo == "item").unwrap();
    let texto_restaurado = conf_item_a.conteudo.clone();
    db::restaurar_versao(&conn_a, conf_item_a.id, "Paulo").unwrap();

    assert_eq!(db::ler_item(&conn_a, item_a).unwrap().corpo.as_deref(), Some(texto_restaurado.as_str()));
    assert_eq!(db::ler_item(&conn_a, item_a).unwrap().conflitos_count, 0);
    assert!(db::listar_conflitos_texto(&conn_a).unwrap().is_empty());

    let ops_rest = ler_ops_desde(&conn_a, seq_a, 100).unwrap();
    assert!(ops_rest.iter().any(|o| o.tabela == "versoes" && o.tipo_op == "upsert"));
    for op in &ops_rest {
        let r = aplicar_op_remota(&conn_b, op, &dev_b, agora_ms(), None).unwrap();
        assert!(matches!(r, ResultadoAplicacao::Aplicada { .. }), "{r:?}");
    }
    let lido_b_final = db::ler_item(&conn_b, item_b).unwrap();
    assert_eq!(lido_b_final.corpo.as_deref(), Some(texto_restaurado.as_str()));
    assert_eq!(lido_b_final.conflitos_count, 0);
    assert!(db::listar_conflitos_texto(&conn_b).unwrap().is_empty());
    seq_b = ler_ops_desde(&conn_b, 0, 1000).unwrap().len() as i64;
    assert!(seq_b > 0);
}
