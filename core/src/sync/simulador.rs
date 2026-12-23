//! Simulador determinístico de 3 réplicas SQLite em memória para provar convergência
//! bit-a-bit do Row-State Log, tradutor `id ↔ uuid`, `sync_inbox`, `props_hlc`,
//! conflitos causais, colisões `UNIQUE`, *split-brain* de conversas e anti-ressurreição (§§5.2–5.5, 6.1, 6.2, 9).

use crate::db::{self, Erro, Res};
use crate::sync::aplicador::{ResultadoAplicacao, aplicar_op_remota};
use crate::sync::identidade::{Autor, DeviceLocal, Hlc, avancar_hlc};
use crate::sync::log::{
    ChaveLocal, SyncOp, atualizar_props_hlc_diff, ler_ops_desde, registrar_cortar,
    registrar_tombstone, registrar_upsert, serializar_entidade,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Epoch virtual inicial acima do relógio real de parede (maio/2033) para que
/// `avancar_hlc` permaneça 100% determinístico sob controle de `RedeSimulada::agora_ms`.
pub const EPOCH_VIRTUAL_BASE_MS: u64 = 2_000_000_000_000;

/// PRNG determinístico SplitMix64 (zero dependência externa).
#[derive(Clone, Debug)]
pub struct Prng {
    estado: u64,
}

impl Prng {
    pub fn novo(seed: u64) -> Self {
        Self { estado: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.estado = self.estado.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.estado;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn next_usize(&mut self, limite: usize) -> usize {
        if limite == 0 {
            return 0;
        }
        (self.next_u64() as usize) % limite
    }

    pub fn chance(&mut self, numerador: u64, denominador: u64) -> bool {
        if denominador == 0 {
            return false;
        }
        (self.next_u64() % denominador) < numerador
    }

    /// Embaralha um slice via Fisher-Yates determinístico.
    pub fn embaralhar<T>(&mut self, itens: &mut [T]) {
        if itens.len() <= 1 {
            return;
        }
        for i in (1..itens.len()).rev() {
            let j = self.next_usize(i + 1);
            itens.swap(i, j);
        }
    }

    /// Gera um UUID v4 determinístico a partir do PRNG.
    pub fn uuid(&mut self) -> String {
        let a = self.next_u64().to_be_bytes();
        let b = self.next_u64().to_be_bytes();
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&a);
        bytes[8..].copy_from_slice(&b);
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(bytes).to_string()
    }

    /// Gera um código de documento determinístico com 7 dígitos hexadecimais minúsculos.
    pub fn codigo_7hex(&mut self) -> String {
        let v = self.next_u64() & 0x0fff_ffff;
        format!("{v:07x}")
    }
}

/// Réplica isolada SQLite em memória simulando um computador da Rede Pessoal.
pub struct Replica {
    pub nome: String,
    pub device: DeviceLocal,
    pub autor: Autor,
    pub conn: Connection,
    pub workspace_dir: Option<PathBuf>,
}

impl Replica {
    /// Cria uma réplica limpa (sem sementes aleatórias locais) compartilhando `bancada_id`.
    pub fn nova(nome: &str, device_id: &str, os: &str, workspace_id: &str) -> Res<Self> {
        let mut device = DeviceLocal::para_teste(device_id, os);
        device.nome = nome.to_string();
        let autor = Autor::humano_local(&device);
        let conn = db::abrir_em_memoria_com_device(&device)?;

        // Remove sementes aleatórias de migração para que A, B e C partam exatamente do mesmo estado.
        conn.execute_batch(
            "DELETE FROM conversa_tarefas;
             DELETE FROM conversa_eventos;
             DELETE FROM conversas;
             DELETE FROM versoes;
             DELETE FROM notas;
             DELETE FROM itens;
             DELETE FROM visoes;
             DELETE FROM modelos;
             DELETE FROM tipo_propriedades;
             DELETE FROM tipos;
             DELETE FROM propriedades;
             DELETE FROM consultas;
             DELETE FROM mencoes;
             DELETE FROM ligacoes;
             DELETE FROM sync_ops;
             DELETE FROM sync_inbox;
             DELETE FROM sync_tombstones;
             DELETE FROM sync_watermarks;",
        )?;

        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
             ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
            [workspace_id],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('ultimo_hlc', '') \
             ON CONFLICT(chave) DO UPDATE SET valor = ''",
            [],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('poda_epoca', '1') \
             ON CONFLICT(chave) DO UPDATE SET valor = '1'",
            [],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('poda_cutoff_hlc', '') \
             ON CONFLICT(chave) DO UPDATE SET valor = ''",
            [],
        )?;

        Ok(Self {
            nome: nome.to_string(),
            device,
            autor,
            conn,
            workspace_dir: None,
        })
    }

    /// Cria uma réplica mantendo as sementes reais da migração (`"Todos os documentos"` e `"Status"`)
    /// derivadas com `uuid_semente` determinístico para o `bancada_id` compartilhado.
    pub fn nova_com_sementes(nome: &str, device_id: &str, os: &str, workspace_id: &str) -> Res<Self> {
        let mut device = DeviceLocal::para_teste(device_id, os);
        device.nome = nome.to_string();
        let autor = Autor::humano_local(&device);
        let conn = db::abrir_em_memoria_com_device(&device)?;

        // Bancada limpa real (igual a db::abrir): mantém "Todos os documentos" (fixa=1) e "Status".
        db::limpar_sementes(&conn)?;

        // Reatribui bancada_id compartilhado e reexecuta backfill_fundacao para derivar uuid_semente.
        conn.execute_batch(
            "UPDATE visoes SET uuid = NULL, hlc = '';
             UPDATE propriedades SET uuid = NULL, hlc = '';
             DELETE FROM sync_ops;
             DELETE FROM sync_inbox;
             DELETE FROM sync_tombstones;
             DELETE FROM sync_watermarks;",
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1) \
             ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
            [workspace_id],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('ultimo_hlc', '') \
             ON CONFLICT(chave) DO UPDATE SET valor = ''",
            [],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('poda_epoca', '1') \
             ON CONFLICT(chave) DO UPDATE SET valor = '1'",
            [],
        )?;
        conn.execute(
            "INSERT INTO sync_meta (chave, valor) VALUES ('poda_cutoff_hlc', '') \
             ON CONFLICT(chave) DO UPDATE SET valor = ''",
            [],
        )?;

        crate::sync::migracao::backfill_fundacao(&conn, None, &device)?;

        Ok(Self {
            nome: nome.to_string(),
            device,
            autor,
            conn,
            workspace_dir: None,
        })
    }

    pub fn com_workspace_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace_dir = Some(dir.into());
        self
    }

    /// Cria o trio padrão da simulação: `A` (Linux), `B` (Windows), `C` (Linux),
    /// todos compartilhando o mesmo `bancada_id`.
    pub fn trio_padrao(workspace_id: &str) -> Res<[Self; 3]> {
        let a = Self::nova("pc-a", "dev-a-linux", "linux", workspace_id)?
            .com_workspace_dir("/home/paulo/atelier/trabalho");
        let b = Self::nova("pc-b", "dev-b-windows", "windows", workspace_id)?
            .com_workspace_dir(r"C:\Users\paulo\atelier\trabalho");
        let c = Self::nova("pc-c", "dev-c-linux", "linux", workspace_id)?
            .com_workspace_dir("/srv/atelier/trabalho");
        Ok([a, b, c])
    }

    /// Cria o trio padrão preservando as sementes determinísticas da migração (`"Todos os documentos"` e `"Status"`).
    pub fn trio_padrao_com_sementes(workspace_id: &str) -> Res<[Self; 3]> {
        let a = Self::nova_com_sementes("pc-a", "dev-a-linux", "linux", workspace_id)?
            .com_workspace_dir("/home/paulo/atelier/trabalho");
        let b = Self::nova_com_sementes("pc-b", "dev-b-windows", "windows", workspace_id)?
            .com_workspace_dir(r"C:\Users\paulo\atelier\trabalho");
        let c = Self::nova_com_sementes("pc-c", "dev-c-linux", "linux", workspace_id)?
            .com_workspace_dir("/srv/atelier/trabalho");
        Ok([a, b, c])
    }

    /// Garante que o `ultimo_hlc` local acompanhe o relógio virtual `agora_ms` da simulação,
    /// tornando os HLCs produzidos por `log::registrar_*` 100% determinísticos.
    pub fn sincronizar_relogio(&self, agora_ms: u64) -> Res<()> {
        let atual: Option<String> = self
            .conn
            .query_row("SELECT valor FROM sync_meta WHERE chave = 'ultimo_hlc'", [], |r| r.get(0))
            .optional()?;
        let precisa_avancar = match atual.as_deref().and_then(|s| Hlc::from_str(s).ok()) {
            Some(h) => agora_ms > h.wall_ms,
            None => true,
        };
        if precisa_avancar {
            let h = Hlc {
                wall_ms: agora_ms,
                logical: 0,
                device_id: self.device.device_id.clone(),
            }
            .to_string();
            self.conn.execute(
                "INSERT INTO sync_meta (chave, valor) VALUES ('ultimo_hlc', ?1) \
                 ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
                [h],
            )?;
        }
        Ok(())
    }

    pub fn workspace_path(&self) -> Option<&Path> {
        self.workspace_dir.as_deref()
    }

    // ---------- helpers de mutação local atômica com Row-State Log ----------

    pub fn criar_tipo(
        &self,
        uuid: &str,
        nome: &str,
        icone: &str,
        cor: Option<&str>,
        ordem: i64,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO tipos (uuid, nome, icone, cor, ordem, criado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '')",
            params![uuid, nome, icone, cor, ordem, ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "tipos",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn criar_propriedade(
        &self,
        uuid: &str,
        nome: &str,
        especie: &str,
        opcoes: &Value,
        config: &Value,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO propriedades (uuid, nome, especie, opcoes, config, criado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, '')",
            params![uuid, nome, especie, opcoes.to_string(), config.to_string(), ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "propriedades",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn ligar_tipo_propriedade(
        &self,
        tipo_id: i64,
        prop_id: i64,
        ordem: i64,
        opcoes: Option<&Value>,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let opcoes_s = opcoes.map(Value::to_string);
        self.conn.execute(
            "INSERT INTO tipo_propriedades (tipo_id, propriedade_id, ordem, opcoes, hlc) \
             VALUES (?1, ?2, ?3, ?4, '') \
             ON CONFLICT(tipo_id, propriedade_id) DO UPDATE SET ordem = excluded.ordem, opcoes = excluded.opcoes",
            params![tipo_id, prop_id, ordem, opcoes_s],
        )?;
        registrar_upsert(
            &self.conn,
            "tipo_propriedades",
            (tipo_id, prop_id).into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_modelo(
        &self,
        uuid: &str,
        tipo_id: i64,
        nome: &str,
        titulo: &str,
        corpo: &str,
        props: &Value,
        padrao: bool,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO modelos (uuid, tipo_id, nome, titulo, corpo, props, padrao, criado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '')",
            params![
                uuid,
                tipo_id,
                nome,
                titulo,
                corpo,
                props.to_string(),
                i64::from(padrao),
                ts
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "modelos",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_visao(
        &self,
        uuid: &str,
        nome: &str,
        layout: &str,
        filtro: &Value,
        config: &Value,
        ordem: i64,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO visoes (uuid, nome, icone, ordem, layout, filtro, config, criado_em, hlc) \
             VALUES (?1, ?2, '◇', ?3, ?4, ?5, ?6, ?7, '')",
            params![uuid, nome, ordem, layout, filtro.to_string(), config.to_string(), ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "visoes",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_item(
        &self,
        uuid: &str,
        codigo: &str,
        titulo: &str,
        tipo_id: Option<i64>,
        corpo: &str,
        pasta: Option<&str>,
        props: &Value,
        favorito: bool,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        let hlc_props = avancar_hlc(&self.conn, &self.device.device_id, agora_ms)?;
        let props_hlc = atualizar_props_hlc_diff(&json!({}), props, &json!({}), &hlc_props);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;

        self.conn.execute(
            "INSERT INTO itens \
             (uuid, codigo, titulo, tipo_id, corpo, pasta, props, props_hlc, favorito, criado_em, atualizado_em, hlc, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, '', ?11)",
            params![
                uuid,
                codigo,
                titulo,
                tipo_id,
                corpo,
                pasta,
                props.to_string(),
                props_hlc.to_string(),
                i64::from(favorito),
                ts,
                autor_str,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        db::indexar_mencoes(&self.conn, id)?;
        let op = registrar_upsert(
            &self.conn,
            "itens",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    /// Atualiza um item local mantendo `props_hlc` granular por propriedade e `contexto_causal`.
    #[allow(clippy::too_many_arguments)]
    pub fn atualizar_item(
        &self,
        item_id: i64,
        novo_titulo: Option<&str>,
        novo_corpo: Option<&str>,
        novas_props: Option<&Value>,
        novo_favorito: Option<bool>,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let (titulo_ant, corpo_ant, props_ant_s, phlc_ant_s, fav_ant, hlc_ant): (
            String,
            String,
            String,
            String,
            i64,
            String,
        ) = self.conn.query_row(
            "SELECT titulo, corpo, props, props_hlc, favorito, hlc FROM itens WHERE id = ?1",
            [item_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;

        let titulo = novo_titulo.unwrap_or(&titulo_ant);
        let corpo = novo_corpo.unwrap_or(&corpo_ant);
        let fav = novo_favorito.map(i64::from).unwrap_or(fav_ant);

        let props_ant: Value = serde_json::from_str(&props_ant_s).unwrap_or_else(|_| json!({}));
        let phlc_ant: Value = serde_json::from_str(&phlc_ant_s).unwrap_or_else(|_| json!({}));
        let (props_final, phlc_final) = if let Some(p_novo) = novas_props {
            let h_prop = avancar_hlc(&self.conn, &self.device.device_id, agora_ms)?;
            let phlc = atualizar_props_hlc_diff(&props_ant, p_novo, &phlc_ant, &h_prop);
            (p_novo.clone(), phlc)
        } else {
            (props_ant, phlc_ant)
        };

        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        let ts = iso_de_ms(agora_ms);

        self.conn.execute(
            "UPDATE itens SET titulo = ?1, corpo = ?2, props = ?3, props_hlc = ?4, \
             favorito = ?5, atualizado_em = ?6, autor_json = ?7 WHERE id = ?8",
            params![
                titulo,
                corpo,
                props_final.to_string(),
                phlc_final.to_string(),
                fav,
                ts,
                autor_str,
                item_id,
            ],
        )?;
        db::indexar_mencoes(&self.conn, item_id)?;

        let dev_ant = device_de_hlc(&hlc_ant).to_string();
        registrar_upsert(
            &self.conn,
            "itens",
            item_id.into(),
            if hlc_ant.is_empty() { None } else { Some(hlc_ant.as_str()) },
            if dev_ant.is_empty() { None } else { Some(dev_ant.as_str()) },
            &self.device,
            &self.autor,
            self.workspace_path(),
        )
    }

    pub fn criar_nota(
        &self,
        uuid: &str,
        item_id: i64,
        texto: &str,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        self.conn.execute(
            "INSERT INTO notas (uuid, item_id, texto, autor, criado_em, hlc, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, '', ?6)",
            params![uuid, item_id, texto, self.autor.handle, ts, autor_str],
        )?;
        let id = self.conn.last_insert_rowid();
        db::indexar_mencoes(&self.conn, item_id)?;
        let op = registrar_upsert(
            &self.conn,
            "notas",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn atualizar_nota(&self, nota_id: i64, novo_texto: &str, agora_ms: u64) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let (item_id, hlc_ant): (i64, String) = self.conn.query_row(
            "SELECT item_id, hlc FROM notas WHERE id = ?1",
            [nota_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let ts = iso_de_ms(agora_ms);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        self.conn.execute(
            "UPDATE notas SET texto = ?1, editado_em = ?2, autor = ?3, autor_json = ?4 WHERE id = ?5",
            params![novo_texto, ts, self.autor.handle, autor_str, nota_id],
        )?;
        db::indexar_mencoes(&self.conn, item_id)?;

        let dev_ant = device_de_hlc(&hlc_ant).to_string();
        registrar_upsert(
            &self.conn,
            "notas",
            nota_id.into(),
            if hlc_ant.is_empty() { None } else { Some(hlc_ant.as_str()) },
            if dev_ant.is_empty() { None } else { Some(dev_ant.as_str()) },
            &self.device,
            &self.autor,
            self.workspace_path(),
        )
    }

    pub fn criar_versao(
        &self,
        uuid: &str,
        alvo: &str,
        alvo_id: i64,
        conteudo: &str,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        self.conn.execute(
            "INSERT INTO versoes (uuid, alvo, alvo_id, conteudo, autor, autor_json, conflito, criado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, '')",
            params![uuid, alvo, alvo_id, conteudo, self.autor.handle, autor_str, ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "versoes",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn criar_consulta(
        &self,
        uuid: &str,
        nome: &str,
        sql: &str,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO consultas (uuid, nome, sql, criado_em, atualizado_em, hlc) \
             VALUES (?1, ?2, ?3, ?4, ?4, '')",
            params![uuid, nome, sql, ts],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "consultas",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_conversa(
        &self,
        uuid: &str,
        item_id: Option<i64>,
        pai_id: Option<i64>,
        titulo: &str,
        agente: &str,
        estado: &Value,
        mandatario_geracao: i64,
        sessao_local: Option<&str>,
        cwd_local: Option<&str>,
        yolo_local: bool,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        self.conn.execute(
            "INSERT INTO conversas \
             (uuid, item_id, pai_id, titulo, titulo_manual, agente, sessao, sessao_agente, cwd, yolo, \
              estado, criada_em, atualizada_em, arquivada, hlc, autor_json, mandatario_device_id, \
              mandatario_geracao, mandatario_turno_ativo, ultimo_os) \
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, 0, '', ?12, ?13, ?14, 'ocioso', ?15)",
            params![
                uuid,
                item_id,
                pai_id,
                titulo,
                agente,
                sessao_local,
                sessao_local.map(|s| format!("ag-{s}")),
                cwd_local,
                i64::from(yolo_local),
                estado.to_string(),
                ts,
                autor_str,
                self.device.device_id,
                mandatario_geracao,
                self.device.os,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "conversas",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn assumir_conversa(
        &self,
        conversa_id: i64,
        nova_geracao: i64,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let hlc_ant: String = self.conn.query_row(
            "SELECT hlc FROM conversas WHERE id = ?1",
            [conversa_id],
            |r| r.get(0),
        )?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "UPDATE conversas SET mandatario_device_id = ?1, mandatario_geracao = ?2, \
             ultimo_os = ?3, atualizada_em = ?4 WHERE id = ?5",
            params![self.device.device_id, nova_geracao, self.device.os, ts, conversa_id],
        )?;
        let dev_ant = device_de_hlc(&hlc_ant).to_string();
        registrar_upsert(
            &self.conn,
            "conversas",
            conversa_id.into(),
            if hlc_ant.is_empty() { None } else { Some(hlc_ant.as_str()) },
            if dev_ant.is_empty() { None } else { Some(dev_ant.as_str()) },
            &self.device,
            &self.autor,
            self.workspace_path(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_evento(
        &self,
        evento_uuid: &str,
        conversa_id: i64,
        seq: i64,
        tipo: &str,
        dados: &Value,
        mandatario_geracao: i64,
        revisao: i64,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        let autor_str = serde_json::to_string(&self.autor)
            .map_err(|e| Erro::Invalido(format!("erro ao serializar autor: {e}")))?;
        self.conn.execute(
            "INSERT INTO conversa_eventos \
             (conversa_id, seq, tipo, dados, hora, evento_uuid, mandatario_geracao, revisao, hlc, autor_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '', ?9)",
            params![
                conversa_id,
                seq,
                tipo,
                dados.to_string(),
                ts,
                evento_uuid,
                mandatario_geracao,
                revisao,
                autor_str,
            ],
        )?;
        registrar_upsert(
            &self.conn,
            "conversa_eventos",
            (conversa_id, seq).into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )
    }

    pub fn cortar_conversa(
        &self,
        conversa_id: i64,
        desde_seq: i64,
        mandatario_geracao: i64,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        self.conn.execute(
            "DELETE FROM conversa_eventos WHERE conversa_id = ?1 AND seq >= ?2",
            params![conversa_id, desde_seq],
        )?;
        registrar_cortar(
            &self.conn,
            conversa_id,
            desde_seq,
            mandatario_geracao,
            &self.device,
            &self.autor,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn criar_tarefa(
        &self,
        uuid: &str,
        pai_id: i64,
        conversa_id: i64,
        titulo: &str,
        pedido: &str,
        pasta_local: &str,
        pasta_rel: &str,
        agora_ms: u64,
    ) -> Res<(i64, SyncOp)> {
        self.sincronizar_relogio(agora_ms)?;
        let ts = iso_de_ms(agora_ms);
        self.conn.execute(
            "INSERT INTO conversa_tarefas \
             (uuid, pai_id, conversa_id, titulo, pedido, agente, modelo, pasta, pasta_rel, criada_em, hlc, executor_device_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'codex', 'o3', ?6, ?7, ?8, '', ?9)",
            params![
                uuid,
                pai_id,
                conversa_id,
                titulo,
                pedido,
                pasta_local,
                pasta_rel,
                ts,
                self.device.device_id,
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        let op = registrar_upsert(
            &self.conn,
            "conversa_tarefas",
            id.into(),
            None,
            None,
            &self.device,
            &self.autor,
            self.workspace_path(),
        )?;
        Ok((id, op))
    }

    pub fn apagar_definitivamente(
        &self,
        tabela: &str,
        chave: ChaveLocal,
        entidade_uuid: &str,
        agora_ms: u64,
    ) -> Res<SyncOp> {
        self.sincronizar_relogio(agora_ms)?;
        let hlc_ant: Option<String> = match (tabela, &chave) {
            ("tipo_propriedades", ChaveLocal::Par(tid, pid)) => {
                let h = self
                    .conn
                    .query_row(
                        "SELECT hlc FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
                        params![tid, pid],
                        |r| r.get(0),
                    )
                    .optional()?;
                self.conn.execute(
                    "DELETE FROM tipo_propriedades WHERE tipo_id = ?1 AND propriedade_id = ?2",
                    params![tid, pid],
                )?;
                h
            }
            ("conversa_eventos", ChaveLocal::Par(cid, seq)) => {
                let h = self
                    .conn
                    .query_row(
                        "SELECT hlc FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
                        params![cid, seq],
                        |r| r.get(0),
                    )
                    .optional()?;
                self.conn.execute(
                    "DELETE FROM conversa_eventos WHERE conversa_id = ?1 AND seq = ?2",
                    params![cid, seq],
                )?;
                h
            }
            ("sync_arquivos", ChaveLocal::Uuid(uuid)) => {
                let h = self
                    .conn
                    .query_row(
                        "SELECT hlc FROM sync_arquivos WHERE arquivo_uuid = ?1",
                        [uuid],
                        |r| r.get(0),
                    )
                    .optional()?;
                self.conn.execute(
                    "UPDATE sync_arquivos SET apagado_em = ?1 WHERE arquivo_uuid = ?2",
                    params![db::agora(), uuid],
                )?;
                h
            }
            ("itens", ChaveLocal::Id(id)) => {
                let h = self
                    .conn
                    .query_row("SELECT hlc FROM itens WHERE id = ?1", [id], |r| r.get(0))
                    .optional()?;
                self.conn.execute("DELETE FROM versoes WHERE alvo = 'item' AND alvo_id = ?1", [id])?;
                self.conn.execute(
                    "DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id IN (SELECT id FROM notas WHERE item_id = ?1)",
                    [id],
                )?;
                self.conn.execute("DELETE FROM mencoes WHERE item_id = ?1", [id])?;
                self.conn.execute("DELETE FROM itens WHERE id = ?1", [id])?;
                h
            }
            ("notas", ChaveLocal::Id(id)) => {
                let row: Option<(i64, String)> = self
                    .conn
                    .query_row("SELECT item_id, hlc FROM notas WHERE id = ?1", [id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .optional()?;
                if let Some((item_id, h)) = row {
                    self.conn.execute("DELETE FROM versoes WHERE alvo = 'nota' AND alvo_id = ?1", [id])?;
                    self.conn.execute("DELETE FROM notas WHERE id = ?1", [id])?;
                    db::indexar_mencoes(&self.conn, item_id)?;
                    Some(h)
                } else {
                    None
                }
            }
            (tab, ChaveLocal::Id(id)) => {
                let sql_sel = format!("SELECT hlc FROM {tab} WHERE id = ?1");
                let h: Option<String> = self
                    .conn
                    .query_row(&sql_sel, [id], |r| r.get(0))
                    .optional()?;
                let sql_del = format!("DELETE FROM {tab} WHERE id = ?1");
                self.conn.execute(&sql_del, [id])?;
                h
            }
            _ => {
                return Err(Erro::Invalido(format!(
                    "combinação inválida tabela={tabela} chave={chave:?}"
                )));
            }
        };

        let dev_ant = hlc_ant
            .as_deref()
            .map(device_de_hlc)
            .filter(|s| !s.is_empty())
            .map(String::from);
        registrar_tombstone(
            &self.conn,
            tabela,
            entidade_uuid,
            hlc_ant.as_deref(),
            dev_ant.as_deref(),
            &self.device,
            &self.autor,
        )
    }
}

/// Perfis adversariais de entrega suportados por `RedeSimulada`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerfilEntrega {
    OrdemNormal,
    OrdemReversa,
    Embaralhada,
    EmbaralhadaComDuplicatas { repeticoes: usize },
    ReversaComDuplicatas { repeticoes: usize },
    /// Retém a operação no índice `indice_retido`, entrega as demais e só então libera a retida.
    ComLacuna { indice_retido: usize },
}

/// Barramento de rede determinístico em memória para simular entrega adversarial,
/// reordenação, duplicação, lacunas e partições entre réplicas SQLite.
pub struct RedeSimulada {
    pub rng: Prng,
    pub agora_ms: u64,
    barramento: Vec<SyncOp>,
    ops_vistas: HashSet<String>,
    ultimo_seq_coletado: HashMap<String, i64>,
    entregues: HashMap<String, HashSet<String>>,
    isolados: HashSet<String>,
    retidos: HashMap<String, Vec<SyncOp>>,
}

impl RedeSimulada {
    pub fn nova(seed: u64) -> Self {
        let base = crate::sync::identidade::agora_ms()
            .saturating_add(60_000)
            .max(EPOCH_VIRTUAL_BASE_MS);
        Self {
            rng: Prng::novo(seed),
            agora_ms: base,
            barramento: Vec::new(),
            ops_vistas: HashSet::new(),
            ultimo_seq_coletado: HashMap::new(),
            entregues: HashMap::new(),
            isolados: HashSet::new(),
            retidos: HashMap::new(),
        }
    }

    pub fn avancar_tempo(&mut self, delta_ms: u64) -> u64 {
        self.agora_ms = self.agora_ms.saturating_add(delta_ms);
        self.agora_ms
    }

    pub fn isolar(&mut self, device_id: &str) {
        self.isolados.insert(device_id.to_string());
    }

    pub fn curar_particao(&mut self) {
        self.isolados.clear();
    }

    pub fn esta_isolado(&self, device_id: &str) -> bool {
        self.isolados.contains(device_id)
    }

    /// Coleta novas ops geradas localmente em `replica` via `ler_ops_desde` e coloca no barramento.
    pub fn coletar_de(&mut self, replica: &Replica) -> Res<Vec<SyncOp>> {
        let dev = &replica.device.device_id;
        let ultimo = *self.ultimo_seq_coletado.get(dev).unwrap_or(&0);
        let novas = ler_ops_desde(&replica.conn, ultimo, usize::MAX)?;
        let mut coletadas = Vec::new();
        for op in novas {
            if op.seq > *self.ultimo_seq_coletado.get(dev).unwrap_or(&0) {
                self.ultimo_seq_coletado.insert(dev.clone(), op.seq);
            }
            if op.origem == "local" && self.ops_vistas.insert(op.op_id.clone()) {
                self.barramento.push(op.clone());
                coletadas.push(op);
            }
        }
        Ok(coletadas)
    }

    pub fn coletar_todas(&mut self, replicas: &[&Replica]) -> Res<usize> {
        let mut total = 0;
        for r in replicas {
            total += self.coletar_de(r)?.len();
        }
        Ok(total)
    }

    /// Retém uma operação específica para entrega posterior em `destino` (simulação de lacuna).
    pub fn reter_para(&mut self, destino_device_id: &str, op: SyncOp) {
        self.retidos
            .entry(destino_device_id.to_string())
            .or_default()
            .push(op);
    }

    /// Libera e entrega todas as operações previamente retidas para `destino`.
    pub fn liberar_retidos(&mut self, destino: &Replica) -> Res<Vec<ResultadoAplicacao>> {
        let ops = self
            .retidos
            .remove(&destino.device.device_id)
            .unwrap_or_default();
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        self.entregar_ops(destino, &ops, PerfilEntrega::OrdemNormal)
    }

    /// Entrega um lote de operações para `destino` obedecendo o perfil adversarial escolhido.
    pub fn entregar_ops(
        &mut self,
        destino: &Replica,
        ops: &[SyncOp],
        perfil: PerfilEntrega,
    ) -> Res<Vec<ResultadoAplicacao>> {
        let mut fila: Vec<SyncOp> = ops.to_vec();
        let mut retida_lacuna: Option<SyncOp> = None;

        match perfil {
            PerfilEntrega::OrdemNormal => {}
            PerfilEntrega::OrdemReversa => {
                fila.reverse();
            }
            PerfilEntrega::Embaralhada => {
                self.rng.embaralhar(&mut fila);
            }
            PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes } => {
                let reps = repeticoes.max(1);
                let orig = fila.clone();
                for _ in 1..reps {
                    fila.extend(orig.iter().cloned());
                }
                self.rng.embaralhar(&mut fila);
            }
            PerfilEntrega::ReversaComDuplicatas { repeticoes } => {
                fila.reverse();
                let reps = repeticoes.max(1);
                let mut expandida = Vec::with_capacity(fila.len() * reps);
                for op in &fila {
                    for _ in 0..reps {
                        expandida.push(op.clone());
                    }
                }
                fila = expandida;
            }
            PerfilEntrega::ComLacuna { indice_retido } => {
                if !fila.is_empty() {
                    let idx = indice_retido.min(fila.len() - 1);
                    retida_lacuna = Some(fila.remove(idx));
                }
            }
        }

        let mut resultados = Vec::with_capacity(fila.len() + usize::from(retida_lacuna.is_some()));
        for op in &fila {
            let r = aplicar_op_remota(
                &destino.conn,
                op,
                &destino.device,
                self.agora_ms,
                destino.workspace_path(),
            )?;
            self.entregues
                .entry(destino.device.device_id.clone())
                .or_default()
                .insert(op.op_id.clone());
            resultados.push(r);
        }

        if let Some(op_lacuna) = retida_lacuna {
            let r = aplicar_op_remota(
                &destino.conn,
                &op_lacuna,
                &destino.device,
                self.agora_ms,
                destino.workspace_path(),
            )?;
            self.entregues
                .entry(destino.device.device_id.clone())
                .or_default()
                .insert(op_lacuna.op_id.clone());
            resultados.push(r);
        }

        Ok(resultados)
    }

    /// Executa gossip completo entre todas as réplicas não-isoladas até quiescência
    /// (nenhuma op pendente no barramento para nenhum par alcançável).
    /// Quando não há partição ativa, garante que `sync_inbox` esteja vazia em todas as réplicas.
    pub fn gossip_ate_quiescencia(
        &mut self,
        replicas: &[&Replica],
        perfil: PerfilEntrega,
    ) -> Res<usize> {
        let mut total_entregas = 0usize;

        loop {
            self.coletar_todas(replicas)?;
            let mut progresso = false;

            for destino in replicas {
                let dev_dest = &destino.device.device_id;
                if self.esta_isolado(dev_dest) {
                    continue;
                }

                // Libera eventuais ops retidas se já houver progresso pendente
                if self.retidos.get(dev_dest).is_some_and(|v| !v.is_empty()) {
                    let r = self.liberar_retidos(destino)?;
                    total_entregas += r.len();
                    progresso = true;
                }

                let ja_entregues = self.entregues.entry(dev_dest.clone()).or_default().clone();
                let pendentes: Vec<SyncOp> = self
                    .barramento
                    .iter()
                    .filter(|op| {
                        op.device_id != *dev_dest
                            && !self.esta_isolado(&op.device_id)
                            && !ja_entregues.contains(&op.op_id)
                    })
                    .cloned()
                    .collect();

                if !pendentes.is_empty() {
                    let res = self.entregar_ops(destino, &pendentes, perfil)?;
                    total_entregas += res.len();
                    progresso = true;
                }
            }

            if !progresso {
                break;
            }
        }

        if self.isolados.is_empty() {
            for r in replicas {
                let inbox: i64 = r
                    .conn
                    .query_row("SELECT COUNT(*) FROM sync_inbox", [], |row| row.get(0))?;
                assert_eq!(
                    inbox, 0,
                    "réplica '{}' ainda possui {} ops presas em sync_inbox após quiescência",
                    r.nome, inbox
                );
            }
        }

        Ok(total_entregas)
    }
}

// ---------- snapshot canônico (todas as 12 tabelas normalizadas por UUID) ----------

/// Extrai o estado lógico completo das 12 tabelas de domínio normalizado por UUIDs
/// (independente dos `id`s inteiros locais) e ordenado deterministicamente.
pub fn snapshot_canonico(conn: &Connection) -> Value {
    snapshot_canonico_com_dir(conn, None)
}

/// Versão de `snapshot_canonico` que normaliza caminhos internos usando `bancada_dir`.
pub fn snapshot_canonico_com_dir(conn: &Connection, workspace_dir: Option<&Path>) -> Value {
    let tipos = extrair_tabela_id(conn, "tipos", workspace_dir);
    let propriedades = extrair_tabela_id(conn, "propriedades", workspace_dir);
    let tipo_propriedades = extrair_tipo_propriedades(conn, workspace_dir);
    let modelos = extrair_tabela_id(conn, "modelos", workspace_dir);
    let itens = extrair_tabela_id(conn, "itens", workspace_dir);
    let notas = extrair_tabela_id(conn, "notas", workspace_dir);
    let visoes = extrair_tabela_id(conn, "visoes", workspace_dir);
    let versoes = extrair_tabela_id(conn, "versoes", workspace_dir);
    let consultas = extrair_tabela_id(conn, "consultas", workspace_dir);
    let conversas = extrair_tabela_id(conn, "conversas", workspace_dir);
    let conversa_eventos = extrair_conversa_eventos(conn, workspace_dir);
    let conversa_tarefas = extrair_tabela_id(conn, "conversa_tarefas", workspace_dir);

    json!({
        "tipos": tipos,
        "propriedades": propriedades,
        "tipo_propriedades": tipo_propriedades,
        "modelos": modelos,
        "itens": itens,
        "notas": notas,
        "visoes": visoes,
        "versoes": versoes,
        "consultas": consultas,
        "conversas": conversas,
        "conversa_eventos": conversa_eventos,
        "conversa_tarefas": conversa_tarefas,
    })
}

fn extrair_tabela_id(conn: &Connection, tabela: &str, workspace_dir: Option<&Path>) -> Vec<Value> {
    let sql = format!("SELECT id FROM {tabela} ORDER BY id");
    let ids: Vec<i64> = conn
        .prepare(&sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let mut itens: Vec<(String, Value)> = ids
        .into_iter()
        .map(|id| {
            let (uuid, payload) = serializar_entidade(conn, tabela, id.into(), workspace_dir)
                .unwrap_or_else(|e| panic!("falha ao serializar {tabela} id={id}: {e}"));
            (uuid, canonizar_json(payload))
        })
        .collect();
    itens.sort_by(|a, b| a.0.cmp(&b.0));
    itens.into_iter().map(|(_, v)| v).collect()
}

fn extrair_tipo_propriedades(conn: &Connection, workspace_dir: Option<&Path>) -> Vec<Value> {
    let pares: Vec<(i64, i64)> = conn
        .prepare("SELECT tipo_id, propriedade_id FROM tipo_propriedades ORDER BY tipo_id, propriedade_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let mut linhas: Vec<(String, Value)> = pares
        .into_iter()
        .map(|(tid, pid)| {
            let (chave, payload) =
                serializar_entidade(conn, "tipo_propriedades", (tid, pid).into(), workspace_dir)
                    .unwrap_or_else(|e| {
                        panic!("falha ao serializar tipo_propriedades ({tid},{pid}): {e}")
                    });
            (chave, canonizar_json(payload))
        })
        .collect();
    linhas.sort_by(|a, b| a.0.cmp(&b.0));
    linhas.into_iter().map(|(_, v)| v).collect()
}

fn extrair_conversa_eventos(conn: &Connection, workspace_dir: Option<&Path>) -> Vec<Value> {
    let pares: Vec<(i64, i64)> = conn
        .prepare("SELECT conversa_id, seq FROM conversa_eventos ORDER BY conversa_id, seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let mut linhas: Vec<((String, i64, String), Value)> = pares
        .into_iter()
        .map(|(cid, seq)| {
            let (ev_uuid, payload) =
                serializar_entidade(conn, "conversa_eventos", (cid, seq).into(), workspace_dir)
                    .unwrap_or_else(|e| {
                        panic!("falha ao serializar conversa_eventos ({cid},{seq}): {e}")
                    });
            let conv_uuid = payload
                .get("conversa_uuid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            ((conv_uuid, seq, ev_uuid), canonizar_json(payload))
        })
        .collect();
    linhas.sort_by(|a, b| a.0.cmp(&b.0));
    linhas.into_iter().map(|(_, v)| v).collect()
}

fn canonizar_json(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let ordenado: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonizar_json(v)))
                .collect();
            let mut out = Map::with_capacity(ordenado.len());
            for (k, v) in ordenado {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(canonizar_json).collect()),
        outro => outro,
    }
}

// ---------- verificação de invariantes locais ----------

/// Verifica todos os invariantes locais obrigatórios de uma réplica:
/// - `sync_inbox` vazia;
/// - `PRAGMA foreign_key_check` limpo;
/// - FTS5 (`busca`) 1-para-1 com `itens` e `notas`, sem duplicatas nem órfãos;
/// - `mencoes` consistente com `#codigo` nos corpos e notas ativas;
/// - `ligacoes` consistente com propriedades de espécie `relacao`.
pub fn verificar_invariantes_locais(conn: &Connection, nome_replica: &str) {
    // 1. sync_inbox vazia
    let inbox_qtd: i64 = conn
        .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        inbox_qtd, 0,
        "[{nome_replica}] sync_inbox deveria estar vazia, mas tem {inbox_qtd} pendência(s)"
    );

    // 2. PRAGMA foreign_key_check
    let fks_quebradas: Vec<(String, i64, String, i64)> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        fks_quebradas.is_empty(),
        "[{nome_replica}] violações de chave estrangeira detectadas: {fks_quebradas:?}"
    );

    // 3. FTS5 (`busca`) consistente com `itens` e `notas`, sem duplicatas
    let mut esperado_fts_itens: Vec<(i64, i64, String)> = conn
        .prepare("SELECT id, id, titulo || char(10) || corpo FROM itens ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut atual_fts_itens: Vec<(i64, i64, String)> = conn
        .prepare("SELECT item_id, ref, texto FROM busca WHERE origem = 'i' ORDER BY ref, item_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    esperado_fts_itens.sort();
    atual_fts_itens.sort();
    assert_eq!(
        atual_fts_itens, esperado_fts_itens,
        "[{nome_replica}] índice FTS5 (itens) divergente ou com duplicatas"
    );

    let mut esperado_fts_notas: Vec<(i64, i64, String)> = conn
        .prepare("SELECT item_id, id, texto FROM notas ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut atual_fts_notas: Vec<(i64, i64, String)> = conn
        .prepare("SELECT item_id, ref, texto FROM busca WHERE origem = 'n' ORDER BY ref, item_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    esperado_fts_notas.sort();
    atual_fts_notas.sort();
    assert_eq!(
        atual_fts_notas, esperado_fts_notas,
        "[{nome_replica}] índice FTS5 (notas) divergente ou com duplicatas"
    );

    // 4. `mencoes` consistente com `#codigo` nos corpos e notas ativas
    let itens_corpos: Vec<(i64, String)> = conn
        .prepare("SELECT id, COALESCE(corpo, '') FROM itens ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut esperado_mencoes: BTreeSet<(i64, String)> = BTreeSet::new();
    for (iid, corpo) in itens_corpos {
        for c in extrair_codigos_citados(&corpo) {
            esperado_mencoes.insert((iid, c));
        }
        let notas_txt: Vec<String> = conn
            .prepare("SELECT texto FROM notas WHERE item_id = ?1 AND apagado_em IS NULL")
            .unwrap()
            .query_map([iid], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for txt in notas_txt {
            let automatica = txt.starts_with("Ligado:")
                || txt.starts_with("Desligado:")
                || txt.find(": ").is_some_and(|i| txt[i..].contains(" → "));
            if !automatica {
                for c in extrair_codigos_citados(&txt) {
                    esperado_mencoes.insert((iid, c));
                }
            }
        }
    }
    let atual_mencoes_vec: Vec<(i64, String)> = conn
        .prepare("SELECT item_id, codigo FROM mencoes ORDER BY item_id, codigo")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let atual_mencoes: BTreeSet<(i64, String)> = atual_mencoes_vec.iter().cloned().collect();
    assert_eq!(
        atual_mencoes_vec.len(),
        atual_mencoes.len(),
        "[{nome_replica}] tabela mencoes contém linhas duplicadas: {atual_mencoes_vec:?}"
    );
    assert_eq!(
        atual_mencoes, esperado_mencoes,
        "[{nome_replica}] tabela mencoes inconsistente com corpos/notas"
    );

    // 5. `ligacoes` consistente com propriedades de espécie `relacao` em `itens.props`
    let props_rel: HashSet<i64> = conn
        .prepare("SELECT id FROM propriedades WHERE especie = 'relacao'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let itens_props: Vec<(i64, String)> = conn
        .prepare("SELECT id, props FROM itens ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut esperado_ligacoes: Vec<(i64, i64, String)> = Vec::new();
    for (iid, props_s) in itens_props {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&props_s) {
            for (k, v) in obj {
                if let Ok(pid) = k.parse::<i64>() {
                    if props_rel.contains(&pid) {
                        if let Some(arr) = v.as_array() {
                            for elem in arr {
                                if let Some(s) = elem.as_str() {
                                    esperado_ligacoes.push((iid, pid, s.to_lowercase()));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut atual_ligacoes: Vec<(i64, i64, String)> = conn
        .prepare("SELECT item_id, prop_id, alvo FROM ligacoes")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    esperado_ligacoes.sort();
    atual_ligacoes.sort();
    assert_eq!(
        atual_ligacoes, esperado_ligacoes,
        "[{nome_replica}] tabela ligacoes inconsistente com itens.props"
    );
}

/// Compara os snapshots canônicos e invariantes locais de 3 réplicas — exige 100% de igualdade.
pub fn assert_convergencia_total(replicas: &[&Replica; 3]) {
    for r in replicas {
        verificar_invariantes_locais(&r.conn, &r.nome);
    }

    let snap_a = snapshot_canonico_com_dir(&replicas[0].conn, replicas[0].workspace_path());
    let snap_b = snapshot_canonico_com_dir(&replicas[1].conn, replicas[1].workspace_path());
    let snap_c = snapshot_canonico_com_dir(&replicas[2].conn, replicas[2].workspace_path());

    comparar_snapshots(&replicas[0].nome, &snap_a, &replicas[1].nome, &snap_b);
    comparar_snapshots(&replicas[1].nome, &snap_b, &replicas[2].nome, &snap_c);
    comparar_snapshots(&replicas[0].nome, &snap_a, &replicas[2].nome, &snap_c);
}

fn comparar_snapshots(nome_x: &str, snap_x: &Value, nome_y: &str, snap_y: &Value) {
    if snap_x == snap_y {
        return;
    }
    let tabelas = [
        "tipos",
        "propriedades",
        "tipo_propriedades",
        "modelos",
        "itens",
        "notas",
        "visoes",
        "versoes",
        "consultas",
        "conversas",
        "conversa_eventos",
        "conversa_tarefas",
    ];
    let mut divergencias = Vec::new();
    for tab in tabelas {
        if snap_x[tab] != snap_y[tab] {
            divergencias.push(format!(
                "=== Tabela '{tab}' divergiu entre {nome_x} e {nome_y} ===\n{nome_x}: {}\n{nome_y}: {}",
                serde_json::to_string_pretty(&snap_x[tab]).unwrap(),
                serde_json::to_string_pretty(&snap_y[tab]).unwrap(),
            ));
        }
    }
    panic!(
        "DIVERGÊNCIA DE CONVERGÊNCIA entre {nome_x} e {nome_y}:\n{}",
        divergencias.join("\n\n")
    );
}

fn extrair_codigos_citados(texto: &str) -> Vec<String> {
    let b = texto.as_bytes();
    let mut v = Vec::new();
    for (i, _) in texto.match_indices('#') {
        let cod = &b[i + 1..(i + 8).min(b.len())];
        let depois = b.get(i + 8);
        if cod.len() == 7
            && cod.iter().all(|c| c.is_ascii_hexdigit())
            && !depois.is_some_and(|c| c.is_ascii_alphanumeric())
        {
            v.push(String::from_utf8_lossy(cod).to_lowercase());
        }
    }
    v
}

fn device_de_hlc(hlc: &str) -> &str {
    let mut partes = hlc.splitn(3, '-');
    let _ = partes.next();
    let _ = partes.next();
    partes.next().unwrap_or("")
}

fn iso_de_ms(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "2033-05-18T03:33:20Z".to_string())
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::sync::aplicador::{uuid_ramo_conflito, uuid_versao_conflito};
    use crate::sync::log::{ler_poda_info, podar_tombstones};
    use crate::sync::tradutor::id_de_uuid;

    const WORKSPACE_TESTE: &str = "11111111-2222-4333-8444-555555555555";

    /// Cenário 1: Reordenação extrema + duplicação + FKs fora de ordem (`sync_inbox`).
    #[test]
    fn cenario_1_reordenacao_extrema_duplicacao_e_fks_fora_de_ordem() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(42);

        // A cria cadeia completa cobrindo todas as 12 tabelas de domínio
        let t0 = rede.avancar_tempo(10);
        let (tipo_id, _) = a
            .criar_tipo("uuid-tipo-1", "Tarefa", "✅", Some("blue"), 1, t0)
            .unwrap();

        let t1 = rede.avancar_tempo(10);
        let (prop_status, _) = a
            .criar_propriedade(
                "uuid-prop-status",
                "Status",
                "status",
                &json!([{"nome": "A fazer", "cor": "gray"}, {"nome": "Feita", "cor": "green"}]),
                &json!({}),
                t1,
            )
            .unwrap();
        let (prop_prio, _) = a
            .criar_propriedade(
                "uuid-prop-prio",
                "Prioridade",
                "selecao",
                &json!([{"nome": "Alta", "cor": "red"}, {"nome": "Media", "cor": "yellow"}]),
                &json!({}),
                rede.avancar_tempo(10),
            )
            .unwrap();
        let (prop_rel, _) = a
            .criar_propriedade(
                "uuid-prop-rel",
                "Bloqueia",
                "relacao",
                &json!([]),
                &json!({"inverso": "Bloqueado por"}),
                rede.avancar_tempo(10),
            )
            .unwrap();

        a.ligar_tipo_propriedade(tipo_id, prop_status, 1, None, rede.avancar_tempo(10))
            .unwrap();
        a.ligar_tipo_propriedade(tipo_id, prop_prio, 2, None, rede.avancar_tempo(10))
            .unwrap();
        a.ligar_tipo_propriedade(tipo_id, prop_rel, 3, None, rede.avancar_tempo(10))
            .unwrap();

        let (_, _) = a
            .criar_modelo(
                "uuid-mod-1",
                tipo_id,
                "Modelo Tarefa",
                "Nova tarefa",
                "## Passos\n- [ ] Um",
                &json!({ prop_status.to_string(): "A fazer", prop_prio.to_string(): "Media" }),
                true,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (_, _) = a
            .criar_visao(
                "uuid-visao-1",
                "Quadro Principal",
                "kanban",
                &json!({
                    "tipos": [tipo_id],
                    "props": { prop_status.to_string(): ["A fazer"] }
                }),
                &json!({
                    "agrupar_por": prop_status,
                    "colunas": [prop_status, prop_prio],
                    "larguras": { "titulo": 320, prop_status.to_string(): 140, prop_prio.to_string(): 120 },
                    "ordenar": { "prop": prop_prio, "asc": true },
                    "secoes": [
                        {
                            "titulo": "Criticas",
                            "filtro": {
                                "tipos": [tipo_id],
                                "props": { prop_prio.to_string(): ["Alta"] }
                            }
                        }
                    ]
                }),
                1,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (item_alvo, _) = a
            .criar_item(
                "uuid-item-alvo",
                "aa11bb2",
                "Doc Alvo",
                Some(tipo_id),
                "Base do alvo",
                Some("/home/paulo/atelier/trabalho/itens/aa11bb2"),
                &json!({ prop_status.to_string(): "A fazer" }),
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (item_id, _) = a
            .criar_item(
                "uuid-item-1",
                "cc33dd4",
                "Doc Principal",
                Some(tipo_id),
                "Depende de #aa11bb2 para concluir",
                Some("/home/paulo/atelier/trabalho/itens/cc33dd4"),
                &json!({
                    prop_status.to_string(): "A fazer",
                    prop_prio.to_string(): "Alta",
                    prop_rel.to_string(): ["aa11bb2"]
                }),
                true,
                rede.avancar_tempo(10),
            )
            .unwrap();
        let _ = item_alvo;

        let (nota_id, _) = a
            .criar_nota(
                "uuid-nota-1",
                item_id,
                "Nota importante citando #aa11bb2",
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (_, _) = a
            .criar_versao(
                "uuid-versao-1",
                "nota",
                nota_id,
                "Rascunho antigo da nota",
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (_, _) = a
            .criar_consulta(
                "uuid-consulta-1",
                "Contagem",
                "SELECT COUNT(*) FROM itens",
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (conv_pai, _) = a
            .criar_conversa(
                "uuid-conv-pai",
                Some(item_id),
                None,
                "Planejamento",
                "claude",
                &json!({"importar": true}),
                1,
                Some("sess-a-local"),
                Some("/home/paulo/privado"),
                true,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (conv_filha, _) = a
            .criar_conversa(
                "uuid-conv-filha",
                Some(item_id),
                Some(conv_pai),
                "Subtarefa",
                "codex",
                &json!({}),
                1,
                Some("sess-filha-a"),
                Some("/home/paulo/privado"),
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (tarefa_id, _) = a
            .criar_tarefa(
                "uuid-tarefa-1",
                conv_pai,
                conv_filha,
                "Executar build",
                "Rodar cargo test",
                "/home/paulo/atelier/trabalho/itens/cc33dd4",
                "@bancada/itens/cc33dd4",
                rede.avancar_tempo(10),
            )
            .unwrap();

        a.criar_evento(
            "uuid-ev-1",
            conv_pai,
            1,
            "retorno",
            &json!({
                "tarefas": [{ "id": tarefa_id, "titulo": "Executar build", "estado": "pronta" }],
                "entrada_arquivo": "/home/paulo/atelier/trabalho/conversas/uuid-conv-pai/anexos/anexo-1234.txt"
            }),
            1,
            1,
            rede.avancar_tempo(10),
        )
        .unwrap();

        let ops_a = rede.coletar_de(&a).unwrap();
        assert_eq!(ops_a.len(), 18, "esperava todas as 18 ops das 12 tabelas");

        // B recebe na ordem EXATAMENTE REVERSA com duplicação 2x
        let res_b = rede
            .entregar_ops(&b, &ops_a, PerfilEntrega::ReversaComDuplicatas { repeticoes: 2 })
            .unwrap();
        let qtd_enfileiradas_b = res_b
            .iter()
            .filter(|r| matches!(r, ResultadoAplicacao::EnfileiradaInbox { .. }))
            .count();
        let qtd_duplicatas_b = res_b
            .iter()
            .filter(|r| matches!(r, ResultadoAplicacao::IgnoradaDuplicata))
            .count();
        assert!(
            qtd_enfileiradas_b > 0,
            "entrega reversa deveria enfileirar dependentes em sync_inbox"
        );
        assert!(
            qtd_duplicatas_b > 0,
            "duplicação 2x deveria gerar IgnoradaDuplicata"
        );

        // C recebe embaralhado por seed com duplicação 3x
        let _res_c = rede
            .entregar_ops(&c, &ops_a, PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 3 })
            .unwrap();

        // Verifica que campos locais de conversa não vazaram para B nem C
        for rep in [&b, &c] {
            let (sess, cwd, yolo): (Option<String>, Option<String>, i64) = rep
                .conn
                .query_row(
                    "SELECT sessao, cwd, yolo FROM conversas WHERE uuid = 'uuid-conv-pai'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert!(sess.is_none() && cwd.is_none() && yolo == 0);
        }

        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 2: Lacunas e partição com `props_hlc` (merge por propriedade sem perda).
    #[test]
    fn cenario_2_lacunas_e_particao_com_props_hlc() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(2026);

        // Estado inicial compartilhado: 3 propriedades (status, prioridade, dono) + 1 documento
        let (p_status, _) = a
            .criar_propriedade("u-p-status", "Status", "status", &json!([]), &json!({}), rede.avancar_tempo(10))
            .unwrap();
        let (p_prio, _) = a
            .criar_propriedade("u-p-prio", "Prioridade", "selecao", &json!([]), &json!({}), rede.avancar_tempo(10))
            .unwrap();
        let (p_dono, _) = a
            .criar_propriedade("u-p-dono", "Dono", "texto", &json!([]), &json!({}), rede.avancar_tempo(10))
            .unwrap();
        let (item_a, _) = a
            .criar_item(
                "u-doc-merge",
                "1020304",
                "Documento Compartilhado",
                None,
                "Texto inicial",
                None,
                &json!({
                    p_status.to_string(): "A fazer",
                    p_prio.to_string(): "Media",
                    p_dono.to_string(): "Paulo"
                }),
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();

        // Propaga estado inicial para B e C com perfis distintos (gerando IDs locais variados se houver)
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();
        assert_convergencia_total(&[&a, &b, &c]);

        // Partição total: A, B e C editam concorrentemente o mesmo documento offline
        rede.isolar(&a.device.device_id);
        rede.isolar(&b.device.device_id);
        rede.isolar(&c.device.device_id);

        // A muda apenas `status`
        let pa_status = id_de_uuid(&a.conn, "propriedades", "u-p-status").unwrap().unwrap();
        let pa_prio = id_de_uuid(&a.conn, "propriedades", "u-p-prio").unwrap().unwrap();
        let pa_dono = id_de_uuid(&a.conn, "propriedades", "u-p-dono").unwrap().unwrap();
        a.atualizar_item(
            item_a,
            None,
            None,
            Some(&json!({
                pa_status.to_string(): "Em andamento",
                pa_prio.to_string(): "Media",
                pa_dono.to_string(): "Paulo"
            })),
            None,
            rede.avancar_tempo(100),
        )
        .unwrap();

        // B muda apenas `prioridade`
        let item_b = id_de_uuid(&b.conn, "itens", "u-doc-merge").unwrap().unwrap();
        let pb_status = id_de_uuid(&b.conn, "propriedades", "u-p-status").unwrap().unwrap();
        let pb_prio = id_de_uuid(&b.conn, "propriedades", "u-p-prio").unwrap().unwrap();
        let pb_dono = id_de_uuid(&b.conn, "propriedades", "u-p-dono").unwrap().unwrap();
        b.atualizar_item(
            item_b,
            None,
            None,
            Some(&json!({
                pb_status.to_string(): "A fazer",
                pb_prio.to_string(): "Alta",
                pb_dono.to_string(): "Paulo"
            })),
            None,
            rede.avancar_tempo(100),
        )
        .unwrap();

        // C remove `dono` e ativa `favorito = true`
        let item_c = id_de_uuid(&c.conn, "itens", "u-doc-merge").unwrap().unwrap();
        let pc_status = id_de_uuid(&c.conn, "propriedades", "u-p-status").unwrap().unwrap();
        let pc_prio = id_de_uuid(&c.conn, "propriedades", "u-p-prio").unwrap().unwrap();
        c.atualizar_item(
            item_c,
            None,
            None,
            Some(&json!({
                pc_status.to_string(): "A fazer",
                pc_prio.to_string(): "Media"
            })),
            Some(true),
            rede.avancar_tempo(100),
        )
        .unwrap();

        // Coleta as 3 mutações concorrentes e cura a partição com ordens distintas e lacuna temporária
        let op_a = rede.coletar_de(&a).unwrap();
        let op_b = rede.coletar_de(&b).unwrap();
        let op_c = rede.coletar_de(&c).unwrap();
        rede.curar_particao();

        // A recebe C depois B (com lacuna na primeira op)
        let mut para_a = Vec::new();
        para_a.extend(op_b.clone());
        para_a.extend(op_c.clone());
        rede.entregar_ops(&a, &para_a, PerfilEntrega::ComLacuna { indice_retido: 0 })
            .unwrap();

        // B recebe A depois C em ordem reversa
        let mut para_b = Vec::new();
        para_b.extend(op_a.clone());
        para_b.extend(op_c.clone());
        rede.entregar_ops(&b, &para_b, PerfilEntrega::OrdemReversa)
            .unwrap();

        // C recebe A e B embaralhados com duplicatas
        let mut para_c = Vec::new();
        para_c.extend(op_a);
        para_c.extend(op_b);
        rede.entregar_ops(&c, &para_c, PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 2 })
            .unwrap();

        assert_convergencia_total(&[&a, &b, &c]);

        // Valida que TODAS as mudanças concorrentes foram preservadas sem perda
        let snap = snapshot_canonico_com_dir(&a.conn, a.workspace_path());
        let doc = &snap["itens"][0];
        assert_eq!(doc["props"]["u-p-status"], json!("Em andamento"));
        assert_eq!(doc["props"]["u-p-prio"], json!("Alta"));
        assert!(doc["props"].get("u-p-dono").is_none(), "dono deveria ter sido removido");
        assert!(
            doc["props_hlc"].get("u-p-dono").is_some(),
            "props_hlc deve preservar tombstone da propriedade removida"
        );
        assert_eq!(doc["favorito"], json!(true));
    }

    /// Cenário 3: Conflitos reais em texto (`itens.corpo` e `notas.texto`) vs. cadeia linear fora de ordem.
    #[test]
    fn cenario_3_conflitos_reais_em_texto_vs_cadeia_linear_fora_de_ordem() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(3030);

        // Parte 1: Conflito real concorrente em itens.corpo e notas.texto
        let (item_a, _) = a
            .criar_item("u-item-conf", "1112223", "Doc Conflito", None, "Corpo Base", None, &json!({}), false, rede.avancar_tempo(10))
            .unwrap();
        let (nota_a, _) = a
            .criar_nota("u-nota-conf", item_a, "Nota Base", rede.avancar_tempo(10))
            .unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();

        // Partição entre A e B
        rede.isolar(&b.device.device_id);
        let op_ia = a
            .atualizar_item(item_a, None, Some("Corpo editado por A"), None, None, rede.avancar_tempo(50))
            .unwrap();
        let op_na = a
            .atualizar_nota(nota_a, "Nota editada por A", rede.avancar_tempo(10))
            .unwrap();

        let item_b = id_de_uuid(&b.conn, "itens", "u-item-conf").unwrap().unwrap();
        let nota_b = id_de_uuid(&b.conn, "notas", "u-nota-conf").unwrap().unwrap();
        let op_ib = b
            .atualizar_item(item_b, None, Some("Corpo editado por B (vencedor)"), None, None, rede.avancar_tempo(50))
            .unwrap();
        let op_nb = b
            .atualizar_nota(nota_b, "Nota editada por B (vencedor)", rede.avancar_tempo(10))
            .unwrap();

        // Cura partição e entrega em ordens distintas (A recebe B, B recebe A, C recebe reverso)
        rede.curar_particao();
        rede.coletar_todas(&[&a, &b, &c]).unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemReversa)
            .unwrap();

        assert_convergencia_total(&[&a, &b, &c]);

        // Valida vencedor LWW ativo e exatamente 2 versões de conflito (1 item + 1 nota) com UUID determinístico
        let expected_v_item = uuid_versao_conflito("itens", "u-item-conf", &op_ib.hlc, &op_ia.hlc);
        let expected_v_nota = uuid_versao_conflito("notas", "u-nota-conf", &op_nb.hlc, &op_na.hlc);

        for rep in [&a, &b, &c] {
            let corpo: String = rep
                .conn
                .query_row("SELECT corpo FROM itens WHERE uuid = 'u-item-conf'", [], |r| r.get(0))
                .unwrap();
            let texto: String = rep
                .conn
                .query_row("SELECT texto FROM notas WHERE uuid = 'u-nota-conf'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(corpo, "Corpo editado por B (vencedor)");
            assert_eq!(texto, "Nota editada por B (vencedor)");

            let versoes_conf: Vec<(String, String, String)> = rep
                .conn
                .prepare("SELECT uuid, alvo, conteudo FROM versoes WHERE conflito = 1 ORDER BY alvo")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                versoes_conf,
                vec![
                    (expected_v_item.clone(), "item".to_string(), "Corpo editado por A".to_string()),
                    (expected_v_nota.clone(), "nota".to_string(), "Nota editada por A".to_string()),
                ],
                "réplica '{}' não convergiu na versão de conflito",
                rep.nome
            );
        }

        // Parte 2: Cadeia linear de 3 edições sequenciais de A entregue fora de ordem (v3, v1, v2) -> ZERO falso conflito!
        let (item_lin, op_v1) = a
            .criar_item("u-item-lin", "4445556", "Linear", None, "v1", None, &json!({}), false, rede.avancar_tempo(50))
            .unwrap();
        let op_v2 = a
            .atualizar_item(item_lin, None, Some("v2"), None, None, rede.avancar_tempo(50))
            .unwrap();
        let op_v3 = a
            .atualizar_item(item_lin, None, Some("v3"), None, None, rede.avancar_tempo(50))
            .unwrap();

        let fora_de_ordem = vec![op_v3, op_v1, op_v2];
        rede.entregar_ops(&b, &fora_de_ordem, PerfilEntrega::OrdemNormal).unwrap();
        rede.entregar_ops(&c, &fora_de_ordem, PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 2 })
            .unwrap();

        for rep in [&a, &b, &c] {
            let corpo: String = rep
                .conn
                .query_row("SELECT corpo FROM itens WHERE uuid = 'u-item-lin'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(corpo, "v3");
            let conf_lin: i64 = rep
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM versoes v JOIN itens i ON v.alvo = 'item' AND v.alvo_id = i.id \
                     WHERE i.uuid = 'u-item-lin' AND v.conflito = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(conf_lin, 0, "cadeia linear fora de ordem gerou falso conflito em {}", rep.nome);
        }

        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 4: Colisões `UNIQUE` em todas as restrições da §5.5.
    #[test]
    fn cenario_4_colisoes_unique_em_todas_restricoes() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(4040);

        // Base compartilhada: 1 tipo para os modelos concorrentes e 1 propriedade de relação
        let (tipo_base_a, _) = a
            .criar_tipo("u-tipo-base", "BaseModelos", "📦", None, 0, rede.avancar_tempo(10))
            .unwrap();
        let (prop_rel_a, _) = a
            .criar_propriedade(
                "u-prop-rel",
                "Depende de",
                "relacao",
                &json!([]),
                &json!({"inverso": "Desbloqueia"}),
                rede.avancar_tempo(10),
            )
            .unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();

        // Partição: A, B e C criam concorrentemente entidades colidindo em todas as restrições UNIQUE
        rede.isolar(&a.device.device_id);
        rede.isolar(&b.device.device_id);
        rede.isolar(&c.device.device_id);

        let tipo_base_b = id_de_uuid(&b.conn, "tipos", "u-tipo-base").unwrap().unwrap();

        // A cria (HLCs menores -> perde as colisões)
        a.criar_tipo("u-t-a", "Tarefa", "✅", None, 1, rede.avancar_tempo(10)).unwrap();
        a.criar_propriedade("u-p-a", "Cliente", "texto", &json!([]), &json!({}), rede.avancar_tempo(10)).unwrap();
        a.criar_consulta("u-c-a", "Pendencias", "SELECT 1", rede.avancar_tempo(10)).unwrap();
        a.criar_item("u-i-a", "dead123", "Item A", Some(tipo_base_a), "Original A", None, &json!({}), false, rede.avancar_tempo(10)).unwrap();
        // Terceiro item X criado em A referenciando o código "dead123" (de Item A) em relação e menção
        a.criar_item(
            "u-i-x",
            "beef456",
            "Item X",
            Some(tipo_base_a),
            "Aponta para #dead123",
            None,
            &json!({ prop_rel_a.to_string(): ["dead123"] }),
            false,
            rede.avancar_tempo(10),
        )
        .unwrap();
        a.criar_modelo("u-m-a", tipo_base_a, "Padrao A", "TA", "", &json!({}), true, rede.avancar_tempo(10)).unwrap();

        // C também cria um tipo colidindo 3-way com A e B ("TAREFA", HLC intermediário entre A e B)
        c.criar_tipo("u-t-c", "TAREFA", "⚡", None, 3, rede.avancar_tempo(20)).unwrap();

        // B cria depois (HLCs maiores -> vence as colisões)
        b.criar_tipo("u-t-b", "tarefa", "🔥", None, 2, rede.avancar_tempo(50)).unwrap();
        b.criar_propriedade("u-p-b", "cliente", "texto", &json!([]), &json!({}), rede.avancar_tempo(10)).unwrap();
        b.criar_consulta("u-c-b", "Pendencias", "SELECT 2", rede.avancar_tempo(10)).unwrap();
        b.criar_item("u-i-b", "dead123", "Item B", Some(tipo_base_b), "Original B", None, &json!({}), false, rede.avancar_tempo(10)).unwrap();
        b.criar_modelo("u-m-b", tipo_base_b, "Padrao B", "TB", "", &json!({}), true, rede.avancar_tempo(10)).unwrap();

        // Cura partição e sincroniza A, B e C em ordens embaralhadas distintas
        rede.curar_particao();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();

        assert_convergencia_total(&[&a, &b, &c]);

        // Confere resultados determinísticos esperados em todas as réplicas
        for rep in [&a, &b, &c] {
            let nome_ta: String = rep.conn.query_row("SELECT nome FROM tipos WHERE uuid = 'u-t-a'", [], |r| r.get(0)).unwrap();
            let nome_tb: String = rep.conn.query_row("SELECT nome FROM tipos WHERE uuid = 'u-t-b'", [], |r| r.get(0)).unwrap();
            let nome_tc: String = rep.conn.query_row("SELECT nome FROM tipos WHERE uuid = 'u-t-c'", [], |r| r.get(0)).unwrap();
            assert_eq!(nome_tb, "tarefa");
            assert_eq!(nome_tc, "TAREFA (2)");
            assert_eq!(nome_ta, "Tarefa (3)");

            let nome_pa: String = rep.conn.query_row("SELECT nome FROM propriedades WHERE uuid = 'u-p-a'", [], |r| r.get(0)).unwrap();
            let nome_pb: String = rep.conn.query_row("SELECT nome FROM propriedades WHERE uuid = 'u-p-b'", [], |r| r.get(0)).unwrap();
            assert_eq!(nome_pb, "cliente");
            assert_eq!(nome_pa, "Cliente (2)");

            let nome_ca: String = rep.conn.query_row("SELECT nome FROM consultas WHERE uuid = 'u-c-a'", [], |r| r.get(0)).unwrap();
            let nome_cb: String = rep.conn.query_row("SELECT nome FROM consultas WHERE uuid = 'u-c-b'", [], |r| r.get(0)).unwrap();
            assert_eq!(nome_cb, "Pendencias");
            assert_eq!(nome_ca, "Pendencias (2)");

            let cod_ia: String = rep.conn.query_row("SELECT codigo FROM itens WHERE uuid = 'u-i-a'", [], |r| r.get(0)).unwrap();
            let cod_ib: String = rep.conn.query_row("SELECT codigo FROM itens WHERE uuid = 'u-i-b'", [], |r| r.get(0)).unwrap();
            // M8: desempate imutável por (criado_em ASC, uuid ASC) — u-i-a foi criado antes e mantém "dead123"
            assert_eq!(cod_ia, "dead123");
            assert_ne!(cod_ib, "dead123");
            assert_eq!(cod_ib.len(), 7);

            // Item X continua apontando para o novo código de Item A em TODAS as réplicas!
            let ix_id = id_de_uuid(&rep.conn, "itens", "u-i-x").unwrap().unwrap();
            let alvos_x: Vec<String> = rep
                .conn
                .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1")
                .unwrap()
                .query_map([ix_id], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(alvos_x, vec![cod_ia], "relação de Item X divergiu em {}", rep.nome);

            let padroes: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM modelos WHERE padrao = 1", [], |r| r.get(0))
                .unwrap();
            assert_eq!(padroes, 1, "deve haver exatamente 1 modelo padrão em {}", rep.nome);
            let mb_padrao: bool = rep
                .conn
                .query_row("SELECT padrao != 0 FROM modelos WHERE uuid = 'u-m-b'", [], |r| r.get(0))
                .unwrap();
            assert!(mb_padrao);
        }
    }

    /// Cenário 5: Conversas, `ramo()` em *split-brain* offline, `conversa.cortar` e preservação de `yolo`/`cwd`/`executor_device_id`.
    #[test]
    fn cenario_5_conversas_ramo_split_brain_cortar_e_preservacao_local() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(5050);

        let (item_a, _) = a
            .criar_item("u-it-conv", "aa77bb8", "Projeto Sync", None, "Corpo", None, &json!({}), false, rede.avancar_tempo(10))
            .unwrap();

        // Conversa 1: split-brain com gerações diferentes (A gen=2 vs B gen=3)
        let (conv1_a, _) = a
            .criar_conversa(
                "u-conv-1",
                Some(item_a),
                None,
                "Arquitetura",
                "claude",
                &json!({}),
                1,
                Some("sess-a-1"),
                Some("/home/paulo/proj-a"),
                true,
                rede.avancar_tempo(10),
            )
            .unwrap();
        a.criar_evento("u-ev-c1-1", conv1_a, 1, "usuario", &json!({"texto": "inicio"}), 1, 1, rede.avancar_tempo(10))
            .unwrap();

        // Conversa 2: split-brain com MESMA geração (gen=2) e HLC diferente
        let (conv2_a, _) = a
            .criar_conversa(
                "u-conv-2",
                Some(item_a),
                None,
                "Revisao",
                "codex",
                &json!({}),
                2,
                Some("sess-a-2"),
                Some("/home/paulo/proj-a2"),
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();

        // Conversa 3: será cortada em C com `conversa.cortar`
        let (conv3_a, _) = a
            .criar_conversa(
                "u-conv-3",
                Some(item_a),
                None,
                "Historico Cortado",
                "claude",
                &json!({}),
                1,
                Some("sess-a-3"),
                Some("/home/paulo/proj-a3"),
                true,
                rede.avancar_tempo(10),
            )
            .unwrap();
        a.criar_evento("u-ev-c3-1", conv3_a, 1, "usuario", &json!({"texto": "mantem"}), 1, 1, rede.avancar_tempo(10)).unwrap();
        a.criar_evento("u-ev-c3-2", conv3_a, 2, "agente", &json!({"texto": "cortar-2"}), 1, 1, rede.avancar_tempo(10)).unwrap();
        a.criar_evento("u-ev-c3-3", conv3_a, 3, "usuario", &json!({"texto": "cortar-3"}), 1, 1, rede.avancar_tempo(10)).unwrap();

        // Tarefa vinculada a conv1 com executor_device_id e pasta_rel
        a.criar_tarefa(
            "u-tar-1",
            conv1_a,
            conv2_a,
            "Implementar",
            "Fazer modulo",
            "/home/paulo/atelier/trabalho/itens/aa77bb8",
            "@bancada/itens/aa77bb8",
            rede.avancar_tempo(10),
        )
        .unwrap();

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();

        // Configura valores estritamente locais distintos em B e C (sessao, cwd, yolo)
        b.conn
            .execute(
                "UPDATE conversas SET sessao = 'sess-win-b', sessao_agente = 'ag-win', \
                 cwd = 'C:\\Users\\paulo\\proj-win', yolo = 1 WHERE uuid = 'u-conv-1'",
                [],
            )
            .unwrap();
        c.conn
            .execute(
                "UPDATE conversas SET sessao = 'sess-srv-c', sessao_agente = 'ag-srv', \
                 cwd = '/srv/proj-c', yolo = 0 WHERE uuid = 'u-conv-1'",
                [],
            )
            .unwrap();

        // Partição: A, B e C divergem offline
        rede.isolar(&a.device.device_id);
        rede.isolar(&b.device.device_id);
        rede.isolar(&c.device.device_id);

        // conv1: A assume gen=2 e escreve seq=2 e seq=3; B assume gen=3 e escreve seq=2 e seq=3
        a.assumir_conversa(conv1_a, 2, rede.avancar_tempo(20)).unwrap();
        a.criar_evento("u-ev-c1-a2", conv1_a, 2, "usuario", &json!({"texto": "A-2"}), 2, 1, rede.avancar_tempo(10)).unwrap();
        a.criar_evento("u-ev-c1-a3", conv1_a, 3, "agente", &json!({"texto": "A-3"}), 2, 1, rede.avancar_tempo(10)).unwrap();

        let conv1_b = id_de_uuid(&b.conn, "conversas", "u-conv-1").unwrap().unwrap();
        b.assumir_conversa(conv1_b, 3, rede.avancar_tempo(20)).unwrap();
        b.criar_evento("u-ev-c1-b2", conv1_b, 2, "usuario", &json!({"texto": "B-2"}), 3, 1, rede.avancar_tempo(10)).unwrap();
        b.criar_evento("u-ev-c1-b3", conv1_b, 3, "agente", &json!({"texto": "B-3"}), 3, 1, rede.avancar_tempo(10)).unwrap();

        // conv2: A e B escrevem seq=1 na MESMA geração (gen=2), mas B tem HLC maior
        a.criar_evento("u-ev-c2-a1", conv2_a, 1, "usuario", &json!({"texto": "SameGen A"}), 2, 1, rede.avancar_tempo(10)).unwrap();
        let conv2_b = id_de_uuid(&b.conn, "conversas", "u-conv-2").unwrap().unwrap();
        b.criar_evento("u-ev-c2-b1", conv2_b, 1, "usuario", &json!({"texto": "SameGen B"}), 2, 1, rede.avancar_tempo(30)).unwrap();

        // conv3: C executa conversa.cortar a partir de seq=2 (gen=1)
        let conv3_c = id_de_uuid(&c.conn, "conversas", "u-conv-3").unwrap().unwrap();
        c.cortar_conversa(conv3_c, 2, 1, rede.avancar_tempo(20)).unwrap();

        // conv4 (criada em C já com corte): testa `conversa.cortar` chegando ANTES dos eventos em A e B (ordem reversa!)
        let (conv4_c, _) = c
            .criar_conversa(
                "u-conv-4",
                None,
                None,
                "Corte Reverso",
                "claude",
                &json!({}),
                1,
                None,
                None,
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();
        c.criar_evento("u-ev-c4-1", conv4_c, 1, "usuario", &json!({"texto": "fica"}), 1, 1, rede.avancar_tempo(10)).unwrap();
        c.criar_evento("u-ev-c4-2", conv4_c, 2, "agente", &json!({"texto": "deve-ser-cortado"}), 1, 1, rede.avancar_tempo(10)).unwrap();
        c.cortar_conversa(conv4_c, 2, 1, rede.avancar_tempo(10)).unwrap();

        // Cura partição e entrega com ordens adversariais (reversa + embaralhada)
        rede.curar_particao();
        rede.coletar_todas(&[&a, &b, &c]).unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemReversa)
            .unwrap();

        assert_convergencia_total(&[&a, &b, &c]);

        // Verifica bifurcação determinística em conv1 e conv2
        let ramo1_esperado = uuid_ramo_conflito("u-conv-1", 2, &a.device.device_id);
        let ramo2_esperado = uuid_ramo_conflito("u-conv-2", 2, &a.device.device_id);

        for rep in [&a, &b, &c] {
            let tit_r1: String = rep
                .conn
                .query_row("SELECT titulo FROM conversas WHERE uuid = ?1", [&ramo1_esperado], |r| r.get(0))
                .unwrap();
            assert_eq!(tit_r1, format!("Arquitetura (conflito offline — {})", a.device.device_id));

            let tit_r2: String = rep
                .conn
                .query_row("SELECT titulo FROM conversas WHERE uuid = ?1", [&ramo2_esperado], |r| r.get(0))
                .unwrap();
            assert_eq!(tit_r2, format!("Revisao (conflito offline — {})", a.device.device_id));

            // conv3 e conv4 devem conter apenas seq=1 após conversa.cortar (inclusive entregue em ordem reversa!)
            for conv_u in ["u-conv-3", "u-conv-4"] {
                let cid_c = id_de_uuid(&rep.conn, "conversas", conv_u).unwrap().unwrap();
                let seqs_c: Vec<i64> = rep
                    .conn
                    .prepare("SELECT seq FROM conversa_eventos WHERE conversa_id = ?1 ORDER BY seq")
                    .unwrap()
                    .query_map([cid_c], |r| r.get(0))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(seqs_c, vec![1], "conversa.cortar falhou em {conv_u} na réplica {}", rep.nome);
            }

            // Tarefa preservou executor_device_id e pasta_rel
            let (exec_id, pasta_rel): (String, String) = rep
                .conn
                .query_row(
                    "SELECT executor_device_id, pasta_rel FROM conversa_tarefas WHERE uuid = 'u-tar-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(exec_id, a.device.device_id);
            assert_eq!(pasta_rel, "@bancada/itens/aa77bb8");
        }

        // Campos estritamente locais (sessao, cwd, yolo) permaneceram INTACTOS em A, B e C
        let (sa, cwda, ya): (Option<String>, Option<String>, i64) = a
            .conn
            .query_row("SELECT sessao, cwd, yolo FROM conversas WHERE uuid = 'u-conv-1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((sa.as_deref(), cwda.as_deref(), ya), (Some("sess-a-1"), Some("/home/paulo/proj-a"), 1));

        let (sb, cwdb, yb): (Option<String>, Option<String>, i64) = b
            .conn
            .query_row("SELECT sessao, cwd, yolo FROM conversas WHERE uuid = 'u-conv-1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((sb.as_deref(), cwdb.as_deref(), yb), (Some("sess-win-b"), Some(r"C:\Users\paulo\proj-win"), 1));

        let (sc, cwdc, yc): (Option<String>, Option<String>, i64) = c
            .conn
            .query_row("SELECT sessao, cwd, yolo FROM conversas WHERE uuid = 'u-conv-1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!((sc.as_deref(), cwdc.as_deref(), yc), (Some("sess-srv-c"), Some("/srv/proj-c"), 0));
    }

    /// Cenário 6: Poda, épocas e anti-ressurreição.
    #[test]
    fn cenario_6_poda_epocas_e_anti_ressurreicao() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(6060);

        let (item_a, _) = a
            .criar_item("u-it-del", "9988776", "Vai Morrer", None, "Texto", None, &json!({}), false, rede.avancar_tempo(10))
            .unwrap();
        let (nota_a, _) = a
            .criar_nota("u-nt-del", item_a, "Nota que vai morrer", rede.avancar_tempo(10))
            .unwrap();

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();
        assert_convergencia_total(&[&a, &b, &c]);

        // C fica offline e faz uma edição antiga (anterior ao tombstone/cutoff)
        rede.isolar(&c.device.device_id);
        let item_c = id_de_uuid(&c.conn, "itens", "u-it-del").unwrap().unwrap();
        let nota_c = id_de_uuid(&c.conn, "notas", "u-nt-del").unwrap().unwrap();
        let op_zumbi_item = c
            .atualizar_item(item_c, Some("Tentativa Zumbi"), Some("Ressuscita?"), None, None, rede.avancar_tempo(10))
            .unwrap();
        let op_zumbi_nota = c
            .atualizar_nota(nota_c, "Nota Zumbi", rede.avancar_tempo(10))
            .unwrap();

        // A apaga definitivamente nota e item (tombstones com HLC maior que o de C) e propaga para B
        let op_tomb_nota = a
            .apagar_definitivamente("notas", nota_a.into(), "u-nt-del", rede.avancar_tempo(50))
            .unwrap();
        let op_tomb_item = a
            .apagar_definitivamente("itens", item_a.into(), "u-it-del", rede.avancar_tempo(10))
            .unwrap();

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();

        // B executa poda de tombstones avançando poda_epoca (1 -> 2) e poda_cutoff_hlc
        let podados = podar_tombstones(&b.conn, &op_tomb_item.hlc).unwrap();
        assert_eq!(podados, 2, "B deveria podar os 2 tombstones (nota + item)");
        let (epoca_b, cutoff_b) = ler_poda_info(&b.conn).unwrap();
        assert_eq!(epoca_b, 2);
        assert_eq!(cutoff_b, op_tomb_item.hlc);

        // C tenta reenviar seus upserts antigos para A (protegido por sync_tombstones) e B (protegido por poda_cutoff_hlc!)
        let res_a = rede
            .entregar_ops(&a, &[op_zumbi_item.clone(), op_zumbi_nota.clone()], PerfilEntrega::OrdemNormal)
            .unwrap();
        assert_eq!(
            res_a,
            vec![
                ResultadoAplicacao::IgnoradaAntigaOuTombstone,
                ResultadoAplicacao::IgnoradaAntigaOuTombstone
            ]
        );

        let res_b = rede
            .entregar_ops(&b, &[op_zumbi_item, op_zumbi_nota], PerfilEntrega::OrdemNormal)
            .unwrap();
        assert_eq!(
            res_b,
            vec![
                ResultadoAplicacao::IgnoradaAntigaOuTombstone,
                ResultadoAplicacao::IgnoradaAntigaOuTombstone
            ]
        );

        // Nenhum dos dois ressuscitou em A nem em B
        for rep in [&a, &b] {
            assert!(id_de_uuid(&rep.conn, "itens", "u-it-del").unwrap().is_none());
            assert!(id_de_uuid(&rep.conn, "notas", "u-nt-del").unwrap().is_none());
        }

        // Cura partição e entrega tombstones de A para C -> todas as 3 convergem sem as entidades
        rede.curar_particao();
        rede.entregar_ops(&c, &[op_tomb_item, op_tomb_nota], PerfilEntrega::OrdemNormal)
            .unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();

        assert!(id_de_uuid(&c.conn, "itens", "u-it-del").unwrap().is_none());
        assert!(id_de_uuid(&c.conn, "notas", "u-nt-del").unwrap().is_none());
        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 7: Fuzz determinístico multi-seed (5 seeds × dezenas de ops aleatórias entre A, B e C
    /// com partições, entregas embaralhadas, reversas e duplicadas).
    #[test]
    fn cenario_7_fuzz_deterministico_multi_seed() {
        for seed in [101u64, 202, 303, 404, 505] {
            let workspace_id = format!("fuzz-bancada-{seed}");
            let [a, b, c] = Replica::trio_padrao(&workspace_id).unwrap();
            let mut rede = RedeSimulada::nova(seed);
            let mut rng = Prng::novo(seed ^ 0x5a5a_a5a5_1234_5678);

            // Semeia 2 tipos e 3 propriedades compartilhadas (incluindo 1 relação)
            let (t_base, _) = a
                .criar_tipo(&rng.uuid(), "DocFuzz", "📄", None, 1, rede.avancar_tempo(10))
                .unwrap();
            let p_status_u = rng.uuid();
            let p_prio_u = rng.uuid();
            let p_rel_u = rng.uuid();
            let (p_st, _) = a
                .criar_propriedade(&p_status_u, "Status", "status", &json!([]), &json!({}), rede.avancar_tempo(10))
                .unwrap();
            let (p_pr, _) = a
                .criar_propriedade(&p_prio_u, "Prioridade", "selecao", &json!([]), &json!({}), rede.avancar_tempo(10))
                .unwrap();
            let (p_rl, _) = a
                .criar_propriedade(&p_rel_u, "Relacionado", "relacao", &json!([]), &json!({"inverso": "Relacionado"}), rede.avancar_tempo(10))
                .unwrap();
            a.ligar_tipo_propriedade(t_base, p_st, 1, None, rede.avancar_tempo(10)).unwrap();
            a.ligar_tipo_propriedade(t_base, p_pr, 2, None, rede.avancar_tempo(10)).unwrap();
            a.ligar_tipo_propriedade(t_base, p_rl, 3, None, rede.avancar_tempo(10)).unwrap();
            rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
                .unwrap();

            let replicas = [&a, &b, &c];
            let mut itens_uuids: Vec<String> = Vec::new();
            let mut notas_uuids: Vec<String> = Vec::new();
            let mut convs_uuids: Vec<String> = Vec::new();
            let mut seq_por_conv: HashMap<String, i64> = HashMap::new();
            let mut seq_global = 0usize;

            for passo in 0..75 {
                seq_global += 1;
                let r = replicas[rng.next_usize(3)];
                let ts = rede.avancar_tempo(10 + (rng.next_u64() % 40));

                // Alterna partições aleatórias periodicamente
                if passo % 15 == 5 {
                    let vitima = replicas[rng.next_usize(3)];
                    rede.isolar(&vitima.device.device_id);
                } else if passo % 15 == 12 {
                    rede.curar_particao();
                    let perfil = match rng.next_usize(4) {
                        0 => PerfilEntrega::Embaralhada,
                        1 => PerfilEntrega::OrdemReversa,
                        2 => PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 2 },
                        _ => PerfilEntrega::ComLacuna { indice_retido: 0 },
                    };
                    rede.gossip_ate_quiescencia(&replicas, perfil).unwrap();
                }

                let acao = rng.next_usize(10);
                match acao {
                    // Criar novo item (com props e possível relação/menção)
                    0 | 1 => {
                        let u = rng.uuid();
                        let cod = rng.codigo_7hex();
                        let tid = id_de_uuid(&r.conn, "tipos", &r.conn.query_row::<String, _, _>("SELECT uuid FROM tipos LIMIT 1", [], |row| row.get(0)).unwrap()).unwrap();
                        let pid_st = id_de_uuid(&r.conn, "propriedades", &p_status_u).unwrap().unwrap();
                        let pid_pr = id_de_uuid(&r.conn, "propriedades", &p_prio_u).unwrap().unwrap();
                        let pid_rl = id_de_uuid(&r.conn, "propriedades", &p_rel_u).unwrap().unwrap();

                        let mut props = Map::new();
                        let status_vals = ["A fazer", "Andando", "Feito"];
                        let prio_vals = ["Alta", "Media", "Baixa"];
                        props.insert(pid_st.to_string(), json!(status_vals[rng.next_usize(3)]));
                        if rng.chance(2, 3) {
                            props.insert(pid_pr.to_string(), json!(prio_vals[rng.next_usize(3)]));
                        }

                        // Possível menção e relação para um item existente localmente
                        let mut corpo = format!("Corpo seed={seed} passo={passo}");
                        let outro: Option<String> = r
                            .conn
                            .query_row(
                                "SELECT codigo FROM itens WHERE apagado_em IS NULL ORDER BY id DESC LIMIT 1",
                                [],
                                |row| row.get(0),
                            )
                            .optional()
                            .unwrap();
                        if let Some(cod_alvo) = outro {
                            if rng.chance(1, 2) {
                                corpo.push_str(&format!(" ver #{cod_alvo}"));
                            }
                            if rng.chance(1, 2) {
                                props.insert(pid_rl.to_string(), json!([cod_alvo]));
                            }
                        }

                        // Garante que código aleatório não colida localmente nesta réplica
                        let ja_existe_local: bool = r
                            .conn
                            .query_row("SELECT EXISTS(SELECT 1 FROM itens WHERE codigo = ?1)", [&cod], |row| row.get(0))
                            .unwrap();
                        if !ja_existe_local {
                            r.criar_item(
                                &u,
                                &cod,
                                &format!("Doc {seq_global}"),
                                tid,
                                &corpo,
                                None,
                                &Value::Object(props),
                                rng.chance(1, 3),
                                ts,
                            )
                            .unwrap();
                            itens_uuids.push(u);
                        }
                    }

                    // Editar item existente (corpo, props_hlc ou favorito)
                    2 | 3 => {
                        if !itens_uuids.is_empty() {
                            let u = &itens_uuids[rng.next_usize(itens_uuids.len())];
                            if let Some(iid) = id_de_uuid(&r.conn, "itens", u).unwrap() {
                                let props_s: String = r
                                    .conn
                                    .query_row("SELECT props FROM itens WHERE id = ?1", [iid], |row| row.get(0))
                                    .unwrap();
                                let mut props: Map<String, Value> =
                                    serde_json::from_str(&props_s).unwrap_or_default();
                                let pid_st = id_de_uuid(&r.conn, "propriedades", &p_status_u).unwrap().unwrap();
                                let pid_pr = id_de_uuid(&r.conn, "propriedades", &p_prio_u).unwrap().unwrap();
                                match rng.next_usize(3) {
                                    0 => {
                                        props.insert(pid_st.to_string(), json!(format!("St-{passo}")));
                                    }
                                    1 => {
                                        props.insert(pid_pr.to_string(), json!(format!("Pr-{passo}")));
                                    }
                                    _ => {
                                        props.remove(&pid_pr.to_string());
                                    }
                                }
                                let novo_corpo = if rng.chance(1, 2) {
                                    Some(format!("Editado por {} passo={passo}", r.nome))
                                } else {
                                    None
                                };
                                r.atualizar_item(
                                    iid,
                                    None,
                                    novo_corpo.as_deref(),
                                    Some(&Value::Object(props)),
                                    Some(rng.chance(1, 2)),
                                    ts,
                                )
                                .unwrap();
                            }
                        }
                    }

                    // Criar ou editar nota
                    4 | 5 => {
                        if !notas_uuids.is_empty() && rng.chance(1, 2) {
                            let nu = &notas_uuids[rng.next_usize(notas_uuids.len())];
                            if let Some(nid) = id_de_uuid(&r.conn, "notas", nu).unwrap() {
                                r.atualizar_nota(nid, &format!("Nota editada {} p={passo}", r.nome), ts)
                                    .unwrap();
                            }
                        } else if !itens_uuids.is_empty() {
                            let iu = &itens_uuids[rng.next_usize(itens_uuids.len())];
                            if let Some(iid) = id_de_uuid(&r.conn, "itens", iu).unwrap() {
                                let nu = rng.uuid();
                                r.criar_nota(&nu, iid, &format!("Nota {} p={passo}", r.nome), ts)
                                    .unwrap();
                                notas_uuids.push(nu);
                            }
                        }
                    }

                    // Criar visão ou consulta
                    6 => {
                        if rng.chance(1, 2) {
                            let vu = rng.uuid();
                            let pid_st = id_de_uuid(&r.conn, "propriedades", &p_status_u).unwrap().unwrap();
                            r.criar_visao(
                                &vu,
                                &format!("Visao {seq_global}"),
                                "tabela",
                                &json!({}),
                                &json!({ "colunas": [pid_st] }),
                                seq_global as i64,
                                ts,
                            )
                            .unwrap();
                        } else {
                            let cu = rng.uuid();
                            r.criar_consulta(
                                &cu,
                                &format!("Consulta-{}-{seq_global}", r.nome),
                                "SELECT COUNT(*) FROM itens",
                                ts,
                            )
                            .unwrap();
                        }
                    }

                    // Criar conversa ou evento de conversa (incluindo possível split-brain / cortar)
                    7 | 8 => {
                        if convs_uuids.is_empty() || rng.chance(1, 3) {
                            let cu = rng.uuid();
                            let item_opt = if !itens_uuids.is_empty() {
                                let iu = &itens_uuids[rng.next_usize(itens_uuids.len())];
                                id_de_uuid(&r.conn, "itens", iu).unwrap()
                            } else {
                                None
                            };
                            r.criar_conversa(
                                &cu,
                                item_opt,
                                None,
                                &format!("Conv {seq_global}"),
                                "claude",
                                &json!({}),
                                1,
                                Some(&format!("sess-{}-{seq_global}", r.nome)),
                                Some("/tmp/local-cwd"),
                                rng.chance(1, 2),
                                ts,
                            )
                            .unwrap();
                            convs_uuids.push(cu);
                        } else {
                            let cu = convs_uuids[rng.next_usize(convs_uuids.len())].clone();
                            if let Some(cid) = id_de_uuid(&r.conn, "conversas", &cu).unwrap() {
                                let gen_atual: i64 = r
                                    .conn
                                    .query_row("SELECT mandatario_geracao FROM conversas WHERE id = ?1", [cid], |row| row.get(0))
                                    .unwrap();
                                let max_local: i64 = r
                                    .conn
                                    .query_row("SELECT COALESCE(MAX(seq), 0) FROM conversa_eventos WHERE conversa_id = ?1", [cid], |row| row.get(0))
                                    .unwrap();
                                if max_local >= 2 && rng.chance(1, 5) {
                                    r.cortar_conversa(cid, max_local, gen_atual, ts).unwrap();
                                } else {
                                    let prox_seq = max_local + 1;
                                    let eu = rng.uuid();
                                    let gen_usar = if rng.chance(1, 3) {
                                        let g = gen_atual + 1;
                                        r.assumir_conversa(cid, g, ts).unwrap();
                                        g
                                    } else {
                                        gen_atual
                                    };
                                    r.criar_evento(
                                        &eu,
                                        cid,
                                        prox_seq,
                                        "usuario",
                                        &json!({"texto": format!("ev {} p={passo}", r.nome)}),
                                        gen_usar,
                                        1,
                                        rede.avancar_tempo(5),
                                    )
                                    .unwrap();
                                    seq_por_conv.insert(cu, prox_seq);
                                }
                            }
                        }
                    }

                    // Apagar nota definitivamente (tombstone)
                    _ => {
                        if !notas_uuids.is_empty() && rng.chance(1, 2) {
                            let idx = rng.next_usize(notas_uuids.len());
                            let nu = notas_uuids[idx].clone();
                            if let Some(nid) = id_de_uuid(&r.conn, "notas", &nu).unwrap() {
                                r.apagar_definitivamente("notas", nid.into(), &nu, ts).unwrap();
                            }
                        }
                    }
                }

                // Gossip parcial aleatório durante o fuzz
                if passo % 5 == 0 {
                    rede.gossip_ate_quiescencia(&replicas, PerfilEntrega::Embaralhada)
                        .unwrap();
                }
            }

            // Cura qualquer partição final e faz gossip completo até quiescência
            rede.curar_particao();
            rede.gossip_ate_quiescencia(
                &replicas,
                PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 2 },
            )
            .unwrap();

            assert_convergencia_total(&replicas);
        }
    }

    /// Cenário 8 (M7/M1/C1): Sementes determinísticas (`uuid_semente`) + mutações reais de domínio
    /// (`db::*`, `consultas::salvar`, `conversa::banco::*`) nas 3 réplicas.
    #[test]
    fn cenario_8_sementes_deterministicas_e_mutacoes_reais_db_e_conversa() {
        use crate::consultas;
        use crate::conversa::banco as conv_db;
        use crate::sync::migracao::uuid_semente;

        let [a, b, c] = Replica::trio_padrao_com_sementes(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(8080);

        // Confirma que as sementes nasceram com uuid_semente determinístico idêntico nas 3 réplicas
        let uuid_todos_esp = uuid_semente(WORKSPACE_TESTE, "visoes", "Todos os documentos");
        let uuid_status_esp = uuid_semente(WORKSPACE_TESTE, "propriedades", "Status");
        for rep in [&a, &b, &c] {
            let u_vis: String = rep
                .conn
                .query_row("SELECT uuid FROM visoes WHERE fixa = 1", [], |r| r.get(0))
                .unwrap();
            let u_st: String = rep
                .conn
                .query_row("SELECT uuid FROM propriedades WHERE nome = 'Status'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(u_vis, uuid_todos_esp, "uuid_semente divergente para Todos os documentos em {}", rep.nome);
            assert_eq!(u_st, uuid_status_esp, "uuid_semente divergente para Status em {}", rep.nome);
        }

        // --- Mutações reais em A ---
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let visao_fixa_a: i64 = a
            .conn
            .query_row("SELECT id FROM visoes WHERE fixa = 1", [], |r| r.get(0))
            .unwrap();
        let prop_status_a: i64 = a
            .conn
            .query_row("SELECT id FROM propriedades WHERE nome = 'Status'", [], |r| r.get(0))
            .unwrap();

        // A mexe na visão fixa semente e cria tipos, propriedades, modelo, visão, itens, nota, consulta e conversa
        db::atualizar_visao(&a.conn, visao_fixa_a, &json!({ "layout": "tabela" })).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let tipo_tarefa_a = db::criar_tipo(&a.conn, &json!({ "nome": "Tarefa", "icone": "✅" })).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let tipo_temp_a = db::criar_tipo(&a.conn, &json!({ "nome": "Temporario", "icone": "🧪" })).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_prio_a = db::criar_propriedade(
            &a.conn,
            &json!({
                "nome": "Prioridade",
                "especie": "selecao",
                "opcoes": [{"nome": "Alta", "cor": "red"}, {"nome": "Normal", "cor": "blue"}]
            }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_obs_a = db::criar_propriedade(
            &a.conn,
            &json!({ "nome": "Obsoleta", "especie": "texto" }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let _mod_a = db::criar_modelo(
            &a.conn,
            &json!({
                "tipo_id": tipo_tarefa_a,
                "nome": "Padrao Tarefa",
                "titulo": "Nova tarefa",
                "corpo": "## Checklist",
                "props": { prop_status_a.to_string(): "A fazer", prop_prio_a.to_string(): "Normal" },
                "padrao": true
            }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let visao_composta_a = db::criar_visao(
            &a.conn,
            &json!({
                "nome": "Painel Geral",
                "layout": "tabela",
                "filtro": {
                    "tipos": [tipo_tarefa_a, tipo_temp_a],
                    "props": { prop_obs_a.to_string(): ["antigo"] }
                },
                "config": {
                    "colunas": [prop_status_a, prop_prio_a, prop_obs_a],
                    "ordenar": { "prop": prop_obs_a, "asc": true }
                }
            }),
        )
        .unwrap();
        let visao_composta_uuid: String = a
            .conn
            .query_row("SELECT uuid FROM visoes WHERE id = ?1", [visao_composta_a], |r| r.get(0))
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_a1 = db::criar_item(
            &a.conn,
            &json!({
                "titulo": "Implementar sync",
                "tipo_id": tipo_tarefa_a,
                "corpo": "Detalhes iniciais",
                "props": {
                    prop_status_a.to_string(): "A fazer",
                    prop_prio_a.to_string(): "Alta",
                    prop_obs_a.to_string(): "valor-temporario"
                }
            }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let _item_temp_a = db::criar_item(
            &a.conn,
            &json!({
                "titulo": "Doc temporario",
                "tipo_id": tipo_temp_a,
                "corpo": "Vai perder o tipo"
            }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::atualizar_item(
            &a.conn,
            item_a1,
            &json!({
                "titulo": "Implementar sync v2",
                "corpo": "Detalhes revisados em A",
                "autor": "Paulo"
            }),
        )
        .unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::anotar(&a.conn, item_a1, "Nota real criada em A", "Paulo").unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        consultas::salvar(&a.conn, None, "Total docs A", "SELECT COUNT(*) FROM itens").unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let conv_a = conv_db::criar(
            &a.conn,
            Some(item_a1),
            "claude",
            Some("/home/paulo/proj"),
            "Conversa Real A",
            &json!({"etapa": 1}),
        )
        .unwrap();
        let mut linha_a = conv_db::ler(&a.conn, conv_a).unwrap();
        linha_a.titulo = "Conversa Real A (editada)".to_string();
        linha_a.estado = json!({"etapa": 2});
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_db::gravar(&a.conn, &linha_a).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_db::gravar_evento_com_sync(
            &a.conn,
            conv_a,
            1,
            &json!({"tipo": "usuario", "texto": "Oi de A"}),
            true,
        )
        .unwrap();

        // --- Mutações reais concorrentes em B (incluindo edição nas sementes!) ---
        b.sincronizar_relogio(rede.avancar_tempo(20)).unwrap();
        let visao_fixa_b: i64 = b
            .conn
            .query_row("SELECT id FROM visoes WHERE fixa = 1", [], |r| r.get(0))
            .unwrap();
        db::atualizar_visao(&b.conn, visao_fixa_b, &json!({ "layout": "lista" })).unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_cli_b = db::criar_propriedade(
            &b.conn,
            &json!({ "nome": "Cliente", "especie": "texto" }),
        )
        .unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_b1 = db::criar_item(
            &b.conn,
            &json!({
                "titulo": "Doc criado em B",
                "corpo": "Criado no Windows",
                "props": { prop_cli_b.to_string(): "Acme" }
            }),
        )
        .unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::anotar(&b.conn, item_b1, "Nota real criada em B", "Paulo").unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        consultas::salvar(&b.conn, None, "Total docs B", "SELECT id, titulo FROM itens").unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let conv_b = conv_db::criar(
            &b.conn,
            Some(item_b1),
            "codex",
            Some(r"C:\Users\paulo\proj"),
            "Conversa Real B",
            &json!({}),
        )
        .unwrap();
        let mut linha_b = conv_db::ler(&b.conn, conv_b).unwrap();
        linha_b.titulo = "Conversa Real B (editada)".to_string();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_db::gravar(&b.conn, &linha_b).unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_db::gravar_evento_com_sync(
            &b.conn,
            conv_b,
            1,
            &json!({"tipo": "usuario", "texto": "Oi de B"}),
            true,
        )
        .unwrap();

        // --- Mutações reais concorrentes em C (incluindo edição na semente "Status"!) ---
        c.sincronizar_relogio(rede.avancar_tempo(20)).unwrap();
        let prop_status_c: i64 = c
            .conn
            .query_row("SELECT id FROM propriedades WHERE nome = 'Status'", [], |r| r.get(0))
            .unwrap();
        db::atualizar_propriedade(
            &c.conn,
            prop_status_c,
            &json!({ "opcoes": [{"nome": "A fazer", "cor": "gray"}, {"nome": "Feito", "cor": "green"}] }),
        )
        .unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let tipo_nota_c = db::criar_tipo(&c.conn, &json!({ "nome": "Nota", "icone": "📝" })).unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_c1 = db::criar_item(
            &c.conn,
            &json!({
                "titulo": "Doc criado em C",
                "tipo_id": tipo_nota_c,
                "corpo": "Criado no servidor C"
            }),
        )
        .unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::anotar(&c.conn, item_c1, "Nota real criada em C", "Paulo").unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let conv_c = conv_db::criar(
            &c.conn,
            Some(item_c1),
            "claude",
            Some("/srv/proj"),
            "Conversa Real C",
            &json!({}),
        )
        .unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_db::gravar_evento_com_sync(
            &c.conn,
            conv_c,
            1,
            &json!({"tipo": "usuario", "texto": "Oi de C"}),
            true,
        )
        .unwrap();

        // Valida M1: todas as ops locais de db::* e conversa::banco::* na mesma conexão usam o MESMO device_id!
        for rep in [&a, &b, &c] {
            let devs_locais: Vec<String> = rep
                .conn
                .prepare("SELECT DISTINCT device_id FROM sync_ops WHERE origem = 'local' ORDER BY device_id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                devs_locais,
                vec![rep.device.device_id.clone()],
                "M1 violado em {}: ops locais com device_id divergente ({devs_locais:?})",
                rep.nome
            );
            let tem_db_ops: bool = rep
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_ops WHERE origem = 'local' AND tabela = 'itens')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let tem_conv_ops: bool = rep
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sync_ops WHERE origem = 'local' AND tabela IN ('conversas', 'conversa_eventos'))",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(tem_db_ops && tem_conv_ops, "esperava ops locais de db::* e conversa::banco::* em {}", rep.nome);
        }

        // Gossip entre A, B e C com embaralhamento e duplicatas
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::EmbaralhadaComDuplicatas { repeticoes: 2 })
            .unwrap();

        // Valida ZERO visão fixa duplicada e ZERO "Status (2)" nas 3 réplicas
        for rep in [&a, &b, &c] {
            let qtd_fixas: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM visoes WHERE fixa = 1", [], |r| r.get(0))
                .unwrap();
            assert_eq!(qtd_fixas, 1, "visão fixa duplicada em {}", rep.nome);

            let qtd_status: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM propriedades WHERE nome LIKE 'Status%'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(qtd_status, 1, "propriedade Status duplicada (ex: Status (2)) em {}", rep.nome);
        }

        assert_convergencia_total(&[&a, &b, &c]);

        // Valida C1: apagar_propriedade e apagar_tipo em A -> propagar -> atualizar_visao e criar_item continuam funcionando!
        a.sincronizar_relogio(rede.avancar_tempo(50)).unwrap();
        db::apagar_propriedade(&a.conn, prop_obs_a).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::apagar_tipo(&a.conn, tipo_temp_a).unwrap();

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemReversa)
            .unwrap();

        for rep in [&a, &b, &c] {
            let vid = id_de_uuid(&rep.conn, "visoes", &visao_composta_uuid)
                .unwrap()
                .expect("visão composta deve existir");
            rep.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
            db::atualizar_visao(
                &rep.conn,
                vid,
                &json!({ "nome": format!("Painel Atualizado ({})", rep.nome) }),
            )
            .unwrap_or_else(|e| panic!("C1 falhou: atualizar_visao deu erro em {}: {e}", rep.nome));

            rep.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
            db::criar_item(
                &rep.conn,
                &json!({
                    "titulo": format!("Pos-delete em {}", rep.nome),
                    "corpo": "Criado após apagar propriedade e tipo"
                }),
            )
            .unwrap_or_else(|e| panic!("C1 falhou: criar_item deu erro em {}: {e}", rep.nome));
        }

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();
        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 9 (C2 em 3 réplicas): `db::apagar_propriedade(P)` em A concorrente com
    /// `db::atualizar_item` preenchendo `P` e mudando título em B, e edição de outro campo em C.
    #[test]
    fn cenario_9_apagar_propriedade_concorrente_com_edicao_3_replicas() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(9090);

        // Estado inicial sincronizado: propriedades P e Q + documento compartilhado
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_p_a = db::criar_propriedade(&a.conn, &json!({ "nome": "CampoP", "especie": "texto" })).unwrap();
        let prop_p_uuid: String = a
            .conn
            .query_row("SELECT uuid FROM propriedades WHERE id = ?1", [prop_p_a], |r| r.get(0))
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_q_a = db::criar_propriedade(&a.conn, &json!({ "nome": "CampoQ", "especie": "texto" })).unwrap();
        let prop_q_uuid: String = a
            .conn
            .query_row("SELECT uuid FROM propriedades WHERE id = ?1", [prop_q_a], |r| r.get(0))
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_a = db::criar_item(
            &a.conn,
            &json!({
                "titulo": "Titulo Inicial",
                "corpo": "Corpo base",
                "props": { prop_q_a.to_string(): "valor-inicial-Q" }
            }),
        )
        .unwrap();
        let item_uuid: String = a
            .conn
            .query_row("SELECT uuid FROM itens WHERE id = ?1", [item_a], |r| r.get(0))
            .unwrap();

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::OrdemNormal)
            .unwrap();
        assert_convergencia_total(&[&a, &b, &c]);

        // Partição total entre A, B e C
        rede.isolar(&a.device.device_id);
        rede.isolar(&b.device.device_id);
        rede.isolar(&c.device.device_id);

        // A apaga a propriedade P
        a.sincronizar_relogio(rede.avancar_tempo(50)).unwrap();
        db::apagar_propriedade(&a.conn, prop_p_a).unwrap();

        // C muda outro campo (CampoQ) antes de B (para que B vença LWW de `titulo` enquanto C vence `props_hlc[Q]`)
        let item_c = id_de_uuid(&c.conn, "itens", &item_uuid).unwrap().unwrap();
        let prop_q_c = id_de_uuid(&c.conn, "propriedades", &prop_q_uuid).unwrap().unwrap();
        c.sincronizar_relogio(rede.avancar_tempo(50)).unwrap();
        db::atualizar_item(
            &c.conn,
            item_c,
            &json!({
                "props": { prop_q_c.to_string(): "valor-editado-C" },
                "autor": "Paulo"
            }),
        )
        .unwrap();

        // B preenche P e muda o título do documento (HLC maior que C -> título novo de B vence LWW)
        let item_b = id_de_uuid(&b.conn, "itens", &item_uuid).unwrap().unwrap();
        let prop_p_b = id_de_uuid(&b.conn, "propriedades", &prop_p_uuid).unwrap().unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(50)).unwrap();
        db::atualizar_item(
            &b.conn,
            item_b,
            &json!({
                "titulo": "Titulo Novo de B",
                "props": { prop_p_b.to_string(): "valor-em-P-apagada" },
                "autor": "Paulo"
            }),
        )
        .unwrap();

        // Coleta ops concorrentes e cura a partição com ordens de entrega opostas em A, B e C
        let ops_a = rede.coletar_de(&a).unwrap();
        let ops_b = rede.coletar_de(&b).unwrap();
        let ops_c = rede.coletar_de(&c).unwrap();
        rede.curar_particao();

        // A (já tem tombstone P) recebe B depois C
        let mut para_a = Vec::new();
        para_a.extend(ops_b.clone());
        para_a.extend(ops_c.clone());
        rede.entregar_ops(&a, &para_a, PerfilEntrega::OrdemNormal).unwrap();

        // B (já tem upsert preenchendo P) recebe C e depois A em ordem reversa
        let mut para_b = Vec::new();
        para_b.extend(ops_c.clone());
        para_b.extend(ops_a.clone());
        rede.entregar_ops(&b, &para_b, PerfilEntrega::OrdemReversa).unwrap();

        // C recebe B ANTES de A (upsert com P antes do tombstone de P)
        let mut para_c = Vec::new();
        para_c.extend(ops_b);
        para_c.extend(ops_a);
        rede.entregar_ops(&c, &para_c, PerfilEntrega::OrdemNormal).unwrap();

        // Garante que qualquer pendência de gossip foi drenada
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();

        // Provas obrigatórias nas 3 réplicas
        for rep in [&a, &b, &c] {
            let inbox: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            assert_eq!(inbox, 0, "sync_inbox não drenou em {}", rep.nome);

            assert!(
                id_de_uuid(&rep.conn, "propriedades", &prop_p_uuid).unwrap().is_none(),
                "propriedade P deveria estar apagada em {}",
                rep.nome
            );

            let (titulo, props_s, phlc_s): (String, String, String) = rep
                .conn
                .query_row(
                    "SELECT titulo, props, props_hlc FROM itens WHERE uuid = ?1",
                    [&item_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert_eq!(titulo, "Titulo Novo de B", "título de B não chegou em {}", rep.nome);

            let prop_q_local = id_de_uuid(&rep.conn, "propriedades", &prop_q_uuid).unwrap().unwrap();
            let props_obj: Map<String, Value> = serde_json::from_str(&props_s).unwrap();
            let phlc_obj: Map<String, Value> = serde_json::from_str(&phlc_s).unwrap();

            assert_eq!(
                props_obj.get(&prop_q_local.to_string()),
                Some(&json!("valor-editado-C")),
                "valor de C em CampoQ não convergiu em {}",
                rep.nome
            );
            assert_eq!(
                props_obj.len(),
                1,
                "chave órfã de P permaneceu em itens.props em {}: {props_obj:?}",
                rep.nome
            );
            assert!(
                phlc_obj.keys().all(|k| k == &prop_q_local.to_string()),
                "chave órfã de P permaneceu em itens.props_hlc em {}: {phlc_obj:?}",
                rep.nome
            );
        }

        assert_convergencia_total(&[&a, &b, &c]);

        // Prova que db::atualizar_item continua funcionando em A, B e C depois do sync
        for rep in [&a, &b, &c] {
            let iid = id_de_uuid(&rep.conn, "itens", &item_uuid).unwrap().unwrap();
            rep.sincronizar_relogio(rede.avancar_tempo(20)).unwrap();
            db::atualizar_item(
                &rep.conn,
                iid,
                &json!({ "corpo": format!("Editado pos-sync por {}", rep.nome), "autor": "Paulo" }),
            )
            .unwrap_or_else(|e| panic!("db::atualizar_item falhou após sync em {}: {e}", rep.nome));
        }

        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();
        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 10 (C3 em 3 réplicas): Relações cíclicas `X <-> Y` com `compactar_sync_ops`
    /// replicadas fora de ordem (reversa e embaralhada) para réplicas virgens B e C.
    #[test]
    fn cenario_10_relacoes_ciclicas_com_compactacao_para_replica_nova() {
        use crate::sync::log::compactar_sync_ops;

        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(10_100);

        // Em A: cria propriedade de relação e dois documentos X e Y ligados em ciclo (X -> Y e Y -> X)
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_rel_a = db::criar_propriedade(
            &a.conn,
            &json!({
                "nome": "Relacionado",
                "especie": "relacao",
                "config": { "inverso": "Relacionado" }
            }),
        )
        .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_x_a = db::criar_item(&a.conn, &json!({ "titulo": "Doc X", "corpo": "Lado X" })).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_y_a = db::criar_item(&a.conn, &json!({ "titulo": "Doc Y", "corpo": "Lado Y" })).unwrap();

        let (uuid_x, cod_x): (String, String) = a
            .conn
            .query_row("SELECT uuid, codigo FROM itens WHERE id = ?1", [item_x_a], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let (uuid_y, cod_y): (String, String) = a
            .conn
            .query_row("SELECT uuid, codigo FROM itens WHERE id = ?1", [item_y_a], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::ligar(&a.conn, item_x_a, prop_rel_a, item_y_a, false, "Paulo").unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::ligar(&a.conn, item_y_a, prop_rel_a, item_x_a, false, "Paulo").unwrap();

        // Compacta sync_ops em A: restam apenas os snapshots finais (X já aponta para Y e Y já aponta para X)
        let removidas = compactar_sync_ops(&a.conn).unwrap();
        assert!(removidas >= 2, "compactar_sync_ops deveria remover upserts intermediários de X e Y");

        let ops_compactadas = ler_ops_desde(&a.conn, 0, usize::MAX).unwrap();
        assert!(!ops_compactadas.is_empty());

        // Replica APENAS as ops compactadas para as réplicas virgens B (ordem reversa) e C (embaralhada)
        rede.entregar_ops(&b, &ops_compactadas, PerfilEntrega::OrdemReversa)
            .unwrap();
        rede.entregar_ops(&c, &ops_compactadas, PerfilEntrega::Embaralhada)
            .unwrap();

        // Provas obrigatórias em A, B e C
        for rep in [&a, &b, &c] {
            let inbox: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            assert_eq!(inbox, 0, "deadlock detectado em sync_inbox na réplica {}", rep.nome);

            let id_x = id_de_uuid(&rep.conn, "itens", &uuid_x)
                .unwrap()
                .expect("Doc X deve existir");
            let id_y = id_de_uuid(&rep.conn, "itens", &uuid_y)
                .unwrap()
                .expect("Doc Y deve existir");

            let alvos_x: Vec<String> = rep
                .conn
                .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1 ORDER BY alvo")
                .unwrap()
                .query_map([id_x], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let alvos_y: Vec<String> = rep
                .conn
                .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1 ORDER BY alvo")
                .unwrap()
                .query_map([id_y], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(alvos_x, vec![cod_y.clone()], "relação X -> Y ausente em {}", rep.nome);
            assert_eq!(alvos_y, vec![cod_x.clone()], "relação Y -> X ausente em {}", rep.nome);
        }

        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 11 (N1): Relação pendente de hidratação não pode sumir ao editar outro campo de X
    /// antes de Y chegar.
    #[test]
    fn cenario_11_relacao_pendente_com_edicao_antes_da_hidratacao() {
        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(11_100);

        // A cria propriedade relacional, Doc X, Doc Y e liga X -> Y
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let prop_rel_a = db::criar_propriedade(
            &a.conn,
            &json!({
                "nome": "Depende de",
                "especie": "relacao",
                "config": { "inverso": "Bloqueia" }
            }),
        )
        .unwrap();
        let prop_rel_uuid: String = a
            .conn
            .query_row("SELECT uuid FROM propriedades WHERE id = ?1", [prop_rel_a], |r| r.get(0))
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_x_a = db::criar_item(&a.conn, &json!({ "titulo": "Doc X", "corpo": "Corpo X" })).unwrap();
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let item_y_a = db::criar_item(&a.conn, &json!({ "titulo": "Doc Y", "corpo": "Corpo Y" })).unwrap();

        let uuid_x: String = a
            .conn
            .query_row("SELECT uuid FROM itens WHERE id = ?1", [item_x_a], |r| r.get(0))
            .unwrap();
        let (uuid_y, cod_y): (String, String) = a
            .conn
            .query_row("SELECT uuid, codigo FROM itens WHERE id = ?1", [item_y_a], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();

        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        db::ligar(&a.conn, item_x_a, prop_rel_a, item_y_a, false, "Paulo").unwrap();

        // Separa as ops de A retendo Y na rede simulada
        let todas_ops_a = ler_ops_desde(&a.conn, 0, usize::MAX).unwrap();
        let ops_sem_y: Vec<SyncOp> = todas_ops_a
            .iter()
            .filter(|op| op.entidade_uuid != uuid_y)
            .cloned()
            .collect();
        let ops_y: Vec<SyncOp> = todas_ops_a
            .iter()
            .filter(|op| op.entidade_uuid == uuid_y)
            .cloned()
            .collect();
        assert!(!ops_y.is_empty());

        // B recebe X (e a propriedade relacional) ANTES de Y chegar
        rede.entregar_ops(&b, &ops_sem_y, PerfilEntrega::OrdemNormal).unwrap();
        let inbox_b_antes: i64 = b
            .conn
            .query_row("SELECT COUNT(*) FROM sync_inbox WHERE op_id LIKE 'rel:%'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(inbox_b_antes, 1, "B deveria ter 1 hidratação relacional pendente para Y");

        // Em B, antes de Y chegar, alguém edita o título de X via db::atualizar_item
        let id_x_b = id_de_uuid(&b.conn, "itens", &uuid_x).unwrap().unwrap();
        b.sincronizar_relogio(rede.avancar_tempo(20)).unwrap();
        db::atualizar_item(
            &b.conn,
            id_x_b,
            &json!({ "titulo": "Doc X Editado em B", "autor": "Paulo" }),
        )
        .unwrap();

        // Sincroniza B -> A e B -> C (com Y ainda retido!)
        let ops_b = ler_ops_desde(&b.conn, 0, usize::MAX).unwrap();
        rede.entregar_ops(&a, &ops_b, PerfilEntrega::OrdemNormal).unwrap();
        rede.entregar_ops(&c, &ops_sem_y, PerfilEntrega::OrdemNormal).unwrap();
        rede.entregar_ops(&c, &ops_b, PerfilEntrega::OrdemNormal).unwrap();

        // Mesmo antes de Y chegar em B/C, A NÃO pode ter perdido a relação X -> Y!
        let alvos_x_a_intermed: Vec<String> = a
            .conn
            .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1 ORDER BY alvo")
            .unwrap()
            .query_map([item_x_a], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            alvos_x_a_intermed,
            vec![cod_y.clone()],
            "edição de título em B não pode apagar a relação X -> Y em A"
        );

        // Agora libera Y e faz gossip até quiescência
        rede.entregar_ops(&b, &ops_y, PerfilEntrega::OrdemNormal).unwrap();
        rede.entregar_ops(&c, &ops_y, PerfilEntrega::OrdemNormal).unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();

        // Provas obrigatórias em A, B e C
        for rep in [&a, &b, &c] {
            let inbox: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            assert_eq!(inbox, 0, "sync_inbox não drenou em {}", rep.nome);

            let id_x = id_de_uuid(&rep.conn, "itens", &uuid_x).unwrap().unwrap();
            let prop_rel_local = id_de_uuid(&rep.conn, "propriedades", &prop_rel_uuid)
                .unwrap()
                .unwrap();

            let (titulo, props_s): (String, String) = rep
                .conn
                .query_row(
                    "SELECT titulo, props FROM itens WHERE id = ?1",
                    [id_x],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(titulo, "Doc X Editado em B", "título não convergiu em {}", rep.nome);

            let props_obj: Value = serde_json::from_str(&props_s).unwrap();
            assert_eq!(
                props_obj[prop_rel_local.to_string()],
                json!([cod_y.clone()]),
                "itens.props perdeu relação [Y] em {}",
                rep.nome
            );

            let alvos_x: Vec<String> = rep
                .conn
                .prepare("SELECT alvo FROM ligacoes WHERE item_id = ?1 ORDER BY alvo")
                .unwrap()
                .query_map([id_x], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                alvos_x,
                vec![cod_y.clone()],
                "ligacoes perdeu relação X -> Y em {}",
                rep.nome
            );
        }

        assert_convergencia_total(&[&a, &b, &c]);
    }

    /// Cenário 12 (N2): `conversas.estado["equipe_ignorada"]` e `conversa_eventos.dados`
    /// (`retorno.tarefas[].id`) órfãos após apagar conversa filha não falham `banco::gravar`
    /// nem prendem `sync_inbox` em réplicas sincronizadas em ordem reversa/embaralhada.
    #[test]
    fn cenario_12_conversa_equipe_ignorada_com_tarefa_apagada() {
        use crate::conversa::banco as conv_banco;

        let [a, b, c] = Replica::trio_padrao(WORKSPACE_TESTE).unwrap();
        let mut rede = RedeSimulada::nova(12_100);

        // Em A: cria conversa pai, conversa filha e tarefa ligada às duas
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let conv_pai_id = conv_banco::criar(&a.conn, None, "claude", None, "Pai Original", &json!({})).unwrap();
        let conv_pai_uuid = conv_banco::uuid_da_conversa(&a.conn, conv_pai_id).unwrap();

        let (conv_filha_id, _) = a
            .criar_conversa(
                "uuid-conv-filha-n2",
                None,
                Some(conv_pai_id),
                "Filha N2",
                "codex",
                &json!({}),
                1,
                None,
                None,
                false,
                rede.avancar_tempo(10),
            )
            .unwrap();

        let (tarefa_id, _) = a
            .criar_tarefa(
                "uuid-tarefa-n2",
                conv_pai_id,
                conv_filha_id,
                "Tarefa Filha",
                "executar passo",
                "",
                "",
                rede.avancar_tempo(10),
            )
            .unwrap();

        // Grava `equipe_ignorada` citando "<tarefa_id>:1" em conversas.estado do pai
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let mut linha_pai = conv_banco::ler(&a.conn, conv_pai_id).unwrap();
        linha_pai.estado = json!({ "equipe_ignorada": [format!("{tarefa_id}:1")] });
        conv_banco::gravar(&a.conn, &linha_pai).unwrap();

        // Grava evento `retorno` na conversa pai referenciando a tarefa
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_banco::gravar_evento(
            &a.conn,
            conv_pai_id,
            1,
            &json!({
                "tipo": "retorno",
                "tarefas": [{ "id": tarefa_id, "titulo": "Tarefa Filha", "resumo": "concluida" }]
            }),
        )
        .unwrap();

        // Apaga a conversa filha (remove a tarefa + emite tombstones da tarefa e da filha)
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        conv_banco::apagar(&a.conn, conv_filha_id).unwrap();

        // Edita e grava a conversa pai (com `equipe_ignorada` ainda citando o tarefa_id órfão):
        // banco::gravar NÃO pode falhar!
        a.sincronizar_relogio(rede.avancar_tempo(10)).unwrap();
        let mut linha_pai_pos = conv_banco::ler(&a.conn, conv_pai_id).unwrap();
        linha_pai_pos.titulo = "Pai Editado Apos Apagar Filha".into();
        conv_banco::gravar(&a.conn, &linha_pai_pos)
            .expect("conversa::banco::gravar não pode falhar com tarefa órfã em equipe_ignorada");

        // Sincroniza A -> B (ordem reversa) e A -> C (embaralhada) + gossip
        let ops_a = ler_ops_desde(&a.conn, 0, usize::MAX).unwrap();
        rede.entregar_ops(&b, &ops_a, PerfilEntrega::OrdemReversa).unwrap();
        rede.entregar_ops(&c, &ops_a, PerfilEntrega::Embaralhada).unwrap();
        rede.gossip_ate_quiescencia(&[&a, &b, &c], PerfilEntrega::Embaralhada)
            .unwrap();

        // Provas obrigatórias em A, B e C
        for rep in [&a, &b, &c] {
            let inbox: i64 = rep
                .conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap();
            assert_eq!(inbox, 0, "sync_inbox não drenou em {}", rep.nome);

            assert!(
                id_de_uuid(&rep.conn, "conversas", "uuid-conv-filha-n2").unwrap().is_none(),
                "conversa filha deveria estar apagada em {}",
                rep.nome
            );
            assert!(
                id_de_uuid(&rep.conn, "conversa_tarefas", "uuid-tarefa-n2").unwrap().is_none(),
                "tarefa deveria estar apagada em {}",
                rep.nome
            );

            let pai_local = id_de_uuid(&rep.conn, "conversas", &conv_pai_uuid)
                .unwrap()
                .expect("conversa pai deve existir");
            let linha = conv_banco::ler(&rep.conn, pai_local).unwrap();
            assert_eq!(linha.titulo, "Pai Editado Apos Apagar Filha", "título em {}", rep.nome);

            let evs = conv_banco::eventos(&rep.conn, pai_local).unwrap();
            assert_eq!(evs.len(), 1, "evento retorno deve existir em {}", rep.nome);
            assert_eq!(evs[0]["tipo"], json!("retorno"));
            assert_eq!(evs[0]["tarefas"][0]["resumo"], json!("concluida"));
        }

        assert_convergencia_total(&[&a, &b, &c]);
    }
}
