//! "Sair do Warp / Re-parear" (rc.8, Pilar 3): desliga a Rede Pessoal **neste** aparelho sem backup
//! manual, para entrar de novo (por exemplo com outro `dono_id`) sem mexer em nada do usuário.
//!
//! # Garantia absoluta
//!
//! Este módulo **nunca lê, altera nem apaga** documentos, notas, conversas, cofres (`atelier-cofre`),
//! bancos de workspace ou bancadas. Os únicos arquivos tocados são, na pasta do atelier:
//!
//! - `catalogo_dono.db` (+ `-wal`/`-shm`): **arquivado** (renomeado) para
//!   `catalogo_dono.db.bak-<YYYYMMDDHHMMSS>`, mantendo só os 2 backups mais recentes;
//! - `sair_em_andamento.json`: marcador efêmero que torna a operação retomável;
//! - `config.toml`: só `preferencias.rede.*` (estado, endereços de pares, sync seletivo) e a lista de
//!   Companions somente leitura;
//!
//! e, no chaveiro do sistema, só o **anel da rede** (`dono_id`). `device.toml` e o segredo local do
//! selo do Portal de Tela (`local:tela_selo_v1`) ficam intactos.
//!
//! # Ordem segura (com rollback)
//!
//! 1. recusa se já `desligada`; 2. lê o `dono_id` e se este aparelho é o único admin; 3. cancela
//! pareamento e derruba ouvintes/conexões/Portal de Tela; 4. grava o marcador; 5. checkpoint do WAL e
//! arquivamento do catálogo; 6. apaga o anel no chaveiro — se falhar, **desfaz o arquivamento** e devolve
//! o erro; 7. grava `config.toml`; 8. limpa a RAM, tira o marcador e avisa a UI.
//!
//! Se o app fechar no meio, [`RedeGerente::retomar_sair_pendente`] (chamado por `inicializar_se_ativa`)
//! termina o trabalho (ou desfaz, se ainda nada foi arquivado).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::catalogo::CatalogoDono;
use super::gerente::{RedeGerente, ler_device_existente};
use super::log_dispositivos::reconstruir_estado;
use super::tipos::{ErroRede, EstadoDispositivo, ResRede};

/// Marcador de operação em andamento (na pasta do atelier).
pub const ARQUIVO_MARCADOR_SAIR: &str = "sair_em_andamento.json";
/// Quantos backups `catalogo_dono.db.bak-*` ficam depois de uma saída.
pub const MAX_BACKUPS_CATALOGO: usize = 2;

const ARQUIVO_CATALOGO: &str = "catalogo_dono.db";
const PREFIXO_BACKUP: &str = "catalogo_dono.db.bak-";
const SUFIXOS_WAL: [&str; 2] = ["-wal", "-shm"];

/// Resposta de `POST /api/rede/sair`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoSair {
    pub ok: bool,
    /// Sempre `"desligada"`.
    pub estado: String,
    /// Caminho do backup do catálogo (`None` se não havia catálogo para arquivar).
    pub backup: Option<String>,
    pub avisos: Vec<String>,
}

/// Conteúdo de `sair_em_andamento.json`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MarcadorSair {
    /// Anel a apagar no chaveiro (`None` se não havia identidade).
    pub dono_id: Option<String>,
    /// Nome (não caminho) do backup planejado dentro da pasta do atelier.
    pub backup: Option<String>,
    pub iniciado_em: String,
}

// ---------- helpers puros (testáveis sem gerente) ----------

fn caminho_marcador(pasta: &Path) -> PathBuf {
    pasta.join(ARQUIVO_MARCADOR_SAIR)
}

/// Grava o marcador de forma atômica (arquivo temporário + `rename`).
pub fn gravar_marcador(pasta: &Path, m: &MarcadorSair) -> ResRede<()> {
    let texto = serde_json::to_vec_pretty(m).map_err(|e| ErroRede::Io(e.to_string()))?;
    let tmp = pasta.join(format!(".{ARQUIVO_MARCADOR_SAIR}.tmp"));
    std::fs::write(&tmp, texto)?;
    std::fs::rename(&tmp, caminho_marcador(pasta))?;
    Ok(())
}

pub fn ler_marcador(pasta: &Path) -> Option<MarcadorSair> {
    let bytes = std::fs::read(caminho_marcador(pasta)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn remover_marcador(pasta: &Path) {
    let _ = std::fs::remove_file(caminho_marcador(pasta));
}

/// Nome `catalogo_dono.db.bak-<YYYYMMDDHHMMSS>` (UTC); acrescenta `-2`, `-3`... se já existir.
pub fn nome_backup_livre(pasta: &Path) -> String {
    let ts = chrono::Utc::now().format("%Y%m%d%H%M%S").to_string();
    let base = format!("{PREFIXO_BACKUP}{ts}");
    if !pasta.join(&base).exists() {
        return base;
    }
    (2..10_000)
        .map(|n| format!("{base}-{n}"))
        .find(|nome| !pasta.join(nome).exists())
        .unwrap_or_else(|| format!("{base}-{}", uuid::Uuid::new_v4().simple()))
}

/// `true` para `catalogo_dono.db.bak-<14 dígitos>` com sufixo opcional `-<n>` (nunca `-wal`/`-shm`).
fn eh_nome_de_backup(nome: &str) -> bool {
    let Some(resto) = nome.strip_prefix(PREFIXO_BACKUP) else {
        return false;
    };
    let (data, sufixo) = match resto.split_once('-') {
        Some((d, s)) => (d, Some(s)),
        None => (resto, None),
    };
    data.len() == 14
        && data.bytes().all(|b| b.is_ascii_digit())
        && sufixo.is_none_or(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Backups existentes, do mais antigo para o mais recente.
pub fn listar_backups(pasta: &Path) -> Vec<String> {
    let mut nomes: Vec<String> = std::fs::read_dir(pasta)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| eh_nome_de_backup(n))
        .collect();
    nomes.sort();
    nomes
}

/// Mantém só os `manter` backups mais recentes (apaga também os `-wal`/`-shm` deles). Devolve os apagados.
pub fn rotacionar_backups(pasta: &Path, manter: usize) -> Vec<String> {
    let nomes = listar_backups(pasta);
    let sobra = nomes.len().saturating_sub(manter);
    let mut apagados = Vec::new();
    for nome in nomes.into_iter().take(sobra) {
        let _ = std::fs::remove_file(pasta.join(&nome));
        for suf in SUFIXOS_WAL {
            let _ = std::fs::remove_file(pasta.join(format!("{nome}{suf}")));
        }
        apagados.push(nome);
    }
    apagados
}

/// Pares `(origem, destino)` já movidos, para poder desfazer.
type Movidos = Vec<(PathBuf, PathBuf)>;

fn desfazer_movidos(movidos: &Movidos) {
    for (origem, destino) in movidos.iter().rev() {
        if let Err(e) = std::fs::rename(destino, origem) {
            eprintln!(
                "[atelier-rede] sair do Warp: não consegui desfazer o arquivamento de {}: {e}",
                origem.file_name().and_then(|n| n.to_str()).unwrap_or("?")
            );
        }
    }
}

/// Checkpoint do WAL e arquivamento do catálogo em `pasta/<destino_nome>` (+ `-wal`/`-shm` se sobrarem).
/// Se algo falhar no meio, desfaz o que já foi movido. `Ok(None)` quando não há catálogo.
pub fn arquivar_catalogo(pasta: &Path, destino_nome: &str) -> ResRede<Option<PathBuf>> {
    let origem = pasta.join(ARQUIVO_CATALOGO);
    if !origem.exists() {
        return Ok(None);
    }
    // Esvazia o WAL no arquivo principal e fecha a única conexão: o backup fica autossuficiente.
    {
        let conn = Connection::open_with_flags(
            &origem,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0))?;
    }
    let destino = pasta.join(destino_nome);
    if destino.exists() {
        return Err(ErroRede::Invalido(format!(
            "o backup '{destino_nome}' já existe; tente de novo"
        )));
    }
    let mut movidos: Movidos = Vec::new();
    let mut mover = |de: PathBuf, para: PathBuf| -> ResRede<()> {
        std::fs::rename(&de, &para)?;
        movidos.push((de, para));
        Ok(())
    };
    let res = (|| -> ResRede<()> {
        mover(origem.clone(), destino.clone())?;
        for suf in SUFIXOS_WAL {
            let aux = pasta.join(format!("{ARQUIVO_CATALOGO}{suf}"));
            if aux.exists() {
                mover(aux, pasta.join(format!("{destino_nome}{suf}")))?;
            }
        }
        Ok(())
    })();
    if let Err(e) = res {
        desfazer_movidos(&movidos);
        return Err(e);
    }
    Ok(Some(destino))
}

/// Desfaz [`arquivar_catalogo`]: devolve `<backup>` (+ `-wal`/`-shm`) para o nome original.
pub fn restaurar_catalogo(pasta: &Path, backup_nome: &str) -> ResRede<()> {
    let origem = pasta.join(ARQUIVO_CATALOGO);
    if origem.exists() {
        return Err(ErroRede::Invalido(
            "já existe um catálogo no lugar do backup; nada foi restaurado".into(),
        ));
    }
    std::fs::rename(pasta.join(backup_nome), &origem)?;
    for suf in SUFIXOS_WAL {
        let aux = pasta.join(format!("{backup_nome}{suf}"));
        if aux.exists() {
            std::fs::rename(&aux, pasta.join(format!("{ARQUIVO_CATALOGO}{suf}")))?;
        }
    }
    Ok(())
}

/// Lê (só leitura) o `dono_id` e monta os avisos que dependem do log de dispositivos:
/// único admin e existência de outros aparelhos ativos.
fn ler_contexto_sair(pasta: &Path) -> (Option<String>, Vec<String>) {
    let arq = pasta.join(ARQUIVO_CATALOGO);
    if !arq.exists() {
        return (None, Vec::new());
    }
    let Ok(cat) = CatalogoDono::abrir(&arq) else {
        return (None, Vec::new());
    };
    let Ok(Some(id)) = cat.obter_identidade() else {
        return (None, Vec::new());
    };
    let mut avisos = Vec::new();
    let eventos = cat.listar_log_dispositivos().unwrap_or_default();
    if let (Ok(estado), Some(dev)) = (
        reconstruir_estado(&id.raiz_pub, &eventos),
        ler_device_existente(pasta),
    ) {
        let eh_este = |reg: &super::tipos::RegistroDispositivo| reg.device_id == dev.device_id;
        let este_admin = estado
            .dispositivos
            .iter()
            .any(|(pk, reg)| eh_este(reg) && estado.eh_admin_ativo(pk));
        let outros_admins = estado
            .dispositivos
            .iter()
            .any(|(pk, reg)| !eh_este(reg) && estado.eh_admin_ativo(pk));
        let outros_ativos = estado.dispositivos.iter().any(|(pk, reg)| {
            !eh_este(reg) && reg.status == EstadoDispositivo::Ativo && !estado.revogados.contains(pk)
        });
        if este_admin && !outros_admins && outros_ativos {
            avisos.push(
                "Este aparelho era o único administrador do Warp: os outros aparelhos ficam sem \
                 ninguém que possa parear novos aparelhos ou revogar entradas. Só a chave de \
                 recuperação devolve essa autoridade."
                    .to_string(),
            );
        }
        if outros_ativos {
            avisos.push(
                "Revogue a entrada antiga deste aparelho em outro aparelho do Warp para não \
                 ficar uma entrada duplicada quando você parear de novo."
                    .to_string(),
            );
        }
    }
    (Some(id.dono_id), avisos)
}

/// Aplica a saída ao `config.toml` em memória: estado `desligada`, sem endereços de pares nem sync
/// seletivo, sem Companions somente leitura. Preserva porta, interfaces, descoberta LAN e ocultas.
pub fn aplicar_saida_na_config(cfg: &mut crate::workspace::Config) {
    cfg.preferencias.rede.estado = "desligada".into();
    cfg.preferencias.rede.enderecos_pares.clear();
    cfg.preferencias.rede.workspaces_sincronizados = None;
    cfg.local.companions_somente_leitura.clear();
}

impl RedeGerente {
    /// Sai do Warp neste aparelho (veja o módulo para a ordem e as garantias).
    pub async fn sair_da_rede(self: &Arc<Self>) -> ResRede<ResultadoSair> {
        let _voo = self.sair_lock.lock().await;
        // 1. Invalida caches; recusa se já desligada.
        self.invalidar_cache_chaveiro_e_estado();
        let estado_atual = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_atual == "desligada" {
            return Err(ErroRede::Invalido(
                "o Warp já está desligado neste aparelho; não há de onde sair".into(),
            ));
        }

        // 2. dono_id e avisos (só leitura do catálogo).
        let pasta = self.pasta_atelier.clone();
        let p2 = pasta.clone();
        let (dono_id, avisos) = tokio::task::spawn_blocking(move || ler_contexto_sair(&p2))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao ler o catálogo: {e}")))?;
        // Falha cedo (sem derrubar nada nem tocar no catálogo) se o chaveiro está trancado
        // e já captura backup em memória do anel para rollback seguro caso `apagar_anel` falhe.
        let backup_anel = if let Some(dono) = &dono_id {
            self.chaveiro_diagnosticar_async().await?;
            self.chaveiro_carregar_anel_async(dono.clone()).await?
        } else {
            None
        };

        // 3. Cancela pareamento e derruba ouvintes, conexões e o Portal de Tela.
        let g = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || g.cancelar_pareamento_e_drenar()).await;
        self.parar_ouvintes_e_conexoes().await;
        self.portal_tela.derrubar_todas("rede_removida");

        // 4. Marcador retomável.
        let backup_nome = pasta
            .join(ARQUIVO_CATALOGO)
            .exists()
            .then(|| nome_backup_livre(&pasta));
        let marcador = MarcadorSair {
            dono_id: dono_id.clone(),
            backup: backup_nome.clone(),
            iniciado_em: crate::db::agora(),
        };
        if let Err(e) = gravar_marcador(&pasta, &marcador) {
            self.reiniciar_apos_falha_de_sair().await;
            return Err(e);
        }

        // 5. Checkpoint do WAL e arquivamento do catálogo.
        let backup_path = match &backup_nome {
            Some(nome) => {
                let (p, n) = (pasta.clone(), nome.clone());
                let r = tokio::task::spawn_blocking(move || arquivar_catalogo(&p, &n))
                    .await
                    .map_err(|e| ErroRede::Io(format!("falha ao arquivar o catálogo: {e}")))
                    .and_then(|r| r);
                match r {
                    Ok(p) => p,
                    Err(e) => {
                        remover_marcador(&pasta);
                        self.reiniciar_apos_falha_de_sair().await;
                        return Err(e);
                    }
                }
            }
            None => None,
        };

        // 6. Apaga o anel; se falhar, restaura o anel (se foi carregado antes) e desfaz o
        //    arquivamento do catálogo sem corromper o estado.
        if let Some(dono) = &dono_id
            && let Err(e) = self.chaveiro_apagar_anel_async(dono.clone()).await
        {
            if let Some(anel_salvo) = backup_anel
                && let Err(e_anel) = self
                    .chaveiro_guardar_anel_async(dono.clone(), anel_salvo)
                    .await
            {
                eprintln!(
                    "[atelier-rede] sair do Warp: não consegui restaurar o anel após falha ao apagar ({e_anel})"
                );
            }
            if let Some(nome) = &backup_nome {
                let (p, n) = (pasta.clone(), nome.clone());
                let rest = tokio::task::spawn_blocking(move || restaurar_catalogo(&p, &n)).await;
                match rest {
                    Ok(Ok(())) => remover_marcador(&pasta),
                    // Sem restauração limpa o marcador fica: a próxima abertura tenta de novo.
                    other => eprintln!(
                        "[atelier-rede] sair do Warp: anel não apagado e catálogo não restaurado ({other:?})"
                    ),
                }
            } else {
                remover_marcador(&pasta);
            }
            self.reiniciar_apos_falha_de_sair().await;
            return Err(e);
        }

        // 7. config.toml.
        self.mutar_config_sincronizada(aplicar_saida_na_config)
            .map_err(|e| {
                ErroRede::Io(format!(
                    "o catálogo foi arquivado e o anel apagado, mas não consegui gravar o config.toml \
                     ({e}); reabra o app para concluir"
                ))
            })?;

        // 8. RAM, marcador e UI.
        self.concluir_saida_em_ram();
        remover_marcador(&pasta);
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "desligada",
        }));

        // rotação só depois do sucesso, para nunca apagar o backup anterior à toa.
        let p3 = pasta.clone();
        let _ = tokio::task::spawn_blocking(move || rotacionar_backups(&p3, MAX_BACKUPS_CATALOGO)).await;

        Ok(ResultadoSair {
            ok: true,
            estado: "desligada".into(),
            backup: backup_path.map(|p| p.to_string_lossy().into_owned()),
            avisos,
        })
    }

    /// Passo 8 (RAM): diagnóstico e caches de segurança.
    fn concluir_saida_em_ram(&self) {
        self.diag.limpar_tudo();
        self.invalidar_cache_seguranca_carga();
        self.invalidar_cache_chaveiro_e_estado();
    }

    /// Depois de uma saída que falhou e foi desfeita: religa a rede se o estado salvo ainda é `ativa`.
    async fn reiniciar_apos_falha_de_sair(self: &Arc<Self>) {
        if let Err(e) = self.inicializar_se_ativa_sem_retomada().await {
            eprintln!("[atelier-rede] sair do Warp: não consegui religar a rede após a falha: {e}");
        }
        self.invalidar_cache_estado();
    }

    /// Chamado no início de `inicializar_se_ativa`: se o app fechou no meio de uma saída, termina
    /// (catálogo já arquivado) ou desfaz (nada arquivado ainda), sem nunca tocar em dados do usuário.
    pub(super) async fn retomar_sair_pendente(self: &Arc<Self>) {
        let _voo = self.sair_lock.lock().await;
        let pasta = self.pasta_atelier.clone();
        let Some(m) = ler_marcador(&pasta) else {
            return;
        };
        eprintln!("[atelier-rede] sair do Warp: retomando uma saída interrompida");
        let catalogo_existe = pasta.join(ARQUIVO_CATALOGO).exists();
        let backup_existe = m.backup.as_ref().is_some_and(|b| pasta.join(b).exists());
        if catalogo_existe && !backup_existe {
            // nada foi arquivado: a saída é abandonada e a rede segue como estava
            remover_marcador(&pasta);
            return;
        }
        if let Some(dono) = &m.dono_id {
            let backup_anel = match self.chaveiro_carregar_anel_async(dono.clone()).await {
                Ok(a) => a,
                Err(e) => {
                    eprintln!(
                        "[atelier-rede] sair do Warp: chaveiro indisponível ao retomar ({e}); desfazendo"
                    );
                    if let Some(nome) = &m.backup
                        && !catalogo_existe
                        && let Err(e2) = restaurar_catalogo(&pasta, nome)
                    {
                        eprintln!(
                            "[atelier-rede] sair do Warp: não consegui restaurar o catálogo ({e2})"
                        );
                        return;
                    }
                    remover_marcador(&pasta);
                    return;
                }
            };
            if let Err(e) = self.chaveiro_apagar_anel_async(dono.clone()).await {
                eprintln!(
                    "[atelier-rede] sair do Warp: anel não apagado ao retomar ({e}); desfazendo"
                );
                if let Some(anel_salvo) = backup_anel {
                    let _ = self
                        .chaveiro_guardar_anel_async(dono.clone(), anel_salvo)
                        .await;
                }
                if let Some(nome) = &m.backup
                    && !catalogo_existe
                    && let Err(e2) = restaurar_catalogo(&pasta, nome)
                {
                    eprintln!(
                        "[atelier-rede] sair do Warp: não consegui restaurar o catálogo ({e2})"
                    );
                    return; // mantém o marcador para nova tentativa
                }
                remover_marcador(&pasta);
                return;
            }
        }
        if self.mutar_config_sincronizada(aplicar_saida_na_config).is_err() {
            return; // mantém o marcador: tenta de novo na próxima abertura
        }
        self.concluir_saida_em_ram();
        remover_marcador(&pasta);
        let p = pasta.clone();
        let _ = tokio::task::spawn_blocking(move || rotacionar_backups(&p, MAX_BACKUPS_CATALOGO)).await;
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "desligada",
        }));
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::sync::RwLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    use sha2::{Digest, Sha256};
    use tokio::sync::broadcast;
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use crate::rede::chaveiro::{AnelChavesRede, ChaveiroIndisponivelSimulado, ChaveiroMemoria, CofreChavesRede};
    use crate::rede::log_dispositivos::{EventoLogDispositivos, PayloadDelegar};
    use crate::rede::tipos::{EstadoWorker, PapelDispositivo};
    use crate::sync::identidade::DeviceLocal;
    use crate::workspace::{Config, Workspace};

    struct Pasta(PathBuf);
    impl Pasta {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!("atelier-sair-{prefixo}-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Pasta {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn hash_arquivo(p: &Path) -> String {
        let bytes = std::fs::read(p).unwrap();
        format!("{:x}", Sha256::digest(bytes))
    }

    /// Chaveiro que delega à memória mas pode falhar o `apagar_anel` (ex.: trancado no meio).
    struct ChaveiroFalhaApagar {
        interno: ChaveiroMemoria,
        falhar: AtomicBool,
    }
    impl CofreChavesRede for ChaveiroFalhaApagar {
        fn diagnosticar(&self) -> ResRede<()> {
            self.interno.diagnosticar()
        }
        fn guardar_anel(&self, p: &str, a: &AnelChavesRede) -> ResRede<()> {
            self.interno.guardar_anel(p, a)
        }
        fn carregar_anel(&self, p: &str) -> ResRede<Option<AnelChavesRede>> {
            self.interno.carregar_anel(p)
        }
        fn apagar_anel(&self, p: &str) -> ResRede<()> {
            if self.falhar.load(Ordering::SeqCst) {
                return Err(ErroRede::ChaveiroIndisponivel("chaveiro trancado".into()));
            }
            self.interno.apagar_anel(p)
        }
        fn guardar_segredo_local(&self, c: &str, b: &[u8]) -> ResRede<()> {
            self.interno.guardar_segredo_local(c, b)
        }
        fn ler_segredo_local(&self, c: &str) -> ResRede<Option<Zeroizing<Vec<u8>>>> {
            self.interno.ler_segredo_local(c)
        }
    }

    struct Cenario {
        tmp: Pasta,
        g: Arc<RedeGerente>,
        cfg: Arc<RwLock<Config>>,
        chaveiro: Arc<ChaveiroFalhaApagar>,
        dono_id: String,
        arquivos_usuario: Vec<PathBuf>,
    }

    impl Cenario {
        /// Para os ouvintes e deixa o runtime assentar: sem tarefa de fundo mexendo no banco do workspace
        /// (um banco WAL muda de bytes ao fechar a última conexão), o hash por bytes vira prova estrita.
        async fn assentar(&self) {
            self.g.parar_ouvintes_e_conexoes().await;
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }

        /// Conteúdo lógico (documentos) do banco do workspace, estável mesmo com o runtime ligado.
        fn documentos(&self) -> Vec<String> {
            let conn = Connection::open_with_flags(&self.arquivos_usuario[0], OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            let mut st = conn.prepare("SELECT titulo FROM itens ORDER BY id").unwrap();
            st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect()
        }

        /// Hash de cada arquivo de "dados do usuário" (banco, cofre, nota).
        fn hashes_usuario(&self) -> Vec<(PathBuf, String)> {
            self.arquivos_usuario
                .iter()
                .map(|p| (p.clone(), hash_arquivo(p)))
                .collect()
        }
    }

    async fn cenario(nome: &str) -> Cenario {
        let tmp = Pasta::nova(nome);
        // "dados do usuário": bancos de workspace e cofre falsos, com hash para provar que ficam intactos.
        let ws_dir = tmp.0.join("workspaces").join("trabalho");
        std::fs::create_dir_all(ws_dir.join("itens")).unwrap();
        let banco = crate::workspace::banco_da(&ws_dir.to_string_lossy());
        let dev = DeviceLocal::carregar_ou_criar_em(&tmp.0).unwrap();
        {
            let conn = crate::db::abrir_com_device(&banco, &dev).unwrap();
            let tipo = crate::db::criar_tipo(&conn, &json!({ "nome": "Nota", "icone": "N" })).unwrap();
            crate::db::criar_item(&conn, &json!({ "titulo": "documento do usuario", "tipo_id": tipo })).unwrap();
            // fecha o WAL no arquivo principal para o hash ser estável durante o teste
            let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
        }
        let cofre = ws_dir.join(crate::cofre::ARQUIVO);
        std::fs::write(&cofre, b"cofre cifrado do usuario").unwrap();
        let nota = ws_dir.join("itens").join("nota.md");
        std::fs::write(&nota, "# minha nota").unwrap();
        let arquivos_usuario = vec![banco.clone(), cofre.clone(), nota.clone()];
        let mut c = Config::default();
        c.workspaces.push(Workspace {
            nome: "Trabalho".into(),
            caminho: ws_dir.to_string_lossy().into_owned(),
        });
        let cfg = Arc::new(RwLock::new(c));
        let chaveiro = Arc::new(ChaveiroFalhaApagar {
            interno: ChaveiroMemoria::novo(),
            falhar: AtomicBool::new(false),
        });
        let (tx, _rx) = broadcast::channel(64);
        let g = Arc::new(
            RedeGerente::novo(tmp.0.clone(), chaveiro.clone(), Arc::clone(&cfg), tx)
                .com_loopback_teste(true),
        );
        g.configurar_estado_cfg(Arc::clone(&cfg), tmp.0.join("config.toml"));
        let criada = g
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        // segredo local do selo do Portal de Tela: deve sobreviver
        chaveiro
            .guardar_segredo_local(crate::contratos_v1::CHAVEIRO_REDE_CONTA_SELO_TELA, b"selo-hmac")
            .unwrap();
        // estado a ser limpo
        {
            let mut cg = cfg.write().unwrap();
            cg.preferencias.rede.porta = 7999;
            cg.preferencias.rede.descoberta_lan = false;
            cg.preferencias.rede.workspaces_ocultos = vec!["ws-oculto".into()];
            cg.preferencias.rede.enderecos_pares.insert("dev-x".into(), vec!["10.0.0.5:7478".into()]);
            cg.preferencias.rede.workspaces_sincronizados = Some(vec!["ws-a".into()]);
            cg.local.companions_somente_leitura.insert("cel-1".into());
        }
        Cenario {
            tmp,
            g,
            cfg,
            chaveiro,
            dono_id: criada.dono_id,
            arquivos_usuario,
        }
    }

    /// Delega direto no log (assinado pelo admin local) um Companion ativo.
    fn delegar_companion(c: &Cenario, device_id: &str, byte: u8) {
        let anel = c.chaveiro.carregar_anel(&c.dono_id).unwrap().unwrap();
        let chave = ed25519_dalek::SigningKey::from_bytes(&anel.device_ed25519_priv);
        let mut cat = CatalogoDono::abrir(&c.g.caminho_catalogo()).unwrap();
        let cab = cat.listar_log_dispositivos().unwrap().last().unwrap().clone();
        let ev = EventoLogDispositivos::criar_delegar(
            cab.seq + 1,
            cab.hash,
            [byte; 32],
            &PayloadDelegar {
                device_id: device_id.into(),
                x25519_pub: [byte.wrapping_add(1); 32],
                nome: "Celular".into(),
                papel: PapelDispositivo::Companion,
                capacidades: vec!["assinar".into()],
                os: "android".into(),
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::Desligado,
                envelopes_hashes: vec![],
                chaves_versao: Default::default(),
            },
            "2026-12-18T15:00:00Z",
            &chave,
        )
        .unwrap();
        cat.anexar_evento_log(&ev, 1_800_000_000).unwrap();
    }

    // ---------- helpers puros ----------

    #[test]
    fn nome_de_backup_segue_o_padrao_e_ignora_wal_shm() {
        let t = Pasta::nova("nomes");
        let n = nome_backup_livre(&t.0);
        assert!(eh_nome_de_backup(&n), "{n}");
        assert_eq!(n.len(), PREFIXO_BACKUP.len() + 14);
        assert!(eh_nome_de_backup("catalogo_dono.db.bak-20260101000000-2"));
        assert!(!eh_nome_de_backup("catalogo_dono.db.bak-20260101000000-wal"));
        assert!(!eh_nome_de_backup("catalogo_dono.db.bak-2026"));
        assert!(!eh_nome_de_backup("catalogo_dono.db"));
        // colisão no mesmo segundo: ganha sufixo
        std::fs::write(t.0.join(&n), b"x").unwrap();
        let n2 = nome_backup_livre(&t.0);
        assert_ne!(n, n2);
        assert!(eh_nome_de_backup(&n2));
    }

    #[test]
    fn rotacao_mantem_so_os_dois_mais_recentes_com_wal_shm() {
        let t = Pasta::nova("rot");
        for ts in ["20260101000000", "20260102000000", "20260103000000", "20260104000000"] {
            std::fs::write(t.0.join(format!("{PREFIXO_BACKUP}{ts}")), ts).unwrap();
        }
        std::fs::write(t.0.join(format!("{PREFIXO_BACKUP}20260101000000-wal")), "w").unwrap();
        std::fs::write(t.0.join("device.toml"), "intacto").unwrap();
        let apagados = rotacionar_backups(&t.0, MAX_BACKUPS_CATALOGO);
        assert_eq!(apagados.len(), 2);
        assert_eq!(
            listar_backups(&t.0),
            vec![
                format!("{PREFIXO_BACKUP}20260103000000"),
                format!("{PREFIXO_BACKUP}20260104000000")
            ]
        );
        assert!(!t.0.join(format!("{PREFIXO_BACKUP}20260101000000-wal")).exists());
        assert!(t.0.join("device.toml").exists(), "só backups do catálogo são tocados");
    }

    #[test]
    fn marcador_ida_e_volta_e_remocao() {
        let t = Pasta::nova("marc");
        assert!(ler_marcador(&t.0).is_none());
        let m = MarcadorSair {
            dono_id: Some("dono".into()),
            backup: Some("catalogo_dono.db.bak-20260101000000".into()),
            iniciado_em: "agora".into(),
        };
        gravar_marcador(&t.0, &m).unwrap();
        assert_eq!(ler_marcador(&t.0), Some(m));
        remover_marcador(&t.0);
        assert!(ler_marcador(&t.0).is_none());
    }

    #[test]
    fn arquivar_e_restaurar_catalogo_com_wal_pendente() {
        let t = Pasta::nova("arq");
        assert_eq!(arquivar_catalogo(&t.0, "catalogo_dono.db.bak-20260101000000").unwrap(), None);
        {
            let cat = CatalogoDono::abrir(&t.0.join(ARQUIVO_CATALOGO)).unwrap();
            drop(cat);
        }
        let destino = arquivar_catalogo(&t.0, "catalogo_dono.db.bak-20260101000000")
            .unwrap()
            .unwrap();
        assert!(destino.exists());
        assert!(!t.0.join(ARQUIVO_CATALOGO).exists());
        // o backup abre sozinho como catálogo válido
        assert!(CatalogoDono::abrir(&destino).is_ok());
        restaurar_catalogo(&t.0, "catalogo_dono.db.bak-20260101000000").unwrap();
        assert!(t.0.join(ARQUIVO_CATALOGO).exists());
    }

    #[test]
    fn config_de_saida_preserva_porta_interfaces_descoberta_e_ocultas() {
        let mut cfg = Config::default();
        cfg.preferencias.rede.estado = "ativa".into();
        cfg.preferencias.rede.porta = 8123;
        cfg.preferencias.rede.interfaces = vec!["192.168.0.2".into()];
        cfg.preferencias.rede.descoberta_lan = false;
        cfg.preferencias.rede.workspaces_ocultos = vec!["a".into()];
        cfg.preferencias.rede.enderecos_pares.insert("d".into(), vec!["1.1.1.1:1".into()]);
        cfg.preferencias.rede.workspaces_sincronizados = Some(vec!["a".into()]);
        cfg.local.companions_somente_leitura.insert("c".into());
        aplicar_saida_na_config(&mut cfg);
        let r = &cfg.preferencias.rede;
        assert_eq!(r.estado, "desligada");
        assert_eq!(r.porta, 8123);
        assert_eq!(r.interfaces, vec!["192.168.0.2".to_string()]);
        assert!(!r.descoberta_lan);
        assert_eq!(r.workspaces_ocultos, vec!["a".to_string()]);
        assert!(r.enderecos_pares.is_empty());
        assert!(r.workspaces_sincronizados.is_none());
        assert!(cfg.local.companions_somente_leitura.is_empty());
    }

    // ---------- fluxo com gerente ----------

    #[tokio::test]
    async fn sair_arquiva_catalogo_apaga_anel_e_nao_toca_nos_dados_do_usuario() {
        let c = cenario("ok").await;
        let device_antes = std::fs::read(c.tmp.0.join("device.toml")).unwrap();
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_some());
        assert_eq!(c.g.estado_atual().unwrap().estado, "ativa");
        let docs_antes = c.documentos();
        assert_eq!(docs_antes, vec!["documento do usuario".to_string()]);
        let hashes_antes = c.hashes_usuario();

        let res = c.g.sair_da_rede().await.unwrap();
        assert!(res.ok);
        assert_eq!(res.estado, "desligada");
        let backup = PathBuf::from(res.backup.clone().expect("backup"));
        assert!(backup.exists());
        assert!(eh_nome_de_backup(backup.file_name().unwrap().to_str().unwrap()));
        assert!(!c.tmp.0.join(ARQUIVO_CATALOGO).exists());
        assert!(!c.tmp.0.join(ARQUIVO_MARCADOR_SAIR).exists());
        // anel apagado, segredo local do selo intacto
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_none());
        assert_eq!(
            c.chaveiro
                .ler_segredo_local(crate::contratos_v1::CHAVEIRO_REDE_CONTA_SELO_TELA)
                .unwrap()
                .as_deref()
                .map(|v| v.as_slice()),
            Some(b"selo-hmac".as_slice())
        );
        // device.toml intacto; dados do usuário com o mesmo hash
        assert_eq!(std::fs::read(c.tmp.0.join("device.toml")).unwrap(), device_antes);
        // com o runtime ligado o banco WAL muda de bytes sozinho: aqui vale o conteúdo lógico + os
        // arquivos que não são SQLite; a prova por bytes do banco está em `..._bytes_do_banco_identicos`
        assert_eq!(c.documentos(), docs_antes);
        let depois = c.hashes_usuario();
        assert_eq!(depois[1..], hashes_antes[1..], "cofre/notas mudaram");
        // config
        {
            let cg = c.cfg.read().unwrap();
            let r = &cg.preferencias.rede;
            assert_eq!(r.estado, "desligada");
            assert_eq!(r.porta, 7999);
            assert!(!r.descoberta_lan);
            assert_eq!(r.workspaces_ocultos, vec!["ws-oculto".to_string()]);
            assert!(r.enderecos_pares.is_empty());
            assert!(r.workspaces_sincronizados.is_none());
            assert!(cg.local.companions_somente_leitura.is_empty());
        }
        let salvo = crate::workspace::carregar_de(&c.tmp.0.join("config.toml")).unwrap();
        assert_eq!(salvo.preferencias.rede.estado, "desligada");
        // estado da UI agora é "desligada" e sem dispositivos
        let st = c.g.estado_atual().unwrap();
        assert_eq!(st.estado, "desligada");
        assert!(st.dono_id.is_none());
        assert!(st.dispositivos.is_empty());
        assert!(!st.runtime_ativo);
        // sair de novo é recusado
        assert!(matches!(c.g.sair_da_rede().await, Err(ErroRede::Invalido(_))));
    }

    #[tokio::test]
    async fn sair_com_runtime_parado_deixa_os_bytes_do_banco_identicos() {
        let c = cenario("bytes").await;
        c.assentar().await;
        let hashes_antes = c.hashes_usuario();
        c.g.sair_da_rede().await.unwrap();
        assert_eq!(c.hashes_usuario(), hashes_antes, "dados do usuário mudaram");
    }

    #[tokio::test]
    async fn backups_ficam_rotacionados_em_dois_apos_varias_saidas() {
        let c = cenario("rot-fluxo").await;
        // dois backups antigos já existem
        for ts in ["20250101000000", "20250102000000"] {
            std::fs::write(c.tmp.0.join(format!("{PREFIXO_BACKUP}{ts}")), ts).unwrap();
        }
        let res = c.g.sair_da_rede().await.unwrap();
        let lista = listar_backups(&c.tmp.0);
        assert_eq!(lista.len(), MAX_BACKUPS_CATALOGO, "{lista:?}");
        let novo = PathBuf::from(res.backup.unwrap());
        assert!(lista.contains(&novo.file_name().unwrap().to_string_lossy().into_owned()));
        assert!(!lista.contains(&format!("{PREFIXO_BACKUP}20250101000000")));
    }

    #[tokio::test]
    async fn rollback_se_o_chaveiro_falha_ao_apagar_o_anel() {
        let c = cenario("rollback").await;
        c.chaveiro.falhar.store(true, Ordering::SeqCst);
        c.assentar().await;
        let hashes_antes = c.hashes_usuario();
        let err = c.g.sair_da_rede().await.unwrap_err();
        assert!(matches!(err, ErroRede::ChaveiroIndisponivel(_)), "{err:?}");
        // catálogo de volta no lugar, sem backup órfão nem marcador, anel e config intactos
        assert!(c.tmp.0.join(ARQUIVO_CATALOGO).exists());
        assert!(listar_backups(&c.tmp.0).is_empty());
        assert!(!c.tmp.0.join(ARQUIVO_MARCADOR_SAIR).exists());
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_some());
        assert_eq!(c.cfg.read().unwrap().preferencias.rede.estado, "ativa");
        // o catálogo continua legível e com a mesma identidade
        let cat = CatalogoDono::abrir(&c.tmp.0.join(ARQUIVO_CATALOGO)).unwrap();
        assert_eq!(cat.obter_identidade().unwrap().unwrap().dono_id, c.dono_id);
        drop(cat);
        assert_eq!(c.hashes_usuario(), hashes_antes, "dados do usuário mudaram");
        // e dá para sair depois que o chaveiro destranca
        c.chaveiro.falhar.store(false, Ordering::SeqCst);
        assert!(c.g.sair_da_rede().await.unwrap().ok);
    }

    #[tokio::test]
    async fn chaveiro_trancado_desde_o_inicio_falha_sem_derrubar_nada() {
        let tmp = Pasta::nova("trancado");
        let (tx, _rx) = broadcast::channel(8);
        let cfg = Arc::new(RwLock::new(Config::default()));
        // cria a rede com chaveiro bom, depois troca por um gerente com chaveiro trancado
        let bom = Arc::new(ChaveiroMemoria::novo());
        let g0 = Arc::new(
            RedeGerente::novo(tmp.0.clone(), bom, Arc::clone(&cfg), tx.clone()).com_loopback_teste(true),
        );
        g0.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0).await.unwrap();
        let g1 = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                Arc::new(ChaveiroIndisponivelSimulado::novo("trancado")),
                Arc::clone(&cfg),
                tx,
            )
            .com_loopback_teste(true),
        );
        assert!(g1.sair_da_rede().await.is_err());
        assert!(tmp.0.join(ARQUIVO_CATALOGO).exists());
        assert!(listar_backups(&tmp.0).is_empty());
        assert!(!tmp.0.join(ARQUIVO_MARCADOR_SAIR).exists());
    }

    #[tokio::test]
    async fn desligada_recusa_sair() {
        let tmp = Pasta::nova("desligada");
        let (tx, _rx) = broadcast::channel(8);
        let g = Arc::new(RedeGerente::novo(
            tmp.0.clone(),
            Arc::new(ChaveiroMemoria::novo()),
            Arc::new(RwLock::new(Config::default())),
            tx,
        ));
        assert!(matches!(g.sair_da_rede().await, Err(ErroRede::Invalido(_))));
    }

    #[tokio::test]
    async fn retomada_conclui_saida_interrompida_depois_do_arquivamento() {
        let c = cenario("retoma").await;
        // simula: app fechou depois do passo 5 (catálogo arquivado, marcador gravado)
        let nome = nome_backup_livre(&c.tmp.0);
        gravar_marcador(
            &c.tmp.0,
            &MarcadorSair {
                dono_id: Some(c.dono_id.clone()),
                backup: Some(nome.clone()),
                iniciado_em: "x".into(),
            },
        )
        .unwrap();
        arquivar_catalogo(&c.tmp.0, &nome).unwrap().unwrap();
        // "o app fechou": os ouvintes que a criação subiu não existem mais ao reabrir
        c.assentar().await;
        let hashes_antes = c.hashes_usuario();
        c.g.inicializar_se_ativa().await.unwrap();
        assert!(ler_marcador(&c.tmp.0).is_none());
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_none());
        assert_eq!(c.cfg.read().unwrap().preferencias.rede.estado, "desligada");
        assert!(c.tmp.0.join(&nome).exists());
        assert!(!c.g.runtime_esta_ativo());
        assert_eq!(c.hashes_usuario(), hashes_antes, "dados do usuário mudaram");
    }

    #[tokio::test]
    async fn retomada_abandona_saida_que_nao_arquivou_nada() {
        let c = cenario("retoma-nada").await;
        gravar_marcador(
            &c.tmp.0,
            &MarcadorSair {
                dono_id: Some(c.dono_id.clone()),
                backup: Some(nome_backup_livre(&c.tmp.0)),
                iniciado_em: "x".into(),
            },
        )
        .unwrap();
        c.g.retomar_sair_pendente().await;
        assert!(ler_marcador(&c.tmp.0).is_none());
        assert!(c.tmp.0.join(ARQUIVO_CATALOGO).exists());
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_some());
        assert_eq!(c.cfg.read().unwrap().preferencias.rede.estado, "ativa");
    }

    #[tokio::test]
    async fn retomada_desfaz_se_o_chaveiro_continua_falhando() {
        let c = cenario("retoma-falha").await;
        let nome = nome_backup_livre(&c.tmp.0);
        gravar_marcador(
            &c.tmp.0,
            &MarcadorSair {
                dono_id: Some(c.dono_id.clone()),
                backup: Some(nome.clone()),
                iniciado_em: "x".into(),
            },
        )
        .unwrap();
        arquivar_catalogo(&c.tmp.0, &nome).unwrap().unwrap();
        c.chaveiro.falhar.store(true, Ordering::SeqCst);
        c.g.retomar_sair_pendente().await;
        assert!(c.tmp.0.join(ARQUIVO_CATALOGO).exists(), "catálogo restaurado");
        assert!(ler_marcador(&c.tmp.0).is_none());
        assert!(c.chaveiro.carregar_anel(&c.dono_id).unwrap().is_some());
    }

    #[tokio::test]
    async fn unico_admin_com_outro_aparelho_gera_aviso_so_do_que_se_aplica() {
        // sozinho: sem avisos
        let c = cenario("avisos").await;
        let (dono, avisos) = ler_contexto_sair(&c.tmp.0);
        assert_eq!(dono.as_deref(), Some(c.dono_id.as_str()));
        assert!(avisos.is_empty(), "{avisos:?}");
        // com um companion ativo: único admin → 2 avisos
        delegar_companion(&c, "comp-1", 0x31);
        let (_, avisos) = ler_contexto_sair(&c.tmp.0);
        assert_eq!(avisos.len(), 2, "{avisos:?}");
        assert!(avisos[0].contains("único administrador"));
        assert!(avisos[1].contains("Revogue"));
    }

    fn registro(device_id: &str, byte: u8, status: EstadoDispositivo) -> super::super::tipos::RegistroDispositivo {
        super::super::tipos::RegistroDispositivo {
            device_id: device_id.into(),
            device_pub: [byte; 32],
            x25519_pub: [byte; 32],
            nome: "x".into(),
            papel: PapelDispositivo::Par,
            capacidades: vec![],
            status,
            delegado_por: None,
            enderecos: vec![],
            visto_em: None,
            os: "linux".into(),
            agentes_disponiveis: vec![],
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            revogado_em: None,
        }
    }

    /// Um aparelho re-pareado volta com o mesmo `device_id` e outra chave: só a chave pública
    /// identifica sem ambiguidade; o `device_id` repetido nunca revoga o aparelho errado.
    #[test]
    fn localizar_dispositivo_por_device_pub_hex_desambigua_device_id_duplicado() {
        use super::super::gerente::localizar_dispositivo;
        use super::super::log_dispositivos::EstadoConfianca;
        use super::super::transporte::decodificar_hex;

        let hex = |b: u8| [b; 32].iter().map(|x| format!("{x:02x}")).collect::<String>();
        let mut est = EstadoConfianca::vazio([9u8; 32]);
        est.dispositivos
            .insert([1u8; 32], registro("pc-b", 1, EstadoDispositivo::Ativo));
        est.dispositivos
            .insert([2u8; 32], registro("pc-b", 2, EstadoDispositivo::Ativo));
        est.dispositivos
            .insert([3u8; 32], registro("pc-c", 3, EstadoDispositivo::Ativo));

        // pela chave: exatamente o aparelho pedido
        assert_eq!(localizar_dispositivo(&est, &hex(1)).unwrap().device_pub, [1u8; 32]);
        assert_eq!(localizar_dispositivo(&est, &hex(2)).unwrap().device_pub, [2u8; 32]);
        assert!(decodificar_hex(&hex(1)).is_ok());
        // pelo device_id duplicado: recusa e manda usar a chave pública
        let err = localizar_dispositivo(&est, "pc-b").unwrap_err().to_string();
        assert!(err.contains("device_pub_hex"), "{err}");
        // device_id único continua funcionando (compatibilidade)
        assert_eq!(localizar_dispositivo(&est, "pc-c").unwrap().device_pub, [3u8; 32]);

        // um revogado e um ativo com o mesmo id: o ativo é o alvo do device_id
        est.dispositivos
            .insert([1u8; 32], registro("pc-b", 1, EstadoDispositivo::Revogado));
        est.revogados.insert([1u8; 32]);
        assert_eq!(localizar_dispositivo(&est, "pc-b").unwrap().device_pub, [2u8; 32]);
        // só revogados: devolve o registro (o chamador reporta "já está revogado")
        est.dispositivos
            .insert([2u8; 32], registro("pc-b", 2, EstadoDispositivo::Revogado));
        est.revogados.insert([2u8; 32]);
        assert_eq!(
            localizar_dispositivo(&est, "pc-b").unwrap().status,
            EstadoDispositivo::Revogado
        );
        assert!(localizar_dispositivo(&est, "nao-existe").is_err());
        assert!(localizar_dispositivo(&est, "  ").is_err());
    }
}
