use atelier_core::conversa::chat::{banco, sync::*};
use atelier_core::sync::DeviceLocal;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Replica {
    c: Connection,
    device: DeviceLocal,
}

impl Replica {
    fn nova(nome: &str) -> Self {
        let device = DeviceLocal::para_teste(nome, "linux");
        let c = banco::abrir_com_device(Path::new(":memory:"), &device).unwrap();
        Self { c, device }
    }

    fn ops(&self, escopo: &str) -> Vec<ChatSyncOp> {
        listar_ops_canal_desde(&self.c, escopo, 0, 1000).unwrap()
    }

    fn receber(&self, op: &ChatSyncOp) -> ResultadoAplicacaoChat {
        aplicar_op_remota(&self.c, &self.device.device_id, &op.device_id, op).unwrap()
    }

    fn receber_todas(&self, ops: impl IntoIterator<Item = ChatSyncOp>) {
        for op in ops {
            self.receber(&op);
        }
    }

    fn agente(&self, caminho: &str, numero: i64, papel: &str) -> (i64, String) {
        banco::transacao_local(&self.c, |c| {
            let a = banco::conhecer(c, caminho, numero, "ontem", "Revisão", "claude")?;
            banco::entrar(c, 1, a.id)?;
            banco::definir_papel(c, &a, papel, |_| false)?;
            Ok((
                a.id,
                c.query_row("SELECT uuid FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?,
            ))
        })
        .unwrap()
    }
}

fn escopo(c: &Connection, canal: i64) -> String {
    c.query_row("SELECT uuid FROM canais WHERE id = ?", [canal], |r| r.get(0))
        .unwrap()
}

fn escalar<T: rusqlite::types::FromSql>(c: &Connection, sql: &str) -> T {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn alterar(op: &ChatSyncOp, nome: &str, hlc: &str, campos: Value) -> ChatSyncOp {
    let mut p: Value = serde_json::from_str(&op.payload_json).unwrap();
    p.as_object_mut().unwrap().extend(campos.as_object().unwrap().clone());
    ChatSyncOp {
        op_id: format!("{}:{nome}", op.op_id),
        hlc: hlc.into(),
        payload_json: p.to_string(),
        ..op.clone()
    }
}

struct PastaTeste(PathBuf);

impl PastaTeste {
    fn nova() -> Self {
        let p = std::env::temp_dir().join(format!("atelier-chat-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}

impl Drop for PastaTeste {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn migra_v1_populado_preservando_as_referencias() {
    let pasta = PastaTeste::nova();
    let caminho = pasta.0.join("chat.db");
    let workspace = pasta.0.join("casa");
    std::fs::create_dir(&workspace).unwrap();
    let at = Connection::open(workspace.join("atelier.db")).unwrap();
    at.execute_batch(
        "CREATE TABLE sync_meta (chave TEXT, valor TEXT);
         INSERT INTO sync_meta VALUES ('bancada_id','bancada-compartilhada');
         CREATE TABLE conversas (id INTEGER, uuid TEXT, criada_em TEXT);
         INSERT INTO conversas VALUES (12, 'conversa-compartilhada', 'ontem');",
    )
    .unwrap();

    let c = Connection::open(&caminho).unwrap();
    let fonte = include_str!("../src/conversa/chat/banco.rs");
    let v1 = fonte
        .split_once("const MIGRACOES")
        .unwrap()
        .1
        .split_once("r#\"")
        .unwrap()
        .1
        .split_once("\"#,")
        .unwrap()
        .0;
    c.execute_batch(v1).unwrap();
    c.execute("INSERT INTO bancadas VALUES (?, 'casa')", [workspace.to_str().unwrap()])
        .unwrap();
    c.execute(
        "INSERT INTO agentes(id, endereco, bancada, conversa, nascida, passou, nome, papel) VALUES (7, 'casa/12', ?, 12, 'ontem', 1, 'Revisão', 'Revisor')",
        [workspace.to_str().unwrap()],
    ).unwrap();
    c.execute_batch(
        "PRAGMA user_version = 1;
         INSERT INTO canais(id, especie, nome, criado_em, criado_por, visto, vezes_vistas, vezes_lembradas)
         VALUES (3, 'canal', 'legado', 'ontem', 7, 10, 8, 9);
         INSERT INTO membros(canal, agente, visto, orientado) VALUES (3, 7, 10, 'sessao-local');
         INSERT INTO mensagens(id, canal, autor, texto, criada_em) VALUES
            (10, 3, NULL, 'Oi @casa/12', 'ontem'), (11, 3, 7, 'Pronto', 'hoje');
         INSERT INTO chamados(id, mensagem, agente, estado, resposta) VALUES (20, 10, 7, 'respondido', 11);",
    )
    .unwrap();
    drop(c);

    let dispositivo = DeviceLocal::para_teste("dev-A", "linux");
    let c = banco::abrir_com_device(&caminho, &dispositivo).unwrap();
    assert_eq!(escalar::<i64>(&c, "PRAGMA user_version"), 3);
    assert_eq!(escopo(&c, 1), CANAL_GERAL_UUID);
    let canal_uuid = escopo(&c, 3);
    assert_eq!(uuid::Uuid::parse_str(&canal_uuid).unwrap().get_version_num(), 4);
    assert_eq!(
        escalar::<String>(&c, "SELECT uuid FROM agentes"),
        agente_uuid_deterministico("conversa-compartilhada")
    );
    assert_eq!(
        escalar::<String>(&c, "SELECT bancada_id FROM agentes"),
        "bancada-compartilhada"
    );
    assert_eq!(
        escalar::<String>(
            &c,
            "SELECT executor_device_id FROM chamados WHERE id = 20 AND resposta = 11"
        ),
        "dev-A"
    );
    assert_eq!(
        escalar::<String>(
            &c,
            "SELECT json_extract(autor_json, '$.id') FROM mensagens WHERE id = 10"
        ),
        "dev-A"
    );
    assert_eq!(
        escalar::<String>(
            &c,
            "SELECT json_extract(autor_json, '$.tipo') FROM mensagens WHERE id = 11"
        ),
        "agente"
    );
    assert_eq!(
        escalar::<String>(
            &c,
            "SELECT json_extract(citacoes_json, '$[0].agente_uuid') FROM mensagens WHERE id = 10"
        ),
        agente_uuid_deterministico("conversa-compartilhada")
    );
    assert_eq!(escalar::<String>(&c, "SELECT orientado FROM membros"), "sessao-local");
    assert_eq!(
        escalar::<String>(&c, "SELECT valor FROM chat_local WHERE chave = 'canal:3'"),
        r#"{"visto":10,"vezes_vistas":8,"vezes_lembradas":9}"#
    );
    assert_eq!(
        escalar::<i64>(&c, "SELECT COUNT(*) FROM sqlite_master WHERE name = 'agentes_papel'"),
        0
    );
    assert_eq!(escalar::<i64>(&c, "SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    let encarnacao: String = escalar(&c, "SELECT valor FROM chat_meta WHERE chave = 'encarnacao_id'");
    let max_seq = max_seq_canal(&c, &canal_uuid).unwrap();
    drop(c);
    let c = banco::abrir_com_device(&caminho, &dispositivo).unwrap();
    assert_eq!(
        escalar::<String>(&c, "SELECT valor FROM chat_meta WHERE chave = 'encarnacao_id'"),
        encarnacao
    );
    assert_eq!(escopo(&c, 3), canal_uuid);
    assert_eq!(max_seq_canal(&c, &canal_uuid).unwrap(), max_seq);
}

#[test]
fn tres_replicas_drenam_dependencias_cruzadas_sem_vazar_rotas_locais() {
    let [a, b, c] = ["dev-A", "dev-B", "dev-C"].map(Replica::nova);
    let (agente, agente_uuid) = a.agente("/disco/privado/casa", 12, "");
    let (canal, volta) = banco::transacao_local(&a.c, |db| {
        banco::conhecer(db, "/disco/privado/passivo", 9, "ontem", "Privado", "codex")?;
        db.execute(
            "INSERT INTO canais(especie,nome,criado_em) VALUES ('canal','projeto','hoje')",
            [],
        )?;
        let canal = db.last_insert_rowid();
        db.execute(
            "INSERT INTO canais(especie,nome,criado_em) VALUES ('direta','volta','hoje')",
            [],
        )?;
        let volta = db.last_insert_rowid();
        banco::entrar(db, canal, agente)?;
        banco::dizer(db, 1, "fala", Some(agente), "Aviso geral")?;
        let chamada = banco::dizer(db, canal, "fala", None, "Revisar @casa/12")?;
        db.execute(
            "INSERT INTO chamados(mensagem,agente,devolve) VALUES (?,?,?)",
            params![chamada, agente, volta],
        )?;
        Ok((canal, volta))
    })
    .unwrap();
    let canal = escopo(&a.c, canal);
    let volta = escopo(&a.c, volta);
    let diretorio = a.ops(ESCOPO_DIRETORIO);
    assert_eq!(diretorio.iter().filter(|o| o.tabela == "agentes").count(), 1);
    assert!(diretorio.iter().all(|o| !o.payload_json.contains("/disco/privado")));
    let geral = a.ops(CANAL_GERAL_UUID);
    let projeto = a.ops(&escopo_canal(&canal));
    assert!(
        geral
            .iter()
            .chain(&projeto)
            .all(|o| o.tabela != "agentes" && o.tabela != "bancadas")
    );

    assert_eq!(b.receber(projeto.last().unwrap()).enfileiradas_inbox, 1);
    b.receber_todas(projeto.iter().rev().cloned().chain(geral.iter().rev().cloned()));
    assert!(escalar::<i64>(&b.c, "SELECT COUNT(*) FROM chat_sync_inbox") >= 3);
    let entrada = diretorio.iter().find(|o| o.tabela == "agentes").unwrap();
    let resultado = b.receber(entrada);
    assert_eq!(
        resultado.mensagens_novas_por_canal.iter().map(|(_, n)| *n).sum::<i64>(),
        2
    );
    b.receber_todas(diretorio.clone());
    c.receber_todas(
        geral
            .into_iter()
            .rev()
            .chain(diretorio.into_iter().rev())
            .chain(projeto.clone().into_iter().rev()),
    );
    for r in [&b, &c] {
        assert_eq!(escalar::<i64>(&r.c, "SELECT COUNT(*) FROM chat_sync_inbox"), 0);
        assert_eq!(escalar::<i64>(&r.c, "SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        assert_eq!(escalar::<String>(&r.c, "SELECT uuid FROM agentes"), agente_uuid);
        assert_eq!(
            escalar::<String>(
                &r.c,
                "SELECT texto FROM mensagens JOIN canais k ON k.id = mensagens.canal WHERE k.nome = 'projeto'"
            ),
            "Revisar @casa/12"
        );
        assert_eq!(escalar::<Option<i64>>(&r.c, "SELECT devolve FROM chamados"), None);
        assert_eq!(escalar::<i64>(&r.c, "SELECT origem_remota FROM chamados"), 1);
        assert!(!listar_canais_sincronizaveis(&r.c).unwrap().contains(&volta));
        assert_eq!(r.receber(projeto.last().unwrap()).ignoradas, 1);
    }
}

#[test]
fn colisao_preserva_apelidos_locais_e_citacoes_historicas() {
    let [a, b, c] = ["dev-A", "dev-B", "dev-C"].map(Replica::nova);
    let (_, uuid_a) = a.agente("/x/casa", 12, "");
    let (_, uuid_b) = b.agente("/y/casa", 12, "");
    let m = banco::transacao_local(&a.c, |db| banco::dizer(db, 1, "fala", None, "Oi @casa/12")).unwrap();
    let ops_a = a.ops(ESCOPO_DIRETORIO);
    let ops_b = b.ops(ESCOPO_DIRETORIO);
    a.receber_todas(ops_b.clone());
    b.receber_todas(ops_a.clone().into_iter().rev());
    c.receber_todas(ops_b.into_iter().rev().chain(ops_a));
    let enderecos = |r: &Replica| {
        r.c.prepare("SELECT endereco FROM agentes WHERE conflito_endereco = 1 ORDER BY uuid")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let canonicos = enderecos(&a);
    assert_eq!(canonicos.len(), 2);
    assert_eq!(canonicos, enderecos(&b));
    assert_eq!(canonicos, enderecos(&c));
    assert!(canonicos.iter().all(|e| banco::e_endereco(e)));
    for (r, uuid) in [(&a, &uuid_a), (&b, &uuid_b)] {
        let ResolucaoEndereco::Unico(local) = resolver_endereco(&r.c, "casa/12").unwrap() else {
            panic!("apelido local sumiu")
        };
        assert_eq!(
            r.c.query_row("SELECT uuid FROM agentes WHERE id = ?", [local.id], |r| r
                .get::<_, String>(0))
                .unwrap(),
            *uuid
        );
    }
    assert!(
        matches!(resolver_endereco(&c.c, "casa/12").unwrap(), ResolucaoEndereco::Ambiguo(l) if l.len() == 2 && l[0].endereco < l[1].endereco)
    );
    c.receber_todas(a.ops(CANAL_GERAL_UUID));
    assert_eq!(
        escalar::<String>(
            &c.c,
            "SELECT json_extract(citacoes_json, '$[0].agente_uuid') FROM mensagens"
        ),
        uuid_a
    );
    let local = banco::citados(&a.c, &format!("m.id = {m}")).unwrap();
    let remoto = banco::citados(&c.c, "m.texto = 'Oi @casa/12'").unwrap();
    assert_eq!(local[0].endereco, remoto[0].endereco);
}

#[test]
fn estado_de_chamado_e_leitura_tem_ordens_independentes() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    let (agente, _) = a.agente("/x/casa", 12, "");
    banco::transacao_local(&a.c, |c| {
        let m = banco::dizer(c, 1, "fala", None, "Responda")?;
        c.execute(
            "INSERT INTO chamados(mensagem,agente,estado) VALUES (?,?,'interrompido')",
            params![m, agente],
        )?;
        Ok(())
    })
    .unwrap();
    let primeira = a
        .ops(CANAL_GERAL_UUID)
        .into_iter()
        .find(|op| op.tabela == "chamados")
        .unwrap();
    let respondeu = alterar(
        &primeira,
        "respondeu",
        "03",
        json!({"estado":"respondido", "estado_hlc":"03"}),
    );
    let lendo = alterar(
        &primeira,
        "lendo",
        "04",
        json!({"estado":"lendo", "estado_hlc":"04", "lida_em":"leitura recente", "lida_hlc":"04"}),
    );
    let interrompido = alterar(
        &primeira,
        "atrasado",
        "05",
        json!({"estado":"interrompido", "estado_hlc":"05", "lida_em":null, "lida_hlc":"02"}),
    );
    b.receber_todas(a.ops(ESCOPO_DIRETORIO).into_iter().chain(a.ops(CANAL_GERAL_UUID)));
    b.receber(&respondeu);
    b.receber(&lendo);
    b.receber(&interrompido);
    assert_eq!(
        escalar::<String>(&b.c, "SELECT estado || ':' || lida_em FROM chamados"),
        "respondido:leitura recente"
    );

    banco::transacao_local(&a.c, |c| banco::repetir(c, 1, agente)).unwrap();
    let repetiu = a
        .ops(CANAL_GERAL_UUID)
        .into_iter()
        .rfind(|op| op.tabela == "chamados")
        .unwrap();
    b.receber(&repetiu);
    assert_eq!(
        escalar::<String>(&b.c, "SELECT tentativa || ':' || estado FROM chamados"),
        "2:fila"
    );
    let antiga = alterar(
        &primeira,
        "antiga-lida",
        "09",
        json!({"estado":"respondido", "estado_hlc":"09", "lida_em":"tardia", "lida_hlc":"zz"}),
    );
    b.receber(&antiga);
    assert_eq!(
        escalar::<String>(
            &b.c,
            "SELECT tentativa || ':' || estado || ':' || lida_em FROM chamados"
        ),
        "2:fila:tardia"
    );
}

#[test]
fn encerramento_e_passagem_sao_monotonicos() {
    let [a, b, c] = ["dev-A", "dev-B", "dev-C"].map(Replica::nova);
    a.agente("/x/casa", 12, "");
    let agente = a
        .ops(ESCOPO_DIRETORIO)
        .into_iter()
        .find(|op| op.tabela == "agentes")
        .unwrap();
    let canal = a
        .ops(CANAL_GERAL_UUID)
        .into_iter()
        .find(|op| op.tabela == "canais")
        .unwrap();
    let encerrado = alterar(
        &canal,
        "fim",
        "01",
        json!({"encerrado_em":"agora","encerrado_hlc":"01","conclusao":"final"}),
    );
    let fala = alterar(&canal, "fala", "ff", json!({"encerrado_em":null,"vezes":999}));
    let passivo = alterar(&agente, "passivo", "ff", json!({"passou":0}));
    b.receber(&encerrado);
    b.receber(&fala);
    b.receber(&agente);
    b.receber(&passivo);
    c.receber(&fala);
    c.receber(&encerrado);
    c.receber(&passivo);
    c.receber(&agente);
    for r in [&b, &c] {
        assert_eq!(
            escalar::<String>(&r.c, "SELECT encerrado_em || ':' || conclusao FROM canais"),
            "agora:final"
        );
        assert_ne!(escalar::<i64>(&r.c, "SELECT vezes FROM canais"), 999);
        assert_eq!(escalar::<i64>(&r.c, "SELECT passou FROM agentes"), 1);
    }
}

#[test]
fn papel_converge_com_desempate_por_device_sem_novas_operacoes() {
    let [a, b, c] = ["dev-A", "dev-B", "dev-C"].map(Replica::nova);
    let pasta_a = "/x/casa";
    let pasta_b = "/y/casa";
    for (replica, pasta) in [(&a, pasta_a), (&b, pasta_b)] {
        replica
            .c
            .execute(
                "INSERT INTO bancadas(caminho,curto,bancada_id) VALUES (?,'casa','mesma-bancada')",
                [pasta],
            )
            .unwrap();
    }
    let (_, uuid_a) = a.agente(pasta_a, 12, "Revisor");
    let (_, uuid_b) = b.agente(pasta_b, 13, "revisor");
    let op_papel = |r: &Replica| {
        let op = r
            .ops(ESCOPO_DIRETORIO)
            .into_iter()
            .find(|op| op.tabela == "agentes")
            .unwrap();
        // Mesmo carimbo para exercitar especificamente o desempate por dispositivo.
        alterar(
            &op,
            "papel",
            &op.hlc,
            json!({"papel_hlc":"zz", "papel_device_id":r.device.device_id}),
        )
    };
    let (papel_a, papel_b) = (op_papel(&a), op_papel(&b));
    a.receber(&papel_a);
    a.receber(&papel_b);
    b.receber(&papel_b);
    b.receber(&papel_a);
    c.receber(&papel_b);
    c.receber(&papel_a);
    for r in [&a, &b, &c] {
        let bruto: i64 = escalar(&r.c, "SELECT COUNT(*) FROM agentes WHERE papel = 'Revisor'");
        assert_eq!(bruto, 2);
        let papeis = agentes_com_papel_resolvido(&r.c).unwrap();
        for (uuid, esperado) in [(&uuid_a, ""), (&uuid_b, "revisor")] {
            let id: i64 =
                r.c.query_row("SELECT id FROM agentes WHERE uuid = ?", [uuid], |row| row.get(0))
                    .unwrap();
            assert_eq!(papel_efetivo_do_agente(&r.c, id).unwrap(), esperado);
            assert_eq!(papeis.iter().find(|a| a.id == id).unwrap().papel, esperado);
        }
        let antes = max_seq_canal(&r.c, ESCOPO_DIRETORIO).unwrap();
        assert_eq!(r.receber(&papel_b).ignoradas, 1);
        banco::transacao_local(&r.c, |_| Ok(())).unwrap();
        assert_eq!(max_seq_canal(&r.c, ESCOPO_DIRETORIO).unwrap(), antes);
        assert_eq!(
            r.ops(ESCOPO_DIRETORIO)
                .iter()
                .filter(|op| op.tabela == "agentes")
                .count(),
            if std::ptr::eq(r, &c) { 2 } else { 3 }
        );
    }
}

#[test]
fn recomeco_so_interrompe_e_le_o_que_pertence_ao_device() {
    let r = Replica::nova("dev-B");
    let (a, _) = r.agente("/x/casa", 12, "");
    let (b, _) = r.agente("/x/casa", 13, "");
    let listagem = |device: &str| {
        r.c.prepare("SELECT estado, terminou_em, lida_em, uuid FROM chamados WHERE executor_device_id = ? ORDER BY id")
            .unwrap()
            .query_map([device], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    banco::transacao_local(&r.c, |c| {
        c.execute("UPDATE agentes SET device_id = 'dev-A' WHERE id = ?", [a])?;
        for (device, autor) in [("dev-A", a), ("dev-B", b)] {
            for estado in ["fila", "lendo", "esperando", "respondido"] {
                let m = banco::dizer(c, 1, "fala", Some(autor), estado)?;
                c.execute(
                    "INSERT INTO chamados(mensagem,agente,estado,executor_device_id) VALUES (?,?,?,?)",
                    params![m, autor, estado, device],
                )?;
            }
        }
        let m = banco::dizer(c, 1, "fala", None, "humano local")?;
        c.execute(
            "INSERT INTO chamados(mensagem,agente,estado,executor_device_id) VALUES (?,?,'respondido','dev-B')",
            params![m, b],
        )?;
        Ok(())
    })
    .unwrap();
    let antes = listagem("dev-A");
    let chamados_locais = listagem("dev-B");
    let uuid_chamado = chamados_locais[..2].iter().map(|h| &h.3).min().unwrap();
    banco::transacao_local(&r.c, |c| banco::recomecar_para_device(c, "dev-B")).unwrap();
    assert_eq!(listagem("dev-A"), antes);
    let depois = listagem("dev-B");
    assert_eq!(
        depois.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        [
            "interrompido",
            "interrompido",
            "interrompido",
            "respondido",
            "respondido"
        ]
    );
    assert!(depois.iter().all(|x| x.2.is_some()));
    assert!(depois[..2].iter().all(|x| x.1.is_some()));
    assert_eq!(
        escalar::<String>(&r.c, "SELECT uuid FROM mensagens WHERE especie = 'aviso'"),
        aviso_uuid_deterministico(uuid_chamado, 1, "O app fechou antes da resposta de")
    );
    banco::transacao_local(&r.c, |c| banco::recomecar_para_device(c, "dev-B")).unwrap();
    assert_eq!(listagem("dev-B"), depois);
    assert_eq!(
        escalar::<i64>(&r.c, "SELECT COUNT(*) FROM mensagens WHERE especie = 'aviso'"),
        1
    );
}

#[test]
fn leitura_local_e_orientacao_ficam_na_maquina_e_vetor_mescla_maximos() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    let (id, _) = a.agente("/x/casa", 12, "");
    b.receber_todas(a.ops(ESCOPO_DIRETORIO).into_iter().chain(a.ops(CANAL_GERAL_UUID)));
    banco::transacao_local(&b.c, |c| {
        c.execute_batch(
            "UPDATE canais SET visto = 19, vezes_vistas = 10, vezes_lembradas = 8;
             UPDATE membros SET orientado = 'local', visto = 18, visto_vetor_json = '{\"a\":3,\"b\":2}';",
        )?;
        Ok(())
    })
    .unwrap();
    let [canal, membro] =
        ["canais", "membros"].map(|t| a.ops(CANAL_GERAL_UUID).into_iter().find(|op| op.tabela == t).unwrap());
    b.receber(&alterar(
        &canal,
        "leitura-local",
        "ff",
        json!({"visto":1000, "vezes_vistas":900, "vezes_lembradas":800}),
    ));
    b.receber(&alterar(
        &membro,
        "vetor",
        "ff",
        json!({"orientado":"remoto", "visto":999, "visto_vetor_json":{"a":1,"b":5,"c":4}}),
    ));
    assert_eq!(
        escalar::<String>(
            &b.c,
            "SELECT visto || ':' || vezes_vistas || ':' || vezes_lembradas FROM canais"
        ),
        "19:10:8"
    );
    assert_eq!(
        escalar::<String>(&b.c, "SELECT orientado || ':' || visto FROM membros"),
        "local:18"
    );
    assert_eq!(
        escalar::<String>(&b.c, "SELECT visto_vetor_json FROM membros"),
        r#"{"a":3,"b":5,"c":4}"#
    );
    assert_eq!(
        escalar::<String>(&b.c, "SELECT valor FROM chat_local WHERE chave = 'canal:1'"),
        r#"{"visto":19,"vezes_vistas":10,"vezes_lembradas":8}"#
    );
    assert_eq!(
        escalar::<String>(&b.c, "SELECT valor FROM chat_local WHERE chave LIKE 'membro:%'"),
        r#"{"visto":18,"orientado":"local"}"#
    );
    assert!(
        b.ops(CANAL_GERAL_UUID)
            .iter()
            .filter(|o| o.device_id == "dev-B")
            .all(|o| !o.payload_json.contains("\"orientado\""))
    );
    banco::transacao_local(&a.c, |c| {
        let m = banco::dizer(c, 1, "fala", None, "Já li")?;
        c.execute("UPDATE membros SET visto = ? WHERE agente = ?", params![m, id])?;
        Ok(())
    })
    .unwrap();
    assert!(
        escalar::<i64>(
            &a.c,
            "SELECT json_extract(visto_vetor_json, '$.\"dev-A\"') FROM membros"
        ) > 0
    );
}

#[test]
fn hook_pos_commit_e_reentrante_e_nao_dispara_em_rollback_ou_aplicacao() {
    // Processo próprio para isolar ATELIER_HOME e o singleton CHAT.
    if std::env::var_os("ATELIER_TESTE_HOOK_CHAT").is_none() {
        let pasta = PastaTeste::nova();
        let resultado = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "hook_pos_commit_e_reentrante_e_nao_dispara_em_rollback_ou_aplicacao",
            ])
            .env("ATELIER_HOME", &pasta.0)
            .env("ATELIER_TESTE_HOOK_CHAT", "1")
            .output()
            .unwrap();
        assert!(
            resultado.status.success(),
            "{}",
            String::from_utf8_lossy(&resultado.stdout)
        );
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    banco::registrar_notificador_sync(move |sujos| {
        let count = banco::com(|c| Ok(escalar::<i64>(c, "SELECT COUNT(*) FROM mensagens"))).unwrap();
        tx.send((sujos, count)).unwrap();
    });
    let (fim_tx, fim_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        banco::com(|db| banco::dizer(db, 1, "fala", None, "Já gravou")).unwrap();
        fim_tx.send(()).unwrap();
    });
    fim_rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("o notificador ficou preso no mutex do chat");
    assert_eq!(rx.try_recv().unwrap(), (vec![CANAL_GERAL_UUID.to_string()], 1));
    let resultado: atelier_core::db::Res<()> = banco::com(|db| {
        banco::dizer(db, 1, "fala", None, "Desfazer")?;
        Err(atelier_core::db::Erro::Invalido("rollback".into()))
    });
    assert!(resultado.is_err());
    let a = Replica::nova("dev-A");
    banco::transacao_local(&a.c, |db| banco::dizer(db, 1, "fala", None, "Remota")).unwrap();
    banco::com_sem_sync(|db| {
        let op = a
            .ops(CANAL_GERAL_UUID)
            .into_iter()
            .find(|op| op.tabela == "mensagens")
            .unwrap();
        aplicar_op_remota(db, "local", "dev-A", &op)?;
        Ok(())
    })
    .unwrap();
    assert!(rx.try_recv().is_err());
    assert_eq!(
        banco::com(|db| Ok(escalar::<i64>(db, "SELECT COUNT(*) FROM mensagens"))).unwrap(),
        2
    );
}

#[test]
fn watermarks_sao_por_escopo_e_por_encarnacao() {
    let a = Replica::nova("dev-A");
    let watermark = |seq, encarnacao: &str| WatermarkChat {
        ultimo_seq_enviado: seq,
        ultimo_seq_recebido: seq + 1,
        encarnacao_remota: encarnacao.into(),
        ..Default::default()
    };
    gravar_watermark_chat(&a.c, "dev-B", CANAL_GERAL_UUID, &watermark(12, "origem")).unwrap();
    gravar_watermark_chat(&a.c, "dev-B", CANAL_GERAL_UUID, &watermark(7, "origem")).unwrap();
    assert_eq!(
        ler_watermark_chat(&a.c, "dev-B", CANAL_GERAL_UUID)
            .unwrap()
            .ultimo_seq_recebido,
        13
    );
    assert_eq!(
        ler_watermark_chat(&a.c, "dev-B", ESCOPO_DIRETORIO).unwrap(),
        WatermarkChat::default()
    );
    gravar_watermark_chat(&a.c, "dev-B", CANAL_GERAL_UUID, &watermark(2, "nova")).unwrap();
    assert_eq!(
        ler_watermark_chat(&a.c, "dev-B", CANAL_GERAL_UUID)
            .unwrap()
            .ultimo_seq_recebido,
        3
    );
}

#[test]
fn quatro_hex_iguais_sondam_em_ordem_de_uuid() {
    let [a, b, c] = ["dev-A", "dev-B", "dev-C"].map(Replica::nova);
    a.agente("/x/casa", 12, "");
    let molde = a
        .ops(ESCOPO_DIRETORIO)
        .into_iter()
        .find(|op| op.tabela == "agentes")
        .unwrap();
    let mut vistos = std::collections::BTreeMap::new();
    let (menor, maior, sufixo) = (0..=65536)
        .find_map(|n| {
            let uuid = uuid::Uuid::from_u128(n).to_string();
            let sufixo = sufixo_canonico(&uuid);
            vistos
                .insert(sufixo.clone(), uuid.clone())
                .map(|menor| (menor, uuid, sufixo))
        })
        .unwrap();
    let criar = |uuid: &str| ChatSyncOp {
        op_id: uuid.to_string(),
        entidade_uuid: uuid.to_string(),
        ..molde.clone()
    };
    let [um, dois] = [criar(&menor), criar(&maior)];
    b.receber(&um);
    b.receber(&dois);
    c.receber(&dois);
    c.receber(&um);
    let proximo = u16::from_str_radix(&sufixo, 16).unwrap().wrapping_add(1);
    for replica in [&b, &c] {
        let endereco = |uuid: &str| {
            replica
                .c
                .query_row("SELECT endereco FROM agentes WHERE uuid = ?", [uuid], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap()
        };
        assert_eq!(endereco(&menor), format!("casa/12-{sufixo}"));
        assert_eq!(endereco(&maior), format!("casa/12-{proximo:04x}"));
    }
}

#[test]
fn lote_invalido_reverte_tanto_as_linhas_quanto_o_diario() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    banco::transacao_local(&a.c, |c| banco::dizer(c, 1, "fala", None, "Primeira")).unwrap();
    let fala = a
        .ops(CANAL_GERAL_UUID)
        .into_iter()
        .find(|op| op.tabela == "mensagens")
        .unwrap();
    let invalida = ChatSyncOp {
        op_id: "invalida".into(),
        operacao: "drop".into(),
        ..fala.clone()
    };
    let seq = max_seq_canal(&b.c, CANAL_GERAL_UUID).unwrap();
    assert!(aplicar_lote_remoto(&b.c, "dev-B", "dev-A", &[fala.clone(), invalida]).is_err());
    assert_eq!(escalar::<i64>(&b.c, "SELECT COUNT(*) FROM mensagens"), 0);
    assert_eq!(max_seq_canal(&b.c, CANAL_GERAL_UUID).unwrap(), seq);
    assert_eq!(b.receber(&fala).aplicadas, 1);
}

/// Um chamado de `a` para o agente `agente`, feito na mensagem do geral, já com as ops de `a` entregues a `b`.
fn chamado_entre(a: &Replica, b: &Replica, agente: i64, licenca: Option<&str>, teto: &str) -> ChatSyncOp {
    banco::transacao_local(&a.c, |c| {
        let m = banco::dizer(c, 1, "fala", None, "Responda")?;
        c.execute(
            "INSERT INTO chamados(mensagem,agente,licenca,licenca_teto) VALUES (?,?,?,?)",
            params![m, agente, licenca, teto],
        )?;
        Ok(())
    })
    .unwrap();
    b.receber_todas(a.ops(ESCOPO_DIRETORIO).into_iter().chain(a.ops(CANAL_GERAL_UUID)));
    a.ops(CANAL_GERAL_UUID).into_iter().rfind(|op| op.tabela == "chamados").unwrap()
}

#[test]
fn o_diario_nunca_da_yolo_nem_autoriza_chamado_de_outro_par() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    let (agente, _) = a.agente("/x/casa", 12, "");
    let op = chamado_entre(&a, &b, agente, Some("yolo"), "");
    let linha = |c: &Connection| -> (i64, i64, Option<String>, String) {
        c.query_row("SELECT origem_remota, autorizado_rpc, licenca, licenca_teto FROM chamados", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
    };
    // veio de outro par: de origem remota, sem RPC, e o `yolo` e o teto vazio viram `pede`
    assert_eq!(linha(&b.c), (1, 0, Some("pede".into()), "pede".into()));
    // quem repassa o diário escrevendo o próprio device no lugar do de quem fez não muda isso
    let [c_, d] = ["dev-C", "dev-D"].map(Replica::nova);
    let (agente2, _) = c_.agente("/x/casa", 12, "");
    let op2 = chamado_entre(&c_, &d, agente2, None, "");
    assert_eq!(linha(&d.c), (1, 0, None, "pede".into()), "sem licença vinda do par, o teto é `pede`");
    let forjada = ChatSyncOp { op_id: "forjada".into(), device_id: "dev-D".into(), ..op2 };
    aplicar_op_remota(&d.c, "dev-D", "dev-C", &forjada).unwrap();
    assert_eq!(linha(&d.c).0, 1);
    // `planeja` continua `planeja`
    let planeja = alterar(&op, "planeja", "99", json!({"licenca":"planeja","licenca_teto":"planeja","estado_hlc":"99"}));
    b.receber(&planeja);
    assert_eq!(linha(&b.c), (1, 0, Some("planeja".into()), "planeja".into()));
    // o diário não carrega `autorizado_rpc`, nem de ida
    assert!(!op.payload_json.contains("autorizado"));
}

#[test]
fn op_remota_nao_mexe_na_licenca_de_chamado_que_nasceu_aqui() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    let (agente, _) = a.agente("/x/casa", 12, "");
    let op = chamado_entre(&a, &b, agente, Some("pede"), "");
    // `b` tem o chamado dele, do Paulo ou de um agente daqui: nasceu aqui e roda aqui
    b.c.execute("UPDATE chamados SET origem_remota = 0, autorizado_rpc = 1, licenca = 'yolo', licenca_teto = '', executor_device_id = 'dev-B'", []).unwrap();
    let mexida = alterar(&op, "mexe", "99", json!({"estado":"lendo","licenca":"planeja","licenca_teto":"planeja","estado_hlc":"99"}));
    b.receber(&mexida);
    let (estado, licenca, teto, autorizado): (String, String, String, i64) =
        b.c.query_row("SELECT estado, licenca, licenca_teto, autorizado_rpc FROM chamados", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    assert_eq!((estado.as_str(), licenca.as_str(), teto.as_str(), autorizado), ("lendo", "yolo", "", 1), "o estado anda; a licença e a autorização, não");
    // o que roda lá fora e só volta com o estado dele continua sendo do Paulo: não vira de origem remota
    b.c.execute("UPDATE chamados SET estado = 'fila', origem_remota = 0, autorizado_rpc = 0, executor_device_id = 'dev-A', licenca_teto = 'pede'", []).unwrap();
    let estado_dele = alterar(&op, "dele", "9a", json!({"estado":"respondido","estado_hlc":"9a","licenca":"yolo"}));
    b.receber(&estado_dele);
    let (estado, origem, teto): (String, i64, String) =
        b.c.query_row("SELECT estado, origem_remota, licenca_teto FROM chamados", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!((estado.as_str(), origem, teto.as_str()), ("respondido", 0, "pede"));
}

#[test]
fn apagar_canal_e_mensagem_vale_mesmo_com_relogio_atrasado() {
    let [a, b] = ["dev-A", "dev-B"].map(Replica::nova);
    let canal = banco::transacao_local(&a.c, |c| {
        c.execute("INSERT INTO canais(especie, nome, criado_em) VALUES ('canal', 'x', 'ontem')", [])?;
        let k = c.last_insert_rowid();
        banco::dizer(c, k, "fala", None, "oi")?;
        Ok(k)
    })
    .unwrap();
    let uuid_canal = escopo(&a.c, canal);
    b.receber_todas(a.ops(ESCOPO_DIRETORIO));
    b.receber_todas(a.ops(&uuid_canal));
    let ops = a.ops(&uuid_canal);
    let do_canal = ops.iter().find(|o| o.tabela == "canais").unwrap();
    let da_mensagem = ops.iter().find(|o| o.tabela == "mensagens").unwrap();
    // a lápide chega com o relógio atrás do que `b` já tem
    b.receber(&alterar(do_canal, "lapide", "00", json!({"apagado_em":"hoje"})));
    b.receber(&alterar(da_mensagem, "lapide", "00", json!({"apagado_em":"hoje"})));
    assert_eq!(escalar::<String>(&b.c, "SELECT apagado_em FROM canais WHERE uuid <> ''  AND especie = 'canal'"), "hoje");
    assert_eq!(escalar::<String>(&b.c, "SELECT apagado_em FROM mensagens WHERE texto = 'oi'"), "hoje");
    // e o resto não volta atrás por causa dela
    assert_eq!(escalar::<String>(&b.c, "SELECT texto FROM mensagens WHERE apagado_em = 'hoje'"), "oi");
    assert_eq!(escalar::<String>(&b.c, "SELECT nome FROM canais WHERE especie = 'canal'"), "x");
    assert_ne!(escalar::<String>(&b.c, "SELECT hlc FROM mensagens WHERE texto = 'oi'"), "00");
    // a lápide não some por uma op mais nova que não a conheça
    b.receber(&alterar(da_mensagem, "nova", "zz", json!({"texto":"oi!"})));
    assert_eq!(escalar::<String>(&b.c, "SELECT apagado_em FROM mensagens WHERE texto = 'oi!'"), "hoje");
}

#[test]
fn migra_pasta_de_workspace_clonada_sem_abortar() {
    let pasta = PastaTeste::nova();
    let caminho = pasta.0.join("chat.db");
    let casas = ["casa", "casa2"].map(|n| {
        let b = pasta.0.join(n);
        std::fs::create_dir(&b).unwrap();
        // a pasta foi copiada: a identidade da bancada e a da conversa são as mesmas nas duas
        Connection::open(b.join("atelier.db")).unwrap().execute_batch(
            "CREATE TABLE sync_meta (chave TEXT, valor TEXT);
             INSERT INTO sync_meta VALUES ('bancada_id','bancada-clonada');
             CREATE TABLE conversas (id INTEGER, uuid TEXT, criada_em TEXT);
             INSERT INTO conversas VALUES (12, 'conversa-clonada', 'ontem');",
        ).unwrap();
        b
    });
    let c = Connection::open(&caminho).unwrap();
    let v1 = include_str!("../src/conversa/chat/banco.rs").split_once("const MIGRACOES").unwrap().1.split_once("r#\"").unwrap().1.split_once("\"#,").unwrap().0;
    c.execute_batch(v1).unwrap();
    for (n, b) in casas.iter().enumerate() {
        c.execute("INSERT INTO bancadas VALUES (?, ?)", params![b.to_str().unwrap(), format!("casa{n}")]).unwrap();
        c.execute(
            "INSERT INTO agentes(endereco, bancada, conversa, nascida, passou, nome) VALUES (?, ?, 12, 'ontem', 1, 'Revisão')",
            params![format!("casa{n}/12"), b.to_str().unwrap()],
        ).unwrap();
    }
    c.execute_batch("PRAGMA user_version = 1;").unwrap();
    drop(c);
    let c = banco::abrir_com_device(&caminho, &DeviceLocal::para_teste("dev-A", "linux")).unwrap();
    assert_eq!(escalar::<i64>(&c, "PRAGMA user_version"), 3);
    assert_eq!(escalar::<i64>(&c, "SELECT COUNT(DISTINCT uuid) FROM agentes WHERE uuid <> ''"), 2, "cada registro com o seu uuid");
    assert_eq!(
        escalar::<i64>(&c, &format!("SELECT COUNT(*) FROM agentes WHERE uuid = '{}'", agente_uuid_deterministico("conversa-clonada"))),
        1,
        "um deles fica com o determinístico"
    );
}
