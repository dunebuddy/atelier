//! Watcher de arquivos seguro (`notify` estritamente `NonRecursive`), supressão de eco
//! com TTL (3s), debounce (300ms) com hash/SQLite fora do runtime async (`spawn_blocking`),
//! recarga dinâmica de `.atelierignore` e reconciliação seletiva inicial (§7.3).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::workspace;
use crate::db;
use crate::sync::arquivos::{
    self, RegrasIgnore, calcular_manifesto_disco_no_workspace, caminho_longo_disco,
    caminho_no_escopo_manifesto, eh_arquivo_aposentado_zip, eh_excluido_embutido,
    validar_caminho_relativo_arquivo,
};
use crate::sync::identidade::DeviceLocal;

use super::tipos::{ErroRede, ResRede};

/// Janela padrão de debounce para coalescer rajadas de eventos do sistema de arquivos.
pub const DEBOUNCE_WATCHER_PADRAO: Duration = Duration::from_millis(300);

/// Teto máximo de atraso do debounce desde o primeiro evento pendente (M4), garantindo
/// que um fluxo contínuo de escrita nunca adie o processamento indefinidamente.
pub const MAX_ATRASO_DEBOUNCE: Duration = Duration::from_secs(2);

/// TTL padrão da supressão de eco para operações aplicadas pela própria Rede Pessoal.
pub const TTL_SUPRESSAO_ECO_PADRAO: Duration = Duration::from_secs(3);

const ARQUIVO_ATELIERIGNORE: &str = ".atelierignore";

fn calcular_max_atraso_debounce(debounce: Duration) -> Duration {
    if debounce >= DEBOUNCE_WATCHER_PADRAO {
        MAX_ATRASO_DEBOUNCE.max(debounce)
    } else {
        debounce
            .saturating_mul(5)
            .min(MAX_ATRASO_DEBOUNCE)
            .max(debounce)
    }
}

// ---------- Supressão de eco (`MapaSupressaoEco`) ----------

/// Mapa thread-safe com TTL (padrão 3s) que suprime ecos do watcher gerados pelo próprio
/// motor de rede (movimentação staging → destino final, rename ou remoção remota).
///
/// Chaveado por `(bancada_id, caminho_relativo)`:
/// - `Some(sha256_total)` suprime apenas eventos cujo conteúdo em disco tenha o mesmo SHA-256
///   (uma edição local subsequente com outro hash NÃO é suprimida);
/// - `None` suprime eventos de remoção/rename de saída para aquele caminho.
#[derive(Debug)]
pub struct MapaSupressaoEco {
    entradas: Mutex<HashMap<(String, String), Vec<(Option<String>, Instant)>>>,
    ttl: Duration,
}

impl Default for MapaSupressaoEco {
    fn default() -> Self {
        Self::novo(TTL_SUPRESSAO_ECO_PADRAO)
    }
}

impl MapaSupressaoEco {
    pub fn novo(ttl: Duration) -> Self {
        Self {
            entradas: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    fn normalizar_caminho(caminho_rel: &str) -> String {
        caminho_rel
            .trim()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string()
    }

    /// Registra que o motor de rede vai gravar/mover `caminho_rel` com conteúdo `sha256_total`.
    pub fn registrar_escrita(&self, workspace_id: &str, caminho_rel: &str, sha256_total: &str) {
        let rel = Self::normalizar_caminho(caminho_rel);
        if workspace_id.is_empty() || rel.is_empty() {
            return;
        }
        let sha = sha256_total.trim().to_ascii_lowercase();
        let agora = Instant::now();
        let mut mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        Self::podar_locked(&mut mapa, self.ttl, agora);
        mapa.entry((workspace_id.to_string(), rel))
            .or_default()
            .push((Some(sha), agora));
    }

    /// Registra que o motor de rede vai remover/mover de saída `caminho_rel`.
    pub fn registrar_remocao(&self, workspace_id: &str, caminho_rel: &str) {
        let rel = Self::normalizar_caminho(caminho_rel);
        if workspace_id.is_empty() || rel.is_empty() {
            return;
        }
        let agora = Instant::now();
        let mut mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        Self::podar_locked(&mut mapa, self.ttl, agora);
        mapa.entry((workspace_id.to_string(), rel))
            .or_default()
            .push((None, agora));
    }

    /// Indica se o evento para `(bancada_id, caminho_rel, sha256_atual)` é um eco recente do motor.
    pub fn deve_suprimir(
        &self,
        workspace_id: &str,
        caminho_rel: &str,
        sha256_atual: Option<&str>,
    ) -> bool {
        let rel = Self::normalizar_caminho(caminho_rel);
        let agora = Instant::now();
        let mut mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        Self::podar_locked(&mut mapa, self.ttl, agora);
        let Some(lista) = mapa.get(&(workspace_id.to_string(), rel)) else {
            return false;
        };
        match sha256_atual {
            Some(sha) => lista.iter().any(|(esperado, _)| {
                esperado
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(sha))
            }),
            None => lista.iter().any(|(esperado, _)| esperado.is_none()),
        }
    }

    /// Remove entradas expiradas do mapa.
    pub fn limpar_expiradas(&self) {
        let mut mapa = self.entradas.lock().unwrap_or_else(|e| e.into_inner());
        Self::podar_locked(&mut mapa, self.ttl, Instant::now());
    }

    fn podar_locked(
        mapa: &mut HashMap<(String, String), Vec<(Option<String>, Instant)>>,
        ttl: Duration,
        agora: Instant,
    ) {
        mapa.retain(|_, lista| {
            lista.retain(|(_, ts)| agora.saturating_duration_since(*ts) <= ttl);
            !lista.is_empty()
        });
    }
}

// ---------- Helpers de caminho e varredura seletiva ----------

/// Especificação de uma bancada monitorada pelo watcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceVigiada {
    pub workspace_id: String,
    pub pasta: PathBuf,
}

fn canonicalizar_ou_original(pasta: &Path) -> PathBuf {
    fs::canonicalize(pasta).unwrap_or_else(|_| pasta.to_path_buf())
}

fn caminho_relativo_unix(raiz: &Path, alvo: &Path) -> Option<String> {
    let rel = alvo.strip_prefix(raiz).ok()?;
    let mut partes = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => partes.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(partes.join("/"))
}

/// Indica se uma pasta relativa `rel_dir` dentro da bancada é elegível para watch `NonRecursive`.
///
/// Regras:
/// - Raiz `""` sempre é elegível (monitora criação de `itens/`, `conversas/`, `aposentados/` e `.atelierignore`);
/// - `aposentados` (exatamente o 1º nível, sem subpastas) é elegível;
/// - `itens`, `itens/...`, `conversas`, `conversas/...` são elegíveis desde que não excluídas por
///   `eh_excluido_embutido` nem por `regras.ignora(rel, true)`.
pub fn pasta_elegivel_para_watch(rel_dir: &str, regras: &RegrasIgnore) -> bool {
    let clean = rel_dir.replace('\\', "/");
    let clean = clean.trim_matches('/');
    if clean.is_empty() {
        return true;
    }
    if eh_excluido_embutido(clean) || regras.ignora(clean, true) {
        return false;
    }
    if clean == "aposentados" {
        return true;
    }
    clean == "itens"
        || clean.starts_with("itens/")
        || clean == "conversas"
        || clean.starts_with("conversas/")
}

/// Coleta todas as pastas elegíveis dentro de `raiz_bancada` para registro `NonRecursive`,
/// sem jamais seguir symlinks nem entrar em pastas excluídas/ignoradas.
pub fn coletar_pastas_elegiveis(raiz_workspace: &Path, regras: &RegrasIgnore) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    if !raiz_workspace.is_dir() {
        return out;
    }
    out.insert(raiz_workspace.to_path_buf());

    // `aposentados/` (somente 1º nível — nunca subpastas)
    let dir_apos = raiz_workspace.join("aposentados");
    if fs::symlink_metadata(caminho_longo_disco(&dir_apos))
        .ok()
        .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
        && pasta_elegivel_para_watch("aposentados", regras)
    {
        out.insert(dir_apos);
    }

    // `itens/` e `conversas/` seletivamente (pilha manual — nunca RecursiveMode::Recursive)
    for topo in ["itens", "conversas"] {
        let dir_topo = raiz_workspace.join(topo);
        if fs::symlink_metadata(caminho_longo_disco(&dir_topo))
            .ok()
            .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
            && pasta_elegivel_para_watch(topo, regras)
        {
            coletar_subpastas_elegiveis_em(raiz_workspace, &dir_topo, regras, &mut out);
        }
    }

    out
}

fn coletar_subpastas_elegiveis_em(
    raiz_workspace: &Path,
    pasta_inicial: &Path,
    regras: &RegrasIgnore,
    out: &mut BTreeSet<PathBuf>,
) {
    let mut pilha = vec![pasta_inicial.to_path_buf()];
    while let Some(dir) = pilha.pop() {
        let Some(rel) = caminho_relativo_unix(raiz_workspace, &dir) else {
            continue;
        };
        if !pasta_elegivel_para_watch(&rel, regras) {
            continue;
        }
        if !out.insert(dir.clone()) {
            continue;
        }
        let Ok(entradas) = fs::read_dir(caminho_longo_disco(&dir)) else {
            continue;
        };
        for entrada in entradas.flatten() {
            let Ok(tipo) = entrada.file_type() else {
                continue;
            };
            if tipo.is_symlink() || !tipo.is_dir() {
                continue;
            }
            let filho = dir.join(entrada.file_name());
            if let Some(rel_f) = caminho_relativo_unix(raiz_workspace, &filho)
                && pasta_elegivel_para_watch(&rel_f, regras)
            {
                pilha.push(filho);
            }
        }
    }
}

/// Coleta arquivos regulares elegíveis existentes dentro de `pasta_dir` (respeitando escopo,
/// exclusões embutidas, `.atelierignore` e rejeitando symlinks).
fn coletar_arquivos_elegiveis_em(
    raiz_workspace: &Path,
    pasta_dir: &Path,
    regras: &RegrasIgnore,
) -> Vec<String> {
    let mut out = Vec::new();
    let Some(rel_ini) = caminho_relativo_unix(raiz_workspace, pasta_dir) else {
        return out;
    };
    if !pasta_elegivel_para_watch(&rel_ini, regras) {
        return out;
    }

    if rel_ini == "aposentados" {
        if let Ok(entradas) = fs::read_dir(caminho_longo_disco(pasta_dir)) {
            for e in entradas.flatten() {
                let Ok(tipo) = e.file_type() else { continue };
                if tipo.is_symlink() || !tipo.is_file() {
                    continue;
                }
                let p = pasta_dir.join(e.file_name());
                if let Some(rel) = caminho_relativo_unix(raiz_workspace, &p)
                    && eh_arquivo_aposentado_zip(&rel)
                    && !eh_excluido_embutido(&rel)
                    && !regras.ignora(&rel, false)
                {
                    out.push(rel);
                }
            }
        }
        return out;
    }

    let mut pilha = vec![pasta_dir.to_path_buf()];
    while let Some(dir) = pilha.pop() {
        let Ok(entradas) = fs::read_dir(caminho_longo_disco(&dir)) else {
            continue;
        };
        for e in entradas.flatten() {
            let Ok(tipo) = e.file_type() else { continue };
            if tipo.is_symlink() {
                continue;
            }
            let p = dir.join(e.file_name());
            let Some(rel) = caminho_relativo_unix(raiz_workspace, &p) else {
                continue;
            };
            if tipo.is_dir() {
                if pasta_elegivel_para_watch(&rel, regras) {
                    pilha.push(p);
                }
            } else if tipo.is_file()
                && validar_caminho_relativo_arquivo(&rel).is_ok()
                && caminho_no_escopo_manifesto(&rel)
                && !eh_excluido_embutido(&rel)
                && !regras.ignora(&rel, false)
            {
                out.push(rel);
            }
        }
    }
    out
}

/// Resultado da reconciliação ou processamento de um lote de caminhos de uma bancada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResumoProcessamentoWatcher {
    pub registrados: usize,
    pub removidos: usize,
    pub ignorados_eco: usize,
    pub sem_alteracao: usize,
}

impl ResumoProcessamentoWatcher {
    pub fn houve_mudanca(&self) -> bool {
        self.registrados > 0 || self.removidos > 0
    }
}

/// Processa uma lista de caminhos relativos candidatos de uma bancada (em thread bloqueante),
/// validando escopo, symlink, `.atelierignore`, `MapaSupressaoEco` e comparando com o registro
/// atual em `sync_arquivos` para evitar emissão duplicada de `sync_ops`.
pub fn processar_caminhos_workspace(
    pasta_workspace: &Path,
    workspace_id: &str,
    dev: &DeviceLocal,
    caminhos_rel: &[String],
    regras: &RegrasIgnore,
    supressao: &MapaSupressaoEco,
) -> ResRede<ResumoProcessamentoWatcher> {
    let arq_db = workspace::banco_da(&pasta_workspace.to_string_lossy());
    if !arq_db.exists() {
        return Ok(ResumoProcessamentoWatcher::default());
    }
    let conn = db::abrir_conexao_sync(&arq_db, dev)?;
    let mut resumo = ResumoProcessamentoWatcher::default();

    let unicos: BTreeSet<String> = caminhos_rel
        .iter()
        .map(|c| c.trim().replace('\\', "/").trim_matches('/').to_string())
        .filter(|c| !c.is_empty())
        .collect();

    for rel in unicos {
        if eh_excluido_embutido(&rel) {
            continue;
        }
        let abs = pasta_workspace.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let abs_longo = caminho_longo_disco(&abs);

        match fs::symlink_metadata(&abs_longo) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                if validar_caminho_relativo_arquivo(&rel).is_err()
                    || !caminho_no_escopo_manifesto(&rel)
                    || regras.ignora(&rel, false)
                {
                    continue;
                }
                let Ok(manifesto) = calcular_manifesto_disco_no_workspace(pasta_workspace, &rel) else {
                    continue;
                };
                if supressao.deve_suprimir(workspace_id, &rel, Some(&manifesto.sha256_total)) {
                    resumo.ignorados_eco += 1;
                    continue;
                }
                if let Ok(Some(ex)) = arquivos::buscar_ativo_por_caminho_disco(&conn, &rel) {
                    // C1-runtime: nunca sobrescrever entrada com conflito local pendente ou download
                    // remoto em andamento (`estado_local != "local"`). A edição do usuário permanece
                    // no disco para ser preservada em `.atelier-versoes/` ao finalizar o staging.
                    if ex.conflito_local_pendente || ex.estado_local != "local" {
                        resumo.sem_alteracao += 1;
                        continue;
                    }
                    let exec_efetivo = manifesto.executavel.unwrap_or(ex.executavel);
                    if ex.sha256_total == manifesto.sha256_total
                        && ex.tamanho_bytes == manifesto.tamanho_bytes
                        && ex.executavel == exec_efetivo
                    {
                        resumo.sem_alteracao += 1;
                        continue;
                    }
                }
                if arquivos::registrar_arquivo_local(&conn, pasta_workspace, &rel).is_ok() {
                    resumo.registrados += 1;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Caso 1: arquivo específico removido (mapeia disco → UUID inclusive em colisão de caixa M1)
                if validar_caminho_relativo_arquivo(&rel).is_ok()
                    && caminho_no_escopo_manifesto(&rel)
                    && let Ok(Some(ex)) = arquivos::buscar_ativo_por_caminho_disco(&conn, &rel)
                {
                    if ex.estado_local != "local" {
                        continue;
                    }
                    if supressao.deve_suprimir(workspace_id, &rel, None) {
                        resumo.ignorados_eco += 1;
                        continue;
                    }
                    if let Ok(Some(_)) = arquivos::registrar_remocao_local(&conn, &rel) {
                        resumo.removidos += 1;
                    }
                    continue;
                }

                // Caso 2: subpasta inteira removida sob `itens/` ou `conversas/`
                if rel.starts_with("itens/") || rel.starts_with("conversas/") {
                    if let Ok(ativos_sob) = arquivos::listar_ativos_sob_prefixo(&conn, &rel) {
                        for arq in ativos_sob {
                            if arq.estado_local != "local" {
                                continue;
                            }
                            let disco_rel = arq.caminho_disco_rel();
                            let p_arq = pasta_workspace.join(
                                disco_rel.replace('/', std::path::MAIN_SEPARATOR_STR),
                            );
                            if fs::symlink_metadata(caminho_longo_disco(&p_arq)).is_ok() {
                                continue;
                            }
                            if supressao.deve_suprimir(workspace_id, disco_rel, None) {
                                resumo.ignorados_eco += 1;
                                continue;
                            }
                            if let Ok(Some(_)) = arquivos::registrar_remocao_local(&conn, disco_rel)
                            {
                                resumo.removidos += 1;
                            }
                        }
                    }
                }
            }
            Err(_) => {}
        }
    }

    Ok(resumo)
}

/// Reconciliação seletiva inicial (startup / `retomar_rede` / nova bancada):
/// varre seletivamente `itens/`, `conversas/` e `aposentados/*.zip` respeitando `.atelierignore`,
/// exclusões embutidas e sem symlinks, refletindo arquivos pré-existentes e remoções locais em
/// `sync_arquivos` sem duplicar `sync_ops` quando já idênticos.
pub fn reconciliar_workspace_inicial(
    pasta_workspace: &Path,
    workspace_id: &str,
    dev: &DeviceLocal,
    supressao: &MapaSupressaoEco,
) -> ResRede<ResumoProcessamentoWatcher> {
    let arq_db = workspace::banco_da(&pasta_workspace.to_string_lossy());
    if !arq_db.exists() || !pasta_workspace.is_dir() {
        return Ok(ResumoProcessamentoWatcher::default());
    }
    let regras = RegrasIgnore::carregar(pasta_workspace);
    let mut candidatos = BTreeSet::new();

    for topo in ["itens", "conversas", "aposentados"] {
        let dir = pasta_workspace.join(topo);
        if fs::symlink_metadata(caminho_longo_disco(&dir))
            .ok()
            .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
        {
            for rel in coletar_arquivos_elegiveis_em(pasta_workspace, &dir, &regras) {
                candidatos.insert(rel);
            }
        }
    }

    // Inclui também arquivos marcados `estado_local = 'local'` que já saíram do disco enquanto offline,
    // usando `caminho_disco_rel()` para nunca emitir tombstone falso em arquivos renomeados por colisão de caixa (M1),
    // e não sobrescreve na varredura inicial arquivos com `conflito_local_pendente` ou `estado_local != 'local'` (C1).
    let conn = db::abrir_conexao_sync(&arq_db, dev)?;
    if let Ok(ativos) = arquivos::listar_ativos_sob_prefixo(&conn, "") {
        for arq in ativos {
            let disco_rel = arq.caminho_disco_rel();
            if arq.conflito_local_pendente || arq.estado_local != "local" {
                candidatos.remove(disco_rel);
                continue;
            }
            if !candidatos.contains(disco_rel)
                && !eh_excluido_embutido(disco_rel)
                && !regras.ignora(disco_rel, false)
            {
                let abs = pasta_workspace.join(
                    disco_rel.replace('/', std::path::MAIN_SEPARATOR_STR),
                );
                if fs::symlink_metadata(caminho_longo_disco(&abs)).is_err() {
                    candidatos.insert(disco_rel.to_string());
                }
            }
        }
    }
    drop(conn);

    if candidatos.is_empty() {
        return Ok(ResumoProcessamentoWatcher::default());
    }
    let lista: Vec<String> = candidatos.into_iter().collect();
    processar_caminhos_workspace(pasta_workspace, workspace_id, dev, &lista, &regras, supressao)
}

// ---------- Gerenciador interno de watches `NonRecursive` ----------

struct EstadoWorkspaceWatch {
    workspace_id: String,
    pasta_canon: PathBuf,
    regras: RegrasIgnore,
    pastas_vigiadas: BTreeSet<PathBuf>,
}

struct GerenciadorNotify {
    watcher: RecommendedWatcher,
    workspaces: HashMap<String, EstadoWorkspaceWatch>,
    /// Contador por diretório físico para evitar `unwatch` indevido se compartilhado.
    refcount_pastas: HashMap<PathBuf, usize>,
}

impl GerenciadorNotify {
    fn novo(tx_eventos: mpsc::UnboundedSender<Event>) -> ResRede<Self> {
        let watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| {
                if let Ok(ev) = res {
                    // Ignora eventos de leitura pura (Access) para nunca acordar o debounce à toa.
                    if !matches!(ev.kind, EventKind::Access(_)) {
                        let _ = tx_eventos.send(ev);
                    }
                }
            },
            NotifyConfig::default(),
        )
        .map_err(|e| ErroRede::Io(format!("falha ao inicializar notify watcher: {e}")))?;

        Ok(Self {
            watcher,
            workspaces: HashMap::new(),
            refcount_pastas: HashMap::new(),
        })
    }

    fn vigiar_dir(&mut self, dir: &Path) {
        let count = self.refcount_pastas.entry(dir.to_path_buf()).or_insert(0);
        if *count == 0 {
            // REGRA DURA: estritamente `RecursiveMode::NonRecursive`!
            match self.watcher.watch(dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    *count = 1;
                }
                Err(e) => {
                    self.refcount_pastas.remove(dir);
                    eprintln!(
                        "[atelier-watcher] aviso: falha ao monitorar '{}' (possível limite de inotify/watches do SO): {e}",
                        dir.display()
                    );
                }
            }
        } else {
            *count += 1;
        }
    }

    fn desvigiardir(&mut self, dir: &Path) {
        let remover = match self.refcount_pastas.get_mut(dir) {
            Some(c) if *c > 1 => {
                *c -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };
        if remover {
            self.refcount_pastas.remove(dir);
            let _ = self.watcher.unwatch(dir);
        }
    }

    /// Aplica uma bancada já preparada fora do lock (M5: sem varredura de disco nem leitura de
    /// `.atelierignore` segurando o mutex). Retorna `(eh_nova, pastas_recem_adicionadas)`.
    fn aplicar_workspace_preparado(
        &mut self,
        workspace_id: &str,
        pasta_canon: PathBuf,
        regras: RegrasIgnore,
        desejadas: BTreeSet<PathBuf>,
    ) -> (bool, Vec<PathBuf>) {
        if let Some(antiga) = self.workspaces.get_mut(workspace_id) {
            let remover: Vec<PathBuf> = antiga
                .pastas_vigiadas
                .difference(&desejadas)
                .cloned()
                .collect();
            let adicionar: Vec<PathBuf> = desejadas
                .difference(&antiga.pastas_vigiadas)
                .cloned()
                .collect();
            antiga.pasta_canon = pasta_canon;
            antiga.regras = regras;
            antiga.pastas_vigiadas = desejadas;
            for d in remover {
                self.desvigiardir(&d);
            }
            for d in &adicionar {
                self.vigiar_dir(d);
            }
            (false, adicionar)
        } else {
            let adicionar: Vec<PathBuf> = desejadas.iter().cloned().collect();
            self.workspaces.insert(
                workspace_id.to_string(),
                EstadoWorkspaceWatch {
                    workspace_id: workspace_id.to_string(),
                    pasta_canon,
                    regras,
                    pastas_vigiadas: desejadas,
                },
            );
            for d in &adicionar {
                self.vigiar_dir(d);
            }
            (true, adicionar)
        }
    }

    fn aplicar_lista_preparada(
        &mut self,
        preparadas: Vec<(WorkspaceVigiada, PathBuf, RegrasIgnore, BTreeSet<PathBuf>)>,
    ) -> Vec<WorkspaceVigiada> {
        let novos_ids: HashSet<String> = preparadas
            .iter()
            .map(|(b, _, _, _)| b.workspace_id.clone())
            .collect();
        let removidas: Vec<String> = self
            .workspaces
            .keys()
            .filter(|id| !novos_ids.contains(*id))
            .cloned()
            .collect();
        for id in removidas {
            if let Some(ant) = self.workspaces.remove(&id) {
                for d in ant.pastas_vigiadas {
                    self.desvigiardir(&d);
                }
            }
        }

        let mut recem_adicionadas = Vec::new();
        for (b, pasta_canon, regras, desejadas) in preparadas {
            let (nova, _) =
                self.aplicar_workspace_preparado(&b.workspace_id, pasta_canon, regras, desejadas);
            if nova {
                recem_adicionadas.push(b);
            }
        }
        recem_adicionadas
    }

    fn sincronizar_lista(&mut self, lista: &[WorkspaceVigiada]) -> Vec<WorkspaceVigiada> {
        let preparadas: Vec<_> = lista
            .iter()
            .map(|b| {
                let pasta_canon = canonicalizar_ou_original(&b.pasta);
                let regras = RegrasIgnore::carregar(&pasta_canon);
                let desejadas = coletar_pastas_elegiveis(&pasta_canon, &regras);
                (b.clone(), pasta_canon, regras, desejadas)
            })
            .collect();
        self.aplicar_lista_preparada(preparadas)
    }

    fn aplicar_subpastas_dinamicas(&mut self, workspace_id: &str, novas: BTreeSet<PathBuf>) {
        let mut para_vigiar = Vec::new();
        if let Some(est) = self.workspaces.get_mut(workspace_id) {
            for d in novas {
                if est.pastas_vigiadas.insert(d.clone()) {
                    para_vigiar.push(d);
                }
            }
        }
        for d in &para_vigiar {
            self.vigiar_dir(d);
        }
    }

    fn remover_watches_lista(&mut self, workspace_id: &str, remover: &[PathBuf]) {
        if let Some(est) = self.workspaces.get_mut(workspace_id) {
            for d in remover {
                est.pastas_vigiadas.remove(d);
            }
        }
        for d in remover {
            self.desvigiardir(d);
        }
    }

    fn snapshot_workspace_para_io(
        &self,
        workspace_id: &str,
    ) -> Option<(PathBuf, RegrasIgnore, BTreeSet<PathBuf>)> {
        self.workspaces
            .get(workspace_id)
            .map(|b| (b.pasta_canon.clone(), b.regras.clone(), b.pastas_vigiadas.clone()))
    }

    fn encontrar_workspace_do_caminho(&self, path: &Path) -> Option<(String, PathBuf, String)> {
        // Escolhe a bancada de caminho mais específico (maior número de bytes) que contém `path`.
        self.workspaces
            .values()
            .filter_map(|est| {
                let rel = caminho_relativo_unix(&est.pasta_canon, path)?;
                Some((
                    est.pasta_canon.as_os_str().len(),
                    est.workspace_id.clone(),
                    est.pasta_canon.clone(),
                    rel,
                ))
            })
            .max_by_key(|(len, _, _, _)| *len)
            .map(|(_, id, canon, rel)| (id, canon, rel))
    }

    fn pastas_vigiadas_de(&self, workspace_id: &str) -> Vec<PathBuf> {
        self.workspaces
            .get(workspace_id)
            .map(|b| b.pastas_vigiadas.iter().cloned().collect())
            .unwrap_or_default()
    }
}

// ---------- Handle assíncrono do Watcher (`WatcherBancadas`) ----------

enum ComandoWatcher {
    AtualizarWorkspaces(Vec<WorkspaceVigiada>),
}

/// Handle leve e cloneável para atualizar a lista de bancadas monitoradas sem travar `RuntimeAtivo`.
#[derive(Clone)]
pub struct ControleWatcher {
    cmd_tx: mpsc::UnboundedSender<ComandoWatcher>,
}

impl ControleWatcher {
    pub fn atualizar_workspaces(&self, workspaces: Vec<WorkspaceVigiada>) {
        let _ = self.cmd_tx.send(ComandoWatcher::AtualizarWorkspaces(workspaces));
    }
}

/// Callback disparado quando o watcher registra mudanças reais em `sync_arquivos` de uma bancada.
pub type AoAlterarWorkspace = Arc<dyn Fn(&str) + Send + Sync + 'static>;

/// Watcher de bancadas em segundo plano com ciclo de vida limpo (`parar()` + `Drop`).
pub struct WatcherWorkspaces {
    parar_tx: watch::Sender<bool>,
    cmd_tx: mpsc::UnboundedSender<ComandoWatcher>,
    gerenciador: Arc<Mutex<Option<GerenciadorNotify>>>,
    tarefa: Option<JoinHandle<()>>,
}

impl WatcherWorkspaces {
    /// Inicia o watcher `NonRecursive` para `bancadas`, executando reconciliação inicial
    /// em `spawn_blocking` e processando eventos futuros em lotes com janela `debounce`.
    pub fn iniciar(
        pasta_atelier: PathBuf,
        workspaces: Vec<WorkspaceVigiada>,
        supressao: Arc<MapaSupressaoEco>,
        debounce: Duration,
        ao_alterar: AoAlterarWorkspace,
    ) -> ResRede<Self> {
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();
        let mut ger = GerenciadorNotify::novo(ev_tx)?;
        ger.sincronizar_lista(&workspaces);

        let gerenciador = Arc::new(Mutex::new(Some(ger)));
        let (parar_tx, mut parar_rx) = watch::channel(false);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ComandoWatcher>();

        let ger_loop = Arc::clone(&gerenciador);
        let workspaces_iniciais = workspaces;

        let tarefa = tokio::spawn(async move {
            // 1. Reconciliação inicial (startup / retomar_rede) fora da thread async.
            if !workspaces_iniciais.is_empty() {
                let pa = pasta_atelier.clone();
                let sup = Arc::clone(&supressao);
                let ao = Arc::clone(&ao_alterar);
                let lista_rec = workspaces_iniciais;
                let _ = tokio::task::spawn_blocking(move || {
                    let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&pa) else {
                        return;
                    };
                    for b in lista_rec {
                        if let Ok(res) =
                            reconciliar_workspace_inicial(&b.pasta, &b.workspace_id, &dev, &sup)
                            && res.houve_mudanca()
                        {
                            ao(&b.workspace_id);
                        }
                    }
                })
                .await;
            }

            // 2. Loop principal de comandos + eventos com debounce coalescido e teto máximo (M4).
            let max_atraso = calcular_max_atraso_debounce(debounce);
            let mut pendentes: BTreeMap<String, BTreeSet<PathBuf>> = BTreeMap::new();
            let mut ignore_sujo: BTreeSet<String> = BTreeSet::new();
            let mut primeiro_evento: Option<tokio::time::Instant> = None;
            let mut prazo_flush: Option<tokio::time::Instant> = None;

            loop {
                if *parar_rx.borrow() {
                    break;
                }

                let mut recebeu_algo = false;

                if let Some(deadline) = prazo_flush {
                    tokio::select! {
                        biased;
                        _ = parar_rx.changed() => {
                            if *parar_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep_until(deadline) => {
                            prazo_flush = None;
                            primeiro_evento = None;
                            let lote_pendentes = std::mem::take(&mut pendentes);
                            let lote_ignore = std::mem::take(&mut ignore_sujo);
                            Self::despachar_lote(
                                &ger_loop,
                                &pasta_atelier,
                                &supressao,
                                &ao_alterar,
                                lote_pendentes,
                                lote_ignore,
                            ).await;
                        }
                        cmd = cmd_rx.recv() => {
                            if let Some(ComandoWatcher::AtualizarWorkspaces(nova_lista)) = cmd {
                                Self::tratar_atualizacao_workspaces(
                                    &ger_loop,
                                    &pasta_atelier,
                                    &supressao,
                                    &ao_alterar,
                                    nova_lista,
                                ).await;
                            }
                        }
                        ev_opt = ev_rx.recv() => {
                            match ev_opt {
                                Some(ev) => {
                                    recebeu_algo = Self::acumular_evento(&ger_loop, ev, &mut pendentes, &mut ignore_sujo);
                                }
                                None => break,
                            }
                        }
                    }
                } else {
                    tokio::select! {
                        _ = parar_rx.changed() => {
                            if *parar_rx.borrow() {
                                break;
                            }
                        }
                        cmd = cmd_rx.recv() => {
                            if let Some(ComandoWatcher::AtualizarWorkspaces(nova_lista)) = cmd {
                                Self::tratar_atualizacao_workspaces(
                                    &ger_loop,
                                    &pasta_atelier,
                                    &supressao,
                                    &ao_alterar,
                                    nova_lista,
                                ).await;
                            }
                        }
                        ev_opt = ev_rx.recv() => {
                            match ev_opt {
                                Some(ev) => {
                                    recebeu_algo = Self::acumular_evento(&ger_loop, ev, &mut pendentes, &mut ignore_sujo);
                                }
                                None => break,
                            }
                        }
                    }
                }

                if recebeu_algo && (!pendentes.is_empty() || !ignore_sujo.is_empty()) {
                    let agora = tokio::time::Instant::now();
                    let inicio = *primeiro_evento.get_or_insert(agora);
                    let teto = inicio + max_atraso;
                    if agora >= teto {
                        prazo_flush = None;
                        primeiro_evento = None;
                        let lote_pendentes = std::mem::take(&mut pendentes);
                        let lote_ignore = std::mem::take(&mut ignore_sujo);
                        Self::despachar_lote(
                            &ger_loop,
                            &pasta_atelier,
                            &supressao,
                            &ao_alterar,
                            lote_pendentes,
                            lote_ignore,
                        )
                        .await;
                    } else {
                        prazo_flush = Some((agora + debounce).min(teto));
                    }
                }
            }

            // Garante liberação do `RecommendedWatcher` ao sair do loop.
            let _ = ger_loop.lock().unwrap_or_else(|e| e.into_inner()).take();
        });

        Ok(Self {
            parar_tx,
            cmd_tx,
            gerenciador,
            tarefa: Some(tarefa),
        })
    }

    fn acumular_evento(
        ger_lock: &Arc<Mutex<Option<GerenciadorNotify>>>,
        ev: Event,
        pendentes: &mut BTreeMap<String, BTreeSet<PathBuf>>,
        ignore_sujo: &mut BTreeSet<String>,
    ) -> bool {
        let guard = ger_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ger) = guard.as_ref() else {
            return false;
        };
        let mut acumulou = false;
        for path in ev.paths {
            let Some((bid, _, rel)) = ger.encontrar_workspace_do_caminho(&path) else {
                continue;
            };
            if rel == ARQUIVO_ATELIERIGNORE {
                ignore_sujo.insert(bid);
                acumulou = true;
                continue;
            }
            if rel.is_empty() || eh_excluido_embutido(&rel) {
                continue;
            }
            pendentes.entry(bid).or_default().insert(path);
            acumulou = true;
        }
        acumulou
    }

    async fn tratar_atualizacao_workspaces(
        ger_lock: &Arc<Mutex<Option<GerenciadorNotify>>>,
        pasta_atelier: &Path,
        supressao: &Arc<MapaSupressaoEco>,
        ao_alterar: &AoAlterarWorkspace,
        nova_lista: Vec<WorkspaceVigiada>,
    ) {
        // M5: Todo I/O de disco (canonicalize, leitura de .atelierignore, varredura de pastas,
        // reconciliação inicial) roda fora da thread async e sem segurar `ger_lock`.
        let ger_bg = Arc::clone(ger_lock);
        let pa = pasta_atelier.to_path_buf();
        let sup = Arc::clone(supressao);
        let ao = Arc::clone(ao_alterar);
        let _ = tokio::task::spawn_blocking(move || {
            let preparadas: Vec<_> = nova_lista
                .into_iter()
                .map(|b| {
                    let pasta_canon = canonicalizar_ou_original(&b.pasta);
                    let regras = RegrasIgnore::carregar(&pasta_canon);
                    let desejadas = coletar_pastas_elegiveis(&pasta_canon, &regras);
                    (b, pasta_canon, regras, desejadas)
                })
                .collect();

            let recem_adicionadas = {
                let mut guard = ger_bg.lock().unwrap_or_else(|e| e.into_inner());
                let Some(ger) = guard.as_mut() else {
                    return;
                };
                ger.aplicar_lista_preparada(preparadas)
            };

            if recem_adicionadas.is_empty() {
                return;
            }
            let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&pa) else {
                return;
            };
            for b in recem_adicionadas {
                if let Ok(res) = reconciliar_workspace_inicial(&b.pasta, &b.workspace_id, &dev, &sup)
                    && res.houve_mudanca()
                {
                    ao(&b.workspace_id);
                }
            }
        })
        .await;
    }

    async fn despachar_lote(
        ger_lock: &Arc<Mutex<Option<GerenciadorNotify>>>,
        pasta_atelier: &Path,
        supressao: &Arc<MapaSupressaoEco>,
        ao_alterar: &AoAlterarWorkspace,
        pendentes: BTreeMap<String, BTreeSet<PathBuf>>,
        ignore_sujo: BTreeSet<String>,
    ) {
        // M5: Todo I/O bloqueante (`.atelierignore`, `symlink_metadata`, varredura de subpastas,
        // coleta de arquivos e hashing/SQLite) roda em `spawn_blocking` e FORA de `ger_lock`!
        let ger_bg = Arc::clone(ger_lock);
        let pa = pasta_atelier.to_path_buf();
        let sup = Arc::clone(supressao);
        let ao = Arc::clone(ao_alterar);
        let _ = tokio::task::spawn_blocking(move || {
            let mut workspaces_envolvidos: BTreeSet<String> = pendentes.keys().cloned().collect();
            workspaces_envolvidos.extend(ignore_sujo.iter().cloned());

            let mut trabalhos: Vec<(String, PathBuf, RegrasIgnore, Vec<String>)> = Vec::new();

            for bid in workspaces_envolvidos {
                let snapshot = {
                    let guard = ger_bg.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .as_ref()
                        .and_then(|ger| ger.snapshot_workspace_para_io(&bid))
                };
                let Some((pasta_canon, mut regras, mut vigiadas_snap)) = snapshot else {
                    continue;
                };

                let mut rels: BTreeSet<String> = BTreeSet::new();

                // M8 + M5: Recarrega `.atelierignore` fora do mutex e aplica unwatch/watch
                // para pastas recém-ignoradas ou recém-liberadas antes de inspecionar `pendentes`.
                if ignore_sujo.contains(&bid) {
                    let novas_regras = RegrasIgnore::carregar(&pasta_canon);
                    let desejadas = coletar_pastas_elegiveis(&pasta_canon, &novas_regras);
                    let recem_adicionadas = {
                        let mut guard = ger_bg.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(ger) = guard.as_mut() else {
                            return;
                        };
                        let (_, add) = ger.aplicar_workspace_preparado(
                            &bid,
                            pasta_canon.clone(),
                            novas_regras.clone(),
                            desejadas.clone(),
                        );
                        add
                    };
                    regras = novas_regras;
                    vigiadas_snap = desejadas;

                    for nova_pasta in recem_adicionadas {
                        for arq in coletar_arquivos_elegiveis_em(&pasta_canon, &nova_pasta, &regras)
                        {
                            rels.insert(arq);
                        }
                    }
                }

                let mut novas_subpastas: BTreeSet<PathBuf> = BTreeSet::new();
                let mut watches_a_remover: Vec<PathBuf> = Vec::new();

                if let Some(caminhos) = pendentes.get(&bid) {
                    for p in caminhos {
                        let meta_opt = fs::symlink_metadata(caminho_longo_disco(p)).ok();
                        match meta_opt {
                            Some(m) if m.file_type().is_symlink() => continue,
                            Some(m) if m.is_dir() => {
                                if let Some(rel) = caminho_relativo_unix(&pasta_canon, p)
                                    && pasta_elegivel_para_watch(&rel, &regras)
                                {
                                    if rel == "aposentados" {
                                        novas_subpastas.insert(p.clone());
                                    } else {
                                        coletar_subpastas_elegiveis_em(
                                            &pasta_canon,
                                            p,
                                            &regras,
                                            &mut novas_subpastas,
                                        );
                                    }
                                    for arq in coletar_arquivos_elegiveis_em(&pasta_canon, p, &regras)
                                    {
                                        rels.insert(arq);
                                    }
                                }
                            }
                            Some(m) if m.is_file() => {
                                if let Some(rel) = caminho_relativo_unix(&pasta_canon, p)
                                    && !regras.ignora(&rel, false)
                                {
                                    rels.insert(rel);
                                }
                            }
                            None => {
                                for w_dir in &vigiadas_snap {
                                    if w_dir.starts_with(p)
                                        && *w_dir != pasta_canon
                                        && fs::symlink_metadata(caminho_longo_disco(w_dir)).is_err()
                                    {
                                        watches_a_remover.push(w_dir.clone());
                                    }
                                }
                                if let Some(rel) = caminho_relativo_unix(&pasta_canon, p) {
                                    rels.insert(rel);
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if !novas_subpastas.is_empty() || !watches_a_remover.is_empty() {
                    let mut guard = ger_bg.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(ger) = guard.as_mut() {
                        if !novas_subpastas.is_empty() {
                            ger.aplicar_subpastas_dinamicas(&bid, novas_subpastas);
                        }
                        if !watches_a_remover.is_empty() {
                            ger.remover_watches_lista(&bid, &watches_a_remover);
                        }
                    }
                }

                if !rels.is_empty() {
                    trabalhos.push((bid, pasta_canon, regras, rels.into_iter().collect()));
                }
            }

            if trabalhos.is_empty() {
                return;
            }

            let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&pa) else {
                return;
            };
            for (bid, pasta, regras, rels) in trabalhos {
                if let Ok(res) =
                    processar_caminhos_workspace(&pasta, &bid, &dev, &rels, &regras, &sup)
                    && res.houve_mudanca()
                {
                    ao(&bid);
                }
            }
        })
        .await;
    }

    /// Retorna um handle cloneável para atualizar a lista de bancadas monitoradas.
    pub fn controle(&self) -> ControleWatcher {
        ControleWatcher {
            cmd_tx: self.cmd_tx.clone(),
        }
    }

    /// Atualiza a lista de bancadas monitoradas em tempo de execução (ex.: nova bancada descoberta).
    pub fn atualizar_workspaces(&self, workspaces: Vec<WorkspaceVigiada>) {
        let _ = self.cmd_tx.send(ComandoWatcher::AtualizarWorkspaces(workspaces));
    }

    /// Retorna os diretórios atualmente monitorados em modo `NonRecursive` para `bancada_id`
    /// (útil para diagnóstico e testes).
    pub fn pastas_vigiadas(&self, workspace_id: &str) -> Vec<PathBuf> {
        self.gerenciador
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|g| g.pastas_vigiadas_de(workspace_id))
            .unwrap_or_default()
    }

    /// Encerra o watcher de forma limpa e aguarda a finalização da task sem vazar threads.
    pub async fn parar(mut self) {
        let _ = self.parar_tx.send(true);
        // Larga o RecommendedWatcher imediatamente para fechar a thread do OS watcher.
        let _ = self
            .gerenciador
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = self.tarefa.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
        }
    }
}

impl Drop for WatcherWorkspaces {
    fn drop(&mut self) {
        let _ = self.parar_tx.send(true);
        let _ = self
            .gerenciador
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = self.tarefa.take() {
            h.abort();
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::sync::log as sync_log;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "atelier-watcher-{prefixo}-{}-{}",
                std::process::id(),
                Uuid::new_v4()
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn preparar_workspace_teste(base: &Path) -> (PathBuf, PathBuf, DeviceLocal, String) {
        let pasta_atelier = base.join("atelier_home");
        let pasta_workspace = base.join("bancada");
        fs::create_dir_all(&pasta_atelier).unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/proj")).unwrap();
        let dev = DeviceLocal::carregar_ou_criar_em(&pasta_atelier).unwrap();
        let conn = db::abrir_conexao_sync(&workspace::banco_da(&pasta_workspace.to_string_lossy()), &dev)
            .unwrap();
        let workspace_id: String = conn
            .query_row(
                "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (pasta_atelier, pasta_workspace, dev, workspace_id)
    }

    #[test]
    fn non_recursive_pula_excluidos_embutidos_symlinks_e_atelierignore() {
        let tmp = PastaTemp::nova("coleta");
        let raiz = tmp.0.join("banc");
        fs::create_dir_all(raiz.join("itens/proj/src")).unwrap();
        fs::create_dir_all(raiz.join("itens/proj/.git/objects")).unwrap();
        fs::create_dir_all(raiz.join("itens/proj/node_modules/pkg")).unwrap();
        fs::create_dir_all(raiz.join("itens/proj/target/debug")).unwrap();
        fs::create_dir_all(raiz.join("itens/proj/build_ignorado/sub")).unwrap();
        fs::create_dir_all(raiz.join("conversas/conv-1/anexos")).unwrap();
        fs::create_dir_all(raiz.join("aposentados/sub_nao_vigiada")).unwrap();
        fs::create_dir_all(raiz.join(".atelier-versoes")).unwrap();
        fs::create_dir_all(raiz.join(".atelier-staging")).unwrap();
        fs::create_dir_all(raiz.join("backups")).unwrap();
        fs::write(raiz.join(".atelierignore"), "build_ignorado/\n*.log\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let fora = tmp.0.join("fora");
            fs::create_dir_all(&fora).unwrap();
            symlink(&fora, raiz.join("itens/proj/link_fora")).unwrap();
        }

        let regras = RegrasIgnore::carregar(&raiz);
        let vigiadas = coletar_pastas_elegiveis(&raiz, &regras);

        assert!(vigiadas.contains(&raiz));
        assert!(vigiadas.contains(&raiz.join("itens")));
        assert!(vigiadas.contains(&raiz.join("itens/proj")));
        assert!(vigiadas.contains(&raiz.join("itens/proj/src")));
        assert!(vigiadas.contains(&raiz.join("conversas")));
        assert!(vigiadas.contains(&raiz.join("conversas/conv-1")));
        assert!(vigiadas.contains(&raiz.join("conversas/conv-1/anexos")));
        assert!(vigiadas.contains(&raiz.join("aposentados")));

        // Nunca vigia subpastas de `aposentados/`, excluídos embutidos, ignorados nem symlinks
        assert!(!vigiadas.contains(&raiz.join("aposentados/sub_nao_vigiada")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/.git")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/.git/objects")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/node_modules")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/target")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/build_ignorado")));
        assert!(!vigiadas.contains(&raiz.join(".atelier-versoes")));
        assert!(!vigiadas.contains(&raiz.join(".atelier-staging")));
        assert!(!vigiadas.contains(&raiz.join("backups")));
        assert!(!vigiadas.contains(&raiz.join("itens/proj/link_fora")));
    }

    #[test]
    fn mapa_supressao_eco_ttl_e_discriminacao_de_hash() {
        let mapa = MapaSupressaoEco::novo(Duration::from_millis(80));
        let sha1 = "a".repeat(64);
        let sha2 = "b".repeat(64);

        mapa.registrar_escrita("b1", "itens/p/nota.md", &sha1);
        assert!(mapa.deve_suprimir("b1", "itens/p/nota.md", Some(&sha1)));
        // Outro hash (edição local subsequente) NÃO deve ser suprimido
        assert!(!mapa.deve_suprimir("b1", "itens/p/nota.md", Some(&sha2)));
        // Remoção não é suprimida por registro de escrita
        assert!(!mapa.deve_suprimir("b1", "itens/p/nota.md", None));

        mapa.registrar_remocao("b1", "itens/p/apagado.md");
        assert!(mapa.deve_suprimir("b1", "itens/p/apagado.md", None));
        assert!(!mapa.deve_suprimir("b1", "itens/p/apagado.md", Some(&sha1)));

        // Expira após TTL
        std::thread::sleep(Duration::from_millis(110));
        assert!(!mapa.deve_suprimir("b1", "itens/p/nota.md", Some(&sha1)));
        assert!(!mapa.deve_suprimir("b1", "itens/p/apagado.md", None));
    }

    #[test]
    fn reconciliacao_inicial_nao_duplica_sync_ops_e_respeita_ignore() {
        let tmp = PastaTemp::nova("reconcilia");
        let (pasta_atelier, pasta_workspace, dev, workspace_id) = preparar_workspace_teste(&tmp.0);
        let _ = pasta_atelier;
        fs::write(pasta_workspace.join(".atelierignore"), "*.ignorado\n").unwrap();
        fs::write(pasta_workspace.join("itens/proj/ok.md"), b"conteudo 1").unwrap();
        fs::write(pasta_workspace.join("itens/proj/pular.ignorado"), b"nao sincroniza").unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/proj/.git")).unwrap();
        fs::write(pasta_workspace.join("itens/proj/.git/HEAD"), b"ref: master").unwrap();
        fs::create_dir_all(pasta_workspace.join("aposentados")).unwrap();
        fs::write(pasta_workspace.join("aposentados/velho.zip"), b"PK\x03\x04").unwrap();

        let sup = MapaSupressaoEco::default();
        let r1 = reconciliar_workspace_inicial(&pasta_workspace, &workspace_id, &dev, &sup).unwrap();
        assert_eq!(r1.registrados, 2, "esperava ok.md e velho.zip: {r1:?}");

        let conn = db::abrir_conexao_sync(&workspace::banco_da(&pasta_workspace.to_string_lossy()), &dev)
            .unwrap();
        let ops_1 = sync_log::ler_ops_desde(&conn, 0, 50).unwrap();
        assert_eq!(ops_1.len(), 2);

        // Segunda rodada com disco idêntico NÃO pode emitir novos sync_ops!
        let r2 = reconciliar_workspace_inicial(&pasta_workspace, &workspace_id, &dev, &sup).unwrap();
        assert_eq!(r2.registrados, 0);
        assert_eq!(r2.removidos, 0);
        assert_eq!(r2.sem_alteracao, 2);
        let ops_2 = sync_log::ler_ops_desde(&conn, 0, 50).unwrap();
        assert_eq!(ops_2.len(), 2, "não pode duplicar sync_ops quando arquivo é idêntico");
    }

    #[tokio::test]
    async fn watcher_detecta_escrita_subpasta_dinamica_ignore_supressao_eco_e_shutdown_limpo() {
        let tmp = PastaTemp::nova("e2e");
        let (pasta_atelier, pasta_workspace, dev, workspace_id) = preparar_workspace_teste(&tmp.0);
        fs::write(pasta_workspace.join(".atelierignore"), "bloqueado/\n*.skip\n").unwrap();
        fs::create_dir_all(pasta_workspace.join("itens/proj/bloqueado")).unwrap();

        let sup = Arc::new(MapaSupressaoEco::novo(Duration::from_secs(3)));
        let notificacoes = Arc::new(AtomicUsize::new(0));
        let notif_cb = Arc::clone(&notificacoes);

        let w = WatcherWorkspaces::iniciar(
            pasta_atelier.clone(),
            vec![WorkspaceVigiada {
                workspace_id: workspace_id.clone(),
                pasta: pasta_workspace.clone(),
            }],
            Arc::clone(&sup),
            Duration::from_millis(120),
            Arc::new(move |_| {
                notif_cb.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();

        // Confirma que `bloqueado/` não entrou nos watches NonRecursive
        let vigiadas_ini = w.pastas_vigiadas(&workspace_id);
        let canon = canonicalizar_ou_original(&pasta_workspace);
        assert!(!vigiadas_ini.contains(&canon.join("itens/proj/bloqueado")));

        // 1. Escrita suprimida por eco NÃO emite sync_ops!
        let dados_eco = b"baixado da rede remota";
        let arq_eco = pasta_workspace.join("itens/proj/remoto_eco.md");
        let mut sha = sha2::Sha256::new();
        use sha2::Digest;
        sha.update(dados_eco);
        let sha_eco = format!("{:x}", sha.finalize());
        sup.registrar_escrita(&workspace_id, "itens/proj/remoto_eco.md", &sha_eco);
        fs::write(&arq_eco, dados_eco).unwrap();

        // 2. Arquivo ignorado (.skip) também não entra
        fs::write(pasta_workspace.join("itens/proj/lixo.skip"), b"ignorar").unwrap();

        // 3. Escrita real + rajada (debounce deve coalescer em um único sync_op para o conteúdo final)
        let arq_real = pasta_workspace.join("itens/proj/real.md");
        fs::write(&arq_real, b"rascunho 1").unwrap();
        fs::write(&arq_real, b"rascunho 2").unwrap();
        fs::write(&arq_real, b"versao final coalescida").unwrap();

        // 4. Nova subpasta elegível criada dinamicamente + arquivo dentro dela
        let sub_din = pasta_workspace.join("itens/proj/nova_sub/neta");
        fs::create_dir_all(&sub_din).unwrap();
        fs::write(sub_din.join("dentro.md"), b"ola subpasta").unwrap();

        // Aguarda janela de debounce + processamento em spawn_blocking
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let conn =
                db::abrir_conexao_sync(&workspace::banco_da(&pasta_workspace.to_string_lossy()), &dev)
                    .unwrap();
            let tem_real = arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/real.md")
                .unwrap()
                .is_some();
            let tem_sub =
                arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/nova_sub/neta/dentro.md")
                    .unwrap()
                    .is_some();
            if tem_real && tem_sub {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watcher não registrou real.md e nova_sub/neta/dentro.md dentro de 5s"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let conn =
            db::abrir_conexao_sync(&workspace::banco_da(&pasta_workspace.to_string_lossy()), &dev)
                .unwrap();
        assert!(
            arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/remoto_eco.md")
                .unwrap()
                .is_none(),
            "evento suprimido por eco não pode gerar entrada em sync_arquivos"
        );
        assert!(
            arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/lixo.skip")
                .unwrap()
                .is_none(),
            "arquivo casando .atelierignore não pode entrar em sync_arquivos"
        );
        assert!(notificacoes.load(Ordering::SeqCst) >= 1);

        // 5. Atualiza `.atelierignore` removendo `bloqueado/` e cria arquivo lá dentro
        fs::write(pasta_workspace.join(".atelierignore"), "*.skip\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        fs::write(
            pasta_workspace.join("itens/proj/bloqueado/agora_liberado.md"),
            b"agora entra",
        )
        .unwrap();

        let deadline2 = Instant::now() + Duration::from_secs(5);
        loop {
            let tem_lib = arquivos::buscar_ativo_por_caminho(
                &conn,
                "itens/proj/bloqueado/agora_liberado.md",
            )
            .unwrap()
            .is_some();
            if tem_lib {
                break;
            }
            assert!(
                Instant::now() < deadline2,
                "recarregar .atelierignore não liberou bloqueado/agora_liberado.md"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // 6. Remoção real emite tombstone
        fs::remove_file(&arq_real).unwrap();
        let deadline3 = Instant::now() + Duration::from_secs(5);
        loop {
            if arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/real.md")
                .unwrap()
                .is_none()
            {
                break;
            }
            assert!(
                Instant::now() < deadline3,
                "remoção de real.md não gerou tombstone em 5s"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // 7. Shutdown limpo
        w.parar().await;
    }

    #[tokio::test]
    async fn watcher_teto_maximo_debounce_m4_e_unwatch_ignore_m8() {
        let tmp = PastaTemp::nova("m4-m8");
        let (pasta_atelier, pasta_workspace, dev, workspace_id) = preparar_workspace_teste(&tmp.0);
        fs::create_dir_all(pasta_workspace.join("itens/proj/pasta_nova")).unwrap();

        let sup = Arc::new(MapaSupressaoEco::novo(Duration::from_secs(3)));
        let notificacoes = Arc::new(AtomicUsize::new(0));
        let notif_cb = Arc::clone(&notificacoes);

        // Debounce de 120ms → teto máximo de 600ms (120 * 5).
        let w = WatcherWorkspaces::iniciar(
            pasta_atelier.clone(),
            vec![WorkspaceVigiada {
                workspace_id: workspace_id.clone(),
                pasta: pasta_workspace.clone(),
            }],
            Arc::clone(&sup),
            Duration::from_millis(120),
            Arc::new(move |_| {
                notif_cb.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();

        // M4: Escreve continuamente em um arquivo a cada 40ms (< debounce 120ms) por ~1.2s;
        // sem teto máximo, nenhum flush ocorreria antes de parar. Com teto máximo, o watcher
        // DEVE disparar pelo menos 1 flush ENQUANTO o fluxo contínuo ainda está escrevendo!
        let arq_fluxo = pasta_workspace.join("itens/proj/continuo.txt");
        let mut flush_durante_fluxo = false;
        for i in 0..30 {
            fs::write(&arq_fluxo, format!("linha-{i}")).unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            if notificacoes.load(Ordering::SeqCst) > 0 {
                flush_durante_fluxo = true;
                break;
            }
        }
        assert!(
            flush_durante_fluxo,
            "M4: watcher deveria disparar flush ao atingir teto máximo mesmo sob escrita contínua"
        );

        // M8: Adiciona `pasta_nova/` ao `.atelierignore` → deve fazer unwatch e não gerar ops!
        let canon = canonicalizar_ou_original(&pasta_workspace);
        assert!(
            w.pastas_vigiadas(&workspace_id)
                .contains(&canon.join("itens/proj/pasta_nova")),
            "pasta_nova deveria estar vigiada antes do .atelierignore"
        );
        fs::write(pasta_workspace.join(".atelierignore"), "pasta_nova/\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if !w
                .pastas_vigiadas(&workspace_id)
                .contains(&canon.join("itens/proj/pasta_nova"))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "M8: pasta_nova deveria receber unwatch após entrar no .atelierignore"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // Escrita na pasta recém-ignorada NÃO deve gerar sync_arquivos
        fs::write(
            pasta_workspace.join("itens/proj/pasta_nova/proibido.md"),
            b"nao entra",
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(350)).await;
        let conn =
            db::abrir_conexao_sync(&workspace::banco_da(&pasta_workspace.to_string_lossy()), &dev)
                .unwrap();
        assert!(
            arquivos::buscar_ativo_por_caminho(&conn, "itens/proj/pasta_nova/proibido.md")
                .unwrap()
                .is_none(),
            "M8: arquivo em pasta recém-ignorada não pode gerar entrada em sync_arquivos"
        );

        w.parar().await;
    }

    #[tokio::test]
    async fn c1_runtime_watcher_respeita_conflito_local_pendente_e_preserva_edicao_ao_finalizar() {
        use crate::rede::carga::{finalizar_arquivo_staging, gravar_chunk_staging};
        use crate::sync::arquivos::calcular_manifesto_disco;
        use crate::sync::log as sync_log;

        let tmp = PastaTemp::nova("c1-runtime");
        let (pasta_atelier, pasta_workspace, dev, workspace_id) = preparar_workspace_teste(&tmp.0);
        fs::create_dir_all(pasta_workspace.join("itens/proj")).unwrap();

        let rel = "itens/proj/nota_conflito.md";
        let arq_disco = pasta_workspace.join(rel);
        fs::write(&arq_disco, b"v0-base-sincronizada").unwrap();

        let arq_db = workspace::banco_da(&pasta_workspace.to_string_lossy());
        let conn = db::abrir_conexao_sync(&arq_db, &dev).unwrap();
        let reg0 = arquivos::registrar_arquivo_local(&conn, &pasta_workspace, rel).unwrap();
        arquivos::atualizar_pos_finalizacao_local(
            &conn,
            &reg0.arquivo_uuid,
            reg0.chunks.len() as u32,
            &reg0.sha256_total,
            None,
        )
        .unwrap();

        // Monta manifesto da versão remota concorrente (em arquivo temporário fora da bancada)
        let dados_remotos = b"versao-remota-vencedora-nao-pode-sumir";
        let tmp_rem = tmp.0.join("remoto.bin");
        fs::write(&tmp_rem, dados_remotos).unwrap();
        let man_rem = calcular_manifesto_disco(&tmp_rem).unwrap();
        let chunks_rem_json = serde_json::to_string(&man_rem.chunks).unwrap();

        // 1. Aplicador marca `conflito_local_pendente = 1` e `estado_local = 'remoto'`
        //    enquanto o arquivo editado localmente está no disco aguardando download remoto.
        fs::write(&arq_disco, b"v1-edicao-local-concorrente").unwrap();
        conn.execute(
            "UPDATE sync_arquivos \
             SET tamanho_bytes = ?1, sha256_total = ?2, chunks_json = ?3, \
                 hlc = '0000000009999-0000-dev-remoto', device_id = 'dev-remoto', \
                 estado_local = 'remoto', staging_baixados = 0, conflito_local_pendente = 1 \
             WHERE arquivo_uuid = ?4",
            rusqlite::params![
                man_rem.tamanho_bytes as i64,
                man_rem.sha256_total,
                chunks_rem_json,
                reg0.arquivo_uuid,
            ],
        )
        .unwrap();
        let ops_antes = sync_log::ler_ops_desde(&conn, 0, 100).unwrap().len();
        drop(conn);

        // 2. Inicia watcher ativo e o usuário salva uma NOVA edição no disco antes de o download terminar
        let sup = Arc::new(MapaSupressaoEco::novo(Duration::from_secs(3)));
        let notificacoes = Arc::new(AtomicUsize::new(0));
        let notif_cb = Arc::clone(&notificacoes);
        let w = WatcherWorkspaces::iniciar(
            pasta_atelier.clone(),
            vec![WorkspaceVigiada {
                workspace_id: workspace_id.clone(),
                pasta: pasta_workspace.clone(),
            }],
            Arc::clone(&sup),
            Duration::from_millis(80),
            Arc::new(move |_| {
                notif_cb.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();

        let edicao_final_usuario = b"v2-ultima-edicao-do-usuario-antes-do-download";
        fs::write(&arq_disco, edicao_final_usuario).unwrap();
        tokio::time::sleep(Duration::from_millis(350)).await;

        // Também testa chamada direta a `processar_caminhos_bancada` para determinismo total
        let regras = RegrasIgnore::carregar(&pasta_workspace);
        let res_proc = processar_caminhos_workspace(
            &pasta_workspace,
            &workspace_id,
            &dev,
            &[rel.to_string()],
            &regras,
            &sup,
        )
        .unwrap();
        assert_eq!(res_proc.registrados, 0);

        w.parar().await;

        // 3. Verifica que o watcher NÃO emitiu sync_ops nem zerou `conflito_local_pendente`
        let conn = db::abrir_conexao_sync(&arq_db, &dev).unwrap();
        let ops_depois = sync_log::ler_ops_desde(&conn, 0, 100).unwrap().len();
        assert_eq!(
            ops_depois, ops_antes,
            "C1-runtime: watcher não pode emitir sync_ops enquanto conflito_local_pendente/remoto estiver ativo"
        );
        let reg_mid = arquivos::buscar_por_uuid(&conn, &reg0.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert!(reg_mid.conflito_local_pendente);
        assert_eq!(reg_mid.estado_local, "remoto");
        assert_eq!(reg_mid.sha256_total, man_rem.sha256_total);
        assert_eq!(fs::read(&arq_disco).unwrap(), edicao_final_usuario);

        // 4. Download remoto termina e finaliza staging → nova edição do usuário é preservada em
        //    `.atelier-versoes/` e versão remota ocupa o caminho principal!
        gravar_chunk_staging(
            &pasta_atelier,
            &workspace_id,
            &reg0.arquivo_uuid,
            rel,
            &man_rem.sha256_total,
            man_rem.tamanho_bytes,
            1,
            0,
            dados_remotos,
        )
        .unwrap();
        let fin = finalizar_arquivo_staging(
            &pasta_atelier,
            &pasta_workspace,
            &conn,
            &workspace_id,
            &reg0.arquivo_uuid,
            &dev.device_id,
        )
        .unwrap();
        assert!(
            fin.conflito_salvo,
            "C1-runtime: finalização deve preservar última edição do usuário em .atelier-versoes/"
        );
        let backup = fin
            .backup_versao
            .expect("backup_versao deve apontar para o arquivo preservado");
        assert_eq!(
            fs::read(&backup).unwrap(),
            edicao_final_usuario,
            "backup em .atelier-versoes/ deve conter a última edição do usuário (v2)"
        );
        assert_eq!(
            fs::read(&arq_disco).unwrap(),
            dados_remotos,
            "caminho principal deve conter a versão remota"
        );
        let reg_fim = arquivos::buscar_por_uuid(&conn, &reg0.arquivo_uuid)
            .unwrap()
            .unwrap();
        assert_eq!(reg_fim.estado_local, "local");
        assert!(!reg_fim.conflito_local_pendente);
    }
}
