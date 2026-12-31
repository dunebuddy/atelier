//! Workspaces: cada workspace é uma pasta com tudo dentro (o banco `atelier.db` e as pastas dos itens em `itens/`).
//! Uma por cliente ou contexto, como o vault do Obsidian.
//!
//! Fora delas só existe a pasta do atelier na home (`~/atelier`, ou `ATELIER_HOME`), com o `config.toml`
//! (preferências e lista de workspaces) e, por padrão, os workspaces novos em `~/atelier/workspaces/` (desde a v0.8.0;
//! os criados antes continuam em `~/atelier/bancadas/` e abrem pelo caminho do `config.toml`). Vale para Windows e Linux.

use crate::db::{Erro, Res};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const ARQUIVO_BANCO: &str = "atelier.db";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Workspace {
    pub nome: String,
    pub caminho: String,
}

// Tudo o que roda sozinho vem DESLIGADO: o Paulo liga nas Configurações se quiser.

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Backup {
    #[serde(default)]
    pub ativo: bool,
    /// de quantas em quantas horas
    #[serde(default = "vinte_e_quatro")]
    pub intervalo_horas: u32,
    /// quantas cópias guardar (as mais antigas saem)
    #[serde(default = "quatorze")]
    pub manter: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Captura {
    #[serde(default)]
    pub ativo: bool,
    /// atalho do sistema, no formato do Tauri ("CommandOrControl+Alt+Space")
    #[serde(default = "atalho_padrao")]
    pub atalho: String,
    /// fechar a janela esconde na bandeja (vale com ou sem a captura; pedido do Paulo, ligado de início)
    #[serde(default = "verdadeiro")]
    pub bandeja: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LixeiraAuto {
    #[serde(default)]
    pub ativo: bool,
    /// apaga de vez o que está na lixeira há mais de N dias
    #[serde(default = "trinta")]
    pub dias: u32,
}

/// Editor de arquivos do explorador. auto_salvar: "desligado" | "atraso" | "foco" (como o files.autoSave do VS Code).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EditorArquivos {
    #[serde(default = "desligado")]
    pub auto_salvar: String,
    #[serde(default = "mil")]
    pub atraso_ms: u32,
}

fn desligado() -> String {
    "desligado".into()
}

fn mil() -> u32 {
    1000
}

impl Default for EditorArquivos {
    fn default() -> Self {
        EditorArquivos { auto_salvar: desligado(), atraso_ms: 1000 }
    }
}

/// Como um agente de linha de comando é usado (Configurações → Integrações). Tudo desligado até o Paulo ligar.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct UsoAgente {
    /// aparece no botão de terminal
    #[serde(default)]
    pub terminal: bool,
    /// pode ser chamado sem terminal (o atelier passa o pedido e recebe a resposta)
    #[serde(default)]
    pub executor: bool,
    /// aparece no `/prompt` do editor
    #[serde(default)]
    pub prompt: bool,
    /// recebe os comandos do app (botão e atalho na barra de título): mexe em tudo pelo MCP
    #[serde(default)]
    pub comando: bool,
    /// argumentos do modo não interativo, se mudados (`{prompt}` vira o pedido)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Preferencias {
    #[serde(default = "tema_padrao")]
    pub tema: String,
    #[serde(default = "idioma_padrao")]
    pub idioma: String,
    /// tamanho da letra em % (100 = normal)
    #[serde(default = "cem")]
    pub zoom: u32,
    /// o painel com que nasce o workspace novo (Configurações → Painel padrão): o modelo em JSON (o TOML não guarda
    /// nulos, e o modelo é da tela); vazio = sem padrão, o workspace nasce só com o documento
    #[serde(default)]
    pub painel_padrao: String,
    /// o agente com que nasce a conversa nova (Configurações → Conversa): "claude", "codex" ou "antigravity"
    #[serde(default = "agente_conversa_padrao")]
    pub conversa_agente: String,
    #[serde(default)]
    pub backup: Backup,
    #[serde(default)]
    pub captura: Captura,
    #[serde(default)]
    pub lixeira: LixeiraAuto,
    #[serde(default)]
    pub editor: EditorArquivos,
    /// procura versão nova ao abrir (pedido do Paulo: "tem versão nova, quer instalar?")
    #[serde(default)]
    pub atualizacao: Atualizacao,
    /// como a janela se comporta no sistema (Configurações → Geral)
    #[serde(default)]
    pub janela: Janela,
    #[serde(default)]
    pub orquestrador: Orquestrador,
    /// Code Mode no MCP `atelier` (Configurações → Agentes): `api_doc` + `executar` (sandbox QuickJS) no lugar das 41
    /// ferramentas; `false` volta ao modo clássico em sessões novas. Vira a env `ATELIER_MCP_MODO` ("code"/"classico")
    #[serde(default = "verdadeiro")]
    pub mcp_code_mode: bool,
    /// quanto demora cada etapa e quanta memória e CPU o app usa, só neste computador (Configurações → Desempenho)
    #[serde(default)]
    pub telemetria: Telemetria,
    /// atalhos de teclado mudados pelo Paulo: id → combinação ("Ctrl+Alt+R"); vazio = o padrão
    #[serde(default)]
    pub atalhos: std::collections::BTreeMap<String, String>,
    /// por id da integração ("claude-code", "codex"...)
    #[serde(default)]
    pub agentes: std::collections::BTreeMap<String, UsoAgente>,
    #[serde(default)]
    pub graficos: Graficos,
    /// Rede Pessoal (Configurações → Rede): nasce sempre desligada (zero porta/socket)
    #[serde(default)]
    pub rede: ConfigRede,
}

/// Configuração da Rede Pessoal do Atelier (`[preferencias.rede]`).
/// Nasce sempre `"desligada"`: zero porta TCP, zero socket UDP e zero tarefa de rede.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConfigRede {
    /// `"desligada" | "ativa" | "pausada"`
    #[serde(default = "rede_desligada")]
    pub estado: String,
    /// porta TCP/UDP usada quando a rede está ativa (padrão 7478)
    #[serde(default = "porta_rede_padrao")]
    pub porta: u16,
    /// interfaces explícitas de escuta (vazio = nenhuma escuta cega em 0.0.0.0)
    #[serde(default)]
    pub interfaces: Vec<String>,
    /// acelerador oportunista por UDP multicast cego na LAN (só ativo quando `estado == "ativa"`)
    #[serde(default = "verdadeiro")]
    pub descoberta_lan: bool,
    /// kill-switch local que bloqueia imediatamente qualquer controle remoto (§6.3)
    #[serde(default)]
    pub controle_remoto_bloqueado: bool,
    /// endereços manuais ou aprendidos indexados por `device_id`
    #[serde(default)]
    pub enderecos_pares: std::collections::BTreeMap<String, Vec<String>>,
    /// Selective Sync local: lista explícita de IDs de workspaces habilitados nesta máquina.
    /// `None` = modo legado/compatibilidade (sincroniza todos do catálogo, exceto `workspaces_ocultos`).
    /// Estritamente local — nunca sincronizado via preferências globais.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "bancadas_sincronizadas", alias = "workspaces_sincronizados")]
    pub workspaces_sincronizados: Option<Vec<String>>,
    /// Workspaces marcados como privados/ocultos nesta máquina: nunca são publicados nem sincronizados.
    /// Estritamente local — nunca sincronizado via preferências globais.
    #[serde(default)]
    #[serde(rename = "bancadas_ocultas", alias = "workspaces_ocultos")]
    pub workspaces_ocultos: Vec<String>,
}

fn rede_desligada() -> String {
    "desligada".into()
}

fn porta_rede_padrao() -> u16 {
    7478
}

impl Default for ConfigRede {
    fn default() -> Self {
        ConfigRede {
            estado: rede_desligada(),
            porta: porta_rede_padrao(),
            interfaces: Vec::new(),
            descoberta_lan: true,
            controle_remoto_bloqueado: false,
            enderecos_pares: std::collections::BTreeMap::new(),
            workspaces_sincronizados: None,
            workspaces_ocultos: Vec::new(),
        }
    }
}

/// As cores dos gráficos da conversa (Configurações → Aparência): os ids de `graficos/esquemas.ts`; vazio = o padrão.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Graficos {
    #[serde(default)]
    pub categorias: String,
    #[serde(default)]
    pub escala: String,
}

/// A coleta de desempenho (core/src/telemetria): vem ligada.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Telemetria {
    #[serde(default = "verdadeiro")]
    pub ativa: bool,
    /// quantos dias guardar
    #[serde(default = "trinta")]
    pub dias: u32,
    /// teto de disco: passando, saem os dias mais velhos
    #[serde(default = "duzentos")]
    pub max_mb: u32,
}

impl Default for Telemetria {
    fn default() -> Self {
        Telemetria { ativa: true, dias: 30, max_mb: 200 }
    }
}

fn duzentos() -> u32 {
    200
}

/// De onde o modo Orquestrar da conversa escolhe os modelos (Configurações → Orquestrador).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Orquestrador {
    /// "mix": os `liberados`, de qualquer provedor; qualquer outra coisa: só os do provedor da conversa
    #[serde(default)]
    pub escolhe: String,
    /// a conversa nova já nasce no modo Orquestrar
    #[serde(default)]
    pub ligado: bool,
    /// "provedor/modelo"; None: os que vêm marcados de fábrica
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liberados: Option<Vec<String>>,
    /// "provedor/capacidade" que a pessoa não quer que o provedor faça (só no "mix")
    #[serde(default)]
    pub vetados: Vec<String>,
    /// só as diretivas que a pessoa mudou: "provedor/modelo" → texto
    #[serde(default)]
    pub diretivas: std::collections::BTreeMap<String, String>,
    /// quantas tarefas de cada conversa rodam ao mesmo tempo, de 1 a 10; None: 3
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub juntas: Option<u32>,
    /// quantas tarefas despachadas rodam em todo o atelier, de 1 a 20; None: 6
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub juntas_global: Option<u32>,
    /// protege o orquestrador bloqueando comandos demorados (builds, testes, watch, sleep longo); None: true
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guarda_comandos: Option<bool>,
    /// "agressivo" (padrão): worktrees isolados e vagas cheias; "normal": só leituras, revisões e pastas separadas
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paralelizacao: Option<String>,
}

impl Orquestrador {
    /// Sempre "agressivo" ou "normal"; ausente ou desconhecido vira "agressivo".
    pub fn paralelizacao(&self) -> &'static str {
        match self.paralelizacao.as_deref().map(|v| v.trim().to_lowercase()) {
            Some(v) if v == "normal" => "normal",
            _ => "agressivo",
        }
    }

    pub fn juntas(&self) -> usize {
        self.juntas.unwrap_or(3).clamp(1, 10) as usize
    }

    pub fn juntas_global(&self) -> usize {
        self.juntas_global.unwrap_or(6).clamp(1, 20) as usize
    }

    pub fn guarda_comandos(&self) -> bool {
        self.guarda_comandos.unwrap_or(true)
    }
}

/// Janela e sistema. Fechar (×) para a bandeja continua em `captura.bandeja` (onde sempre esteve).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Janela {
    /// minimizar esconde na bandeja (some da barra de tarefas)
    #[serde(default)]
    pub minimizar_bandeja: bool,
    /// abrir o atelier quando a sessão do sistema começa
    #[serde(default)]
    pub iniciar_com_sistema: bool,
    /// ao iniciar com o sistema, já vai direto para a bandeja
    #[serde(default)]
    pub iniciar_escondido: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Atualizacao {
    /// ao abrir o app, pergunta ao GitHub se tem versão nova e avisa (não instala sem perguntar)
    #[serde(default = "verdadeiro")]
    pub avisar: bool,
}

impl Default for Atualizacao {
    fn default() -> Self {
        Atualizacao { avisar: true }
    }
}

fn tema_padrao() -> String {
    "nord".into()
}

fn agente_conversa_padrao() -> String {
    "claude".into()
}

fn idioma_padrao() -> String {
    "pt-BR".into()
}

fn atalho_padrao() -> String {
    "CommandOrControl+Alt+Space".into()
}

fn vinte_e_quatro() -> u32 {
    24
}

fn quatorze() -> u32 {
    14
}

fn trinta() -> u32 {
    30
}

fn cem() -> u32 {
    100
}

fn verdadeiro() -> bool {
    true
}

impl Default for Backup {
    fn default() -> Self {
        Backup { ativo: false, intervalo_horas: 24, manter: 14 }
    }
}

impl Default for Captura {
    fn default() -> Self {
        Captura { ativo: false, atalho: atalho_padrao(), bandeja: true }
    }
}

impl Default for LixeiraAuto {
    fn default() -> Self {
        LixeiraAuto { ativo: false, dias: 30 }
    }
}

impl Default for Preferencias {
    fn default() -> Self {
        Preferencias {
            tema: tema_padrao(),
            idioma: idioma_padrao(),
            zoom: 100,
            painel_padrao: String::new(),
            conversa_agente: agente_conversa_padrao(),
            backup: Backup::default(),
            captura: Captura::default(),
            lixeira: LixeiraAuto::default(),
            editor: EditorArquivos::default(),
            atualizacao: Atualizacao::default(),
            janela: Janela::default(),
            telemetria: Default::default(),
            orquestrador: Orquestrador::default(),
            mcp_code_mode: true,
            atalhos: Default::default(),
            agentes: Default::default(),
            graficos: Default::default(),
            rede: ConfigRede::default(),
        }
    }
}

impl Preferencias {
    /// O valor da env `ATELIER_MCP_MODO` que o `atelier-mcp` lê: "code" (padrão) ou "classico".
    pub fn modo_mcp(&self) -> &'static str {
        if self.mcp_code_mode { "code" } else { "classico" }
    }
}

/// Configurações estritamente locais desta máquina (`[local]` no `config.toml`).
/// Nunca sincronizam com outros dispositivos.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConfigLocal {
    #[serde(default)]
    pub mapeamento_cwd: std::collections::BTreeMap<String, String>,
    /// UUIDs de conversas nas quais o dono habilitou explicitamente interação remota pelo Companion
    /// (envio de mensagens / aprovação de permissões). Estritamente local e nunca sincronizado.
    #[serde(default)]
    pub conversas_companion_permitidas: std::collections::BTreeSet<String>,
    /// Companions (`device_id`) restringidos localmente a modo somente leitura (não enviam texto nem aprovam
    /// permissões). Ausente da lista = liberado por padrão em todos os workspaces autorizados ao celular.
    /// Estritamente local: nunca entra no sync P1.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub companions_somente_leitura: std::collections::BTreeSet<String>,
    /// O canal de atualização desta instalação (`release` = Estável, `rc` = Release Candidate; catálogo em
    /// [`crate::atualizacao`], que aceita canais futuros). Cada PC escolhe o seu: estritamente local, nunca entra no sync P1
    /// nem em `CHAVES_PREFERENCIAS_GLOBAIS`. `config.toml` sem o campo continua valendo (`release`); o apelido antigo
    /// `estavel` e qualquer canal desconhecido viram `release` ao ler; no Estável o campo nem é gravado.
    #[serde(
        default = "crate::atualizacao::canal_padrao",
        deserialize_with = "crate::atualizacao::deserializar_canal",
        skip_serializing_if = "canal_atualizacao_e_padrao"
    )]
    pub canal_atualizacao: String,
}

fn canal_atualizacao_e_padrao(c: &String) -> bool {
    c == crate::atualizacao::CANAL_PADRAO
}

impl Default for ConfigLocal {
    fn default() -> Self {
        ConfigLocal {
            mapeamento_cwd: Default::default(),
            conversas_companion_permitidas: Default::default(),
            companions_somente_leitura: Default::default(),
            canal_atualizacao: crate::atualizacao::canal_padrao(),
        }
    }
}

// a ordem dos campos importa para o TOML: valores simples antes das tabelas
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
pub struct Config {
    #[serde(default)]
    pub ativa: Option<String>,
    #[serde(default)]
    pub preferencias: Preferencias,
    #[serde(default)]
    pub local: ConfigLocal,
    #[serde(default)]
    #[serde(rename = "bancadas", alias = "workspaces")]
    pub workspaces: Vec<Workspace>,
}

/// `~/atelier` (ou `ATELIER_HOME`, para testes).
pub fn pasta_atelier() -> PathBuf {
    if let Ok(p) = std::env::var("ATELIER_HOME") {
        return p.into();
    }
    dirs::home_dir().unwrap_or_else(|| ".".into()).join("atelier")
}

pub fn arquivo_config() -> PathBuf {
    pasta_atelier().join("config.toml")
}

/// Algo que o agente não soube fazer pelo atelier (para virar recurso): acrescenta em
/// `~/atelier/pedidos-ao-atelier.md`, com data e quem pediu. Devolve o caminho do arquivo.
pub fn anotar_pedido(pedido: &str, motivo: &str, agente: &str) -> Res<String> {
    use std::io::Write;
    if pedido.trim().is_empty() {
        return Err(Erro::Invalido("pedido vazio".into()));
    }
    let arq = pasta_atelier().join("pedidos-ao-atelier.md");
    let novo = !arq.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&arq)
        .map_err(|e| Erro::Invalido(format!("não abri {arq:?}: {e}")))?;
    // um pedido por linha, para a lista da tela ler de volta
    let uma_linha = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let (pedido, motivo) = (uma_linha(pedido), uma_linha(motivo));
    let cab = if novo { "# Pedidos ao atelier\n\nO que os agentes não conseguiram fazer pelo app (vira lista de recursos a implementar).\n\n" } else { "" };
    let linha = format!("{cab}- [ ] {} · {agente}: {}{}\n", &crate::db::agora()[..16], pedido, if motivo.is_empty() { String::new() } else { format!(" — {motivo}") });
    f.write_all(linha.as_bytes()).map_err(|e| Erro::Invalido(e.to_string()))?;
    Ok(arq.to_string_lossy().to_string())
}

/// Os pedidos ainda em aberto (`- [ ] ...`), o mais novo primeiro. A linha inteira é a identidade de cada um.
pub fn pedidos_abertos() -> (PathBuf, Vec<String>) {
    let arq = pasta_atelier().join("pedidos-ao-atelier.md");
    let mut l: Vec<String> = std::fs::read_to_string(&arq).map(|t| t.lines().filter(|l| l.starts_with("- [ ] ")).map(String::from).collect()).unwrap_or_default();
    l.reverse();
    (arq, l)
}

/// O pedido virou issue: a linha dele fica marcada, com o endereço.
pub fn fechar_pedido(linha: &str, url: &str) -> Res<()> {
    let arq = pasta_atelier().join("pedidos-ao-atelier.md");
    let erro = |e: std::io::Error| Erro::Invalido(format!("não gravei {arq:?}: {e}"));
    let texto = std::fs::read_to_string(&arq).map_err(erro)?;
    let mut achou = false;
    let novo: Vec<String> = texto
        .lines()
        .map(|l| match l.strip_prefix("- [ ] ") {
            Some(resto) if !achou && l == linha => {
                achou = true;
                format!("- [x] {resto} → {url}")
            }
            _ => l.to_string(),
        })
        .collect();
    if achou {
        std::fs::write(&arq, novo.join("\n") + "\n").map_err(erro)?;
    }
    Ok(())
}

/// Nome da pasta, dentro da pasta do atelier, onde nascem os workspaces novos (desde a v0.8.0).
pub const PASTA_WORKSPACES_NOVOS: &str = "workspaces";

/// Nome da pasta, dentro da pasta do atelier, dos workspaces criados até a v0.7.x. As pastas que já
/// estão lá **não** são movidas: cada workspace abre do caminho cadastrado no `config.toml`.
pub const PASTA_BANCADAS_LEGADA: &str = "bancadas";

/// Onde nascem os workspaces novos: `~/atelier/workspaces/`.
pub fn pasta_workspaces_novos() -> PathBuf {
    pasta_workspaces_novos_em(&pasta_atelier())
}

/// [`pasta_workspaces_novos`] sobre uma pasta do atelier explícita (testes e gerente da rede).
pub fn pasta_workspaces_novos_em(pasta_atelier: &Path) -> PathBuf {
    pasta_atelier.join(PASTA_WORKSPACES_NOVOS)
}

/// Onde moram os workspaces criados até a v0.7.x: `~/atelier/bancadas/`.
pub fn pasta_bancadas_legada() -> PathBuf {
    pasta_bancadas_legada_em(&pasta_atelier())
}

/// [`pasta_bancadas_legada`] sobre uma pasta do atelier explícita.
pub fn pasta_bancadas_legada_em(pasta_atelier: &Path) -> PathBuf {
    pasta_atelier.join(PASTA_BANCADAS_LEGADA)
}

/// As raízes padrão de workspaces que nunca podem ser apagadas nem usadas como workspace: a nova
/// (`workspaces/`) e a legada (`bancadas/`).
pub fn raizes_workspaces_em(pasta_atelier: &Path) -> [PathBuf; 2] {
    [pasta_workspaces_novos_em(pasta_atelier), pasta_bancadas_legada_em(pasta_atelier)]
}

/// Onde nascem os workspaces novos por padrão (a tela sugere `<raiz>/<slug>`).
pub fn raiz_sugerida() -> PathBuf {
    pasta_workspaces_novos()
}

/// Nome de pasta seguro a partir do nome do workspace: ASCII minúsculo, hífens no lugar do resto.
pub fn slug_pasta(nome: &str) -> String {
    let mut out = String::new();
    let mut ultimo_hifen = false;
    for ch in nome.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            ultimo_hifen = false;
        } else if !ultimo_hifen && !out.is_empty() {
            out.push('-');
            ultimo_hifen = true;
        }
    }
    let limpo = out.trim_matches('-').to_string();
    if limpo.is_empty() { "workspace".to_string() } else { limpo }
}

/// O nome de pasta `nome` já está tomado em alguma das duas raízes ou por um workspace do `config.toml`?
/// A comparação ignora maiúsculas (o `curto` do Swarm e o Windows não distinguem).
fn nome_pasta_ocupado(pasta_atelier: &Path, nome: &str, cfg: &Config) -> bool {
    if raizes_workspaces_em(pasta_atelier).iter().any(|r| existe_sem_caixa(r, nome)) {
        return true;
    }
    // separa por `/` e `\` nos dois sistemas: o config pode ter vindo de outra máquina
    cfg.workspaces.iter().any(|b| {
        b.caminho
            .trim()
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|f| f.eq_ignore_ascii_case(nome))
    })
}

/// Existe em `raiz` uma entrada chamada `nome`, a menos da maiúscula?
fn existe_sem_caixa(raiz: &Path, nome: &str) -> bool {
    if raiz.join(nome).exists() {
        return true;
    }
    std::fs::read_dir(raiz)
        .map(|it| it.flatten().any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(nome)))
        .unwrap_or(false)
}

/// Pasta livre para um workspace novo chamado `nome_base` (já em slug), sempre em
/// `<pasta_atelier>/workspaces/`. Confere as **duas** raízes (`workspaces/` e `bancadas/`) e os
/// caminhos cadastrados no `config.toml`, para nunca existirem dois workspaces com a mesma pasta
/// final (o que colidiria no `curto` do Swarm). Ocupado: tenta `-2`, `-3`, ...
pub fn proximo_caminho_livre_em(pasta_atelier: &Path, nome_base: &str, cfg: &Config) -> PathBuf {
    let base = pasta_workspaces_novos_em(pasta_atelier);
    if !nome_pasta_ocupado(pasta_atelier, nome_base, cfg) {
        return base.join(nome_base);
    }
    for n in 2..10_000 {
        let c = format!("{nome_base}-{n}");
        if !nome_pasta_ocupado(pasta_atelier, &c, cfg) {
            return base.join(c);
        }
    }
    base.join(format!("{nome_base}-{}", uuid::Uuid::new_v4()))
}

/// Caminho sugerido para um workspace novo chamado `nome`, na pasta padrão do atelier.
pub fn sugerir_caminho(nome: &str, cfg: &Config) -> PathBuf {
    proximo_caminho_livre_em(&pasta_atelier(), &slug_pasta(nome), cfg)
}

pub fn carregar() -> Config {
    std::fs::read_to_string(arquivo_config())
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

/// Lê e valida um arquivo `config.toml` específico. Se não existir, devolve o padrão; se o TOML tiver erro de sintaxe
/// ou tipo, devolve `Err` com a mensagem do parser sem alterar nada.
pub fn carregar_de(arq: &Path) -> Res<Config> {
    let texto = match std::fs::read_to_string(arq) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(Erro::Invalido(format!("não li {}: {e}", arq.display()))),
    };
    toml::from_str::<Config>(&texto).map_err(|e| Erro::Invalido(format!("erro no config.toml: {e}")))
}

/// Lê e valida o `config.toml` do atelier.
pub fn carregar_estrito() -> Res<Config> {
    carregar_de(&arquivo_config())
}

pub fn salvar(cfg: &Config) -> Res<()> {
    salvar_em(&arquivo_config(), cfg)
}

/// Grava `cfg` no caminho informado de forma atômica (arquivo temporário no mesmo diretório + `rename`).
pub fn salvar_em(arq: &Path, cfg: &Config) -> Res<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ_TMP: AtomicU64 = AtomicU64::new(0);

    let dir = arq.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| Erro::Invalido(format!("não criei {dir:?}: {e}")))?;
    let texto = toml::to_string_pretty(cfg).map_err(|e| Erro::Invalido(e.to_string()))?;
    let texto = format!("# Configuração do atelier. Dá para editar à mão e recarregar nas Configurações.\n\n{texto}");

    let nome = arq.file_name().and_then(|n| n.to_str()).unwrap_or("config.toml");
    let seq = SEQ_TMP.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{nome}.{}.{seq}.tmp", std::process::id()));

    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(texto.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, arq)?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(Erro::Invalido(format!("não gravei {arq:?}: {e}")));
    }
    Ok(())
}

/// Windows não diferencia maiúsculas em caminho; Linux diferencia.
pub fn mesmo_caminho(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b }
}

pub fn banco_da(caminho: &str) -> PathBuf {
    Path::new(caminho).join(ARQUIVO_BANCO)
}

/// Prepara a pasta do workspace, para criação ou abertura.
pub fn preparar(caminho: &str) -> Res<()> {
    let p = Path::new(caminho);
    if !p.is_absolute() {
        return Err(Erro::Invalido(
            "use um caminho absoluto (ex.: C:\\Users\\paulo\\atelier\\workspaces\\trabalho ou /home/paulo/atelier/workspaces/trabalho)".into(),
        ));
    }
    std::fs::create_dir_all(p.join("itens")).map_err(|e| Erro::Invalido(format!("não criei o workspace em {p:?}: {e}")))
}

fn normalizar(caminho: &str) -> String {
    let c = caminho.trim().trim_matches('"');
    let sem_barra = c.trim_end_matches(['\\', '/']);
    // "/" sozinho (raiz do Linux) não pode virar vazio
    if sem_barra.is_empty() { c.to_string() } else { sem_barra.to_string() }
}

impl Config {
    pub fn ativa(&self) -> Option<&Workspace> {
        let a = self.ativa.as_deref()?;
        self.workspaces.iter().find(|b| mesmo_caminho(&b.caminho, a))
    }

    fn achar(&self, caminho: &str) -> Option<usize> {
        self.workspaces.iter().position(|b| mesmo_caminho(&b.caminho, caminho))
    }

    /// Acrescenta (ou reaproveita) um workspace na lista. Nome vazio = nome da pasta.
    pub fn acrescentar(&mut self, nome: &str, caminho: &str) -> Res<Workspace> {
        let caminho = normalizar(caminho);
        preparar(&caminho)?;
        if let Some(i) = self.achar(&caminho) {
            return Ok(self.workspaces[i].clone());
        }
        let nome = match nome.trim() {
            "" => Path::new(&caminho).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or("Workspace".into()),
            n => n.to_string(),
        };
        let b = Workspace { nome, caminho };
        self.workspaces.push(b.clone());
        Ok(b)
    }

    pub fn renomear(&mut self, caminho: &str, nome: &str) -> Res<()> {
        let i = self.achar(&normalizar(caminho)).ok_or(Erro::NaoEncontrado("workspace".into()))?;
        if nome.trim().is_empty() {
            return Err(Erro::Invalido("o workspace precisa de nome".into()));
        }
        self.workspaces[i].nome = nome.trim().to_string();
        Ok(())
    }

    /// Tira da lista. Não apaga nada do disco.
    pub fn remover(&mut self, caminho: &str) -> Res<()> {
        let caminho = normalizar(caminho);
        if self.ativa.as_deref().is_some_and(|a| mesmo_caminho(a, &caminho)) {
            return Err(Erro::Invalido("troque de workspace antes de tirá-lo da lista".into()));
        }
        let i = self.achar(&caminho).ok_or(Erro::NaoEncontrado("workspace".into()))?;
        self.workspaces.remove(i);
        Ok(())
    }

    /// Workspace para abrir agora: o ativo. Se não houver nenhum, cria a "Principal".
    pub fn garantir_ativa(&mut self) -> Res<Workspace> {
        if let Some(b) = self.ativa().cloned() {
            return Ok(b);
        }
        let b = match self.workspaces.first().cloned() {
            Some(b) => b,
            None => {
                // Instalação antiga sem lista no config: reaproveita a `bancadas/principal` que já
                // tem banco; senão, a nova nasce em `workspaces/principal`.
                let legada = pasta_bancadas_legada().join("principal");
                let caminho = if banco_da(&legada.to_string_lossy()).exists() {
                    legada
                } else {
                    raiz_sugerida().join("principal")
                };
                self.acrescentar("Principal", &caminho.to_string_lossy())?
            }
        };
        self.ativa = Some(b.caminho.clone());
        Ok(b)
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    // ---------- fundação de disco da v0.8.0 (workspaces/ + bancadas/ legada) ----------

    struct DirTemp(PathBuf);
    impl DirTemp {
        fn novo(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!("atelier-{prefixo}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for DirTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn raizes_de_workspaces_nova_e_legada() {
        let base = Path::new("/x/atelier");
        assert_eq!(pasta_workspaces_novos_em(base), base.join("workspaces"));
        assert_eq!(pasta_bancadas_legada_em(base), base.join("bancadas"));
        assert_eq!(raizes_workspaces_em(base), [base.join("workspaces"), base.join("bancadas")]);
        assert_eq!(raiz_sugerida(), pasta_workspaces_novos());
        assert_eq!(pasta_workspaces_novos(), pasta_atelier().join("workspaces"));
        assert_eq!(pasta_bancadas_legada(), pasta_atelier().join("bancadas"));
    }

    #[test]
    fn slug_pasta_mantem_o_formato() {
        assert_eq!(slug_pasta("Minha Mesa!"), "minha-mesa");
        assert_eq!(slug_pasta("  Ação 2  "), "a-o-2");
        assert_eq!(slug_pasta("***"), "workspace");
    }

    #[test]
    fn workspace_novo_nasce_em_workspaces() {
        let t = DirTemp::novo("ws-novo");
        let cfg = Config::default();
        let c = proximo_caminho_livre_em(&t.0, "trabalho", &cfg);
        assert_eq!(c, t.0.join("workspaces").join("trabalho"));
        preparar(&c.to_string_lossy()).unwrap();
        assert!(c.join("itens").is_dir());
        // a mesma pasta já existe em workspaces/: vai para -2
        assert_eq!(proximo_caminho_livre_em(&t.0, "trabalho", &cfg), t.0.join("workspaces").join("trabalho-2"));
    }

    #[test]
    fn colisao_com_pasta_da_raiz_legada_bancadas() {
        let t = DirTemp::novo("ws-legada");
        std::fs::create_dir_all(t.0.join("bancadas").join("trabalho")).unwrap();
        let cfg = Config::default();
        // nunca cria workspaces/trabalho se bancadas/trabalho existe (colidiria no `curto` do Swarm)
        assert_eq!(proximo_caminho_livre_em(&t.0, "trabalho", &cfg), t.0.join("workspaces").join("trabalho-2"));
        // nem a menos da maiúscula
        std::fs::create_dir_all(t.0.join("bancadas").join("Pessoal")).unwrap();
        assert_eq!(proximo_caminho_livre_em(&t.0, "pessoal", &cfg), t.0.join("workspaces").join("pessoal-2"));
        // e pula os sufixos já tomados em qualquer das raízes
        std::fs::create_dir_all(t.0.join("workspaces").join("trabalho-2")).unwrap();
        std::fs::create_dir_all(t.0.join("bancadas").join("trabalho-3")).unwrap();
        assert_eq!(proximo_caminho_livre_em(&t.0, "trabalho", &cfg), t.0.join("workspaces").join("trabalho-4"));
        // a pasta antiga continua lá, sem ser movida
        assert!(t.0.join("bancadas").join("trabalho").is_dir());
    }

    #[test]
    fn colisao_com_workspace_cadastrado_no_config_fora_das_raizes() {
        let t = DirTemp::novo("ws-cfg");
        let mut cfg = Config::default();
        cfg.workspaces.push(Workspace { nome: "Cliente".into(), caminho: "/outro/lugar/cliente/".into() });
        cfg.workspaces.push(Workspace { nome: "Win".into(), caminho: "D:\\Projetos\\Win".into() });
        assert_eq!(proximo_caminho_livre_em(&t.0, "cliente", &cfg), t.0.join("workspaces").join("cliente-2"));
        assert_eq!(proximo_caminho_livre_em(&t.0, "win", &cfg), t.0.join("workspaces").join("win-2"));
        assert_eq!(proximo_caminho_livre_em(&t.0, "livre", &cfg), t.0.join("workspaces").join("livre"));
    }

    #[test]
    fn workspace_cadastrado_em_bancadas_continua_abrindo_do_caminho_cadastrado() {
        let t = DirTemp::novo("ws-cadastrado");
        let mut cfg = Config::default();
        let antigo = t.0.join("bancadas").join("trabalho").to_string_lossy().into_owned();
        cfg.acrescentar("Trabalho", &antigo).unwrap();
        cfg.ativa = Some(antigo.clone());
        let b = cfg.garantir_ativa().unwrap();
        assert_eq!(b.caminho, antigo);
        assert_eq!(cfg.workspaces.len(), 1);
        // nada foi criado em workspaces/
        assert!(!t.0.join("workspaces").exists());
    }

    #[test]
    fn config_toml_vai_e_volta() {
        let mut cfg = Config::default();
        cfg.workspaces.push(Workspace { nome: "Trabalho".into(), caminho: "C:\\x\\trabalho".into() });
        cfg.ativa = Some("C:\\x\\trabalho".into());
        cfg.preferencias.tema = "escuro".into();
        let t = toml::to_string_pretty(&cfg).unwrap();
        let volta: Config = toml::from_str(&t).unwrap();
        assert_eq!(volta.ativa().unwrap().nome, "Trabalho");
        assert_eq!(volta.preferencias.tema, "escuro");
        // config vazio ou antigo não quebra
        let vazio: Config = toml::from_str("").unwrap();
        assert_eq!(vazio.preferencias.idioma, "pt-BR");
    }

    #[test]
    fn normaliza_barra_final_sem_quebrar_raiz() {
        assert_eq!(normalizar("C:\\x\\trabalho\\"), "C:\\x\\trabalho");
        assert_eq!(normalizar("/home/p/trabalho/"), "/home/p/trabalho");
        assert_eq!(normalizar("/"), "/");
    }

    #[test]
    fn orquestrador_juntas_padrao_e_limites() {
        assert_eq!(Orquestrador::default().juntas(), 3);
        assert_eq!(Orquestrador { juntas: Some(5), ..Default::default() }.juntas(), 5);
        assert_eq!(Orquestrador { juntas: Some(0), ..Default::default() }.juntas(), 1);
        assert_eq!(Orquestrador { juntas: Some(25), ..Default::default() }.juntas(), 10);
    }

    #[test]
    fn orquestrador_paralelizacao_padrao_roundtrip_e_normalizacao() {
        assert_eq!(Orquestrador::default().paralelizacao(), "agressivo");
        let antigo: Orquestrador = toml::from_str("juntas = 4").unwrap();
        assert_eq!(antigo.paralelizacao, None);
        assert_eq!(antigo.paralelizacao(), "agressivo");
        let normal: Orquestrador = toml::from_str("paralelizacao = \"normal\"").unwrap();
        assert_eq!(normal.paralelizacao(), "normal");
        let volta: Orquestrador = toml::from_str(&toml::to_string(&normal).unwrap()).unwrap();
        assert_eq!(volta.paralelizacao(), "normal");
        let json: Orquestrador = serde_json::from_str(r#"{"paralelizacao":"Normal"}"#).unwrap();
        assert_eq!(json.paralelizacao(), "normal");
        for v in ["", "xyz", "AGRESSIVO"] {
            let p = Orquestrador { paralelizacao: Some(v.into()), ..Default::default() };
            assert_eq!(p.paralelizacao(), "agressivo");
        }
    }

    #[test]
    fn orquestrador_juntas_global_padrao_e_limites() {
        assert_eq!(Orquestrador::default().juntas_global(), 6);
        for (valor, limite) in [(0, 1), (1, 1), (8, 8), (20, 20), (25, 20)] {
            let p = Orquestrador { juntas_global: Some(valor), ..Default::default() };
            assert_eq!(p.juntas_global(), limite);
        }
    }

    #[test]
    fn orquestrador_le_preferencias_sem_limite_global() {
        let json: Orquestrador = serde_json::from_str(r#"{"juntas":4}"#).unwrap();
        let toml: Orquestrador = toml::from_str("juntas = 4").unwrap();
        for p in [json, toml] {
            assert_eq!(p.juntas(), 4);
            assert_eq!(p.juntas_global, None);
            assert_eq!(p.juntas_global(), 6);
        }
    }

    #[test]
    fn mcp_code_mode_padrao_retrocompativel_e_round_trip() {
        // padrão: ligado, e o modo que o `atelier-mcp` lê é "code"
        assert!(Preferencias::default().mcp_code_mode);
        assert_eq!(Preferencias::default().modo_mcp(), "code");

        // config antigo, sem o campo, carrega com `true` (JSON e TOML)
        let antigo: Config = toml::from_str("[preferencias]\ntema = \"nord\"\n").unwrap();
        assert!(antigo.preferencias.mcp_code_mode);
        let json: Preferencias = serde_json::from_str(r#"{"tema":"nord"}"#).unwrap();
        assert!(json.mcp_code_mode);
        assert_eq!(json.modo_mcp(), "code");

        // `false` sobrevive à gravação e vira "classico"
        let mut cfg = Config::default();
        cfg.preferencias.mcp_code_mode = false;
        let volta: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert!(!volta.preferencias.mcp_code_mode);
        assert_eq!(volta.preferencias.modo_mcp(), "classico");
    }

    #[test]
    fn orquestrador_guarda_comandos_padrao_e_retrocompatibilidade() {
        assert!(Orquestrador::default().guarda_comandos());
        assert!(Orquestrador { guarda_comandos: Some(true), ..Default::default() }.guarda_comandos());
        assert!(!Orquestrador { guarda_comandos: Some(false), ..Default::default() }.guarda_comandos());

        // config antigo sem `guarda_comandos` carrega com padrão `true`
        let antigo = "[preferencias.orquestrador]\nescolhe = \"mix\"\nligado = true\njuntas = 4\n";
        let carregado: Config = toml::from_str(antigo).unwrap();
        assert_eq!(carregado.preferencias.orquestrador.guarda_comandos, None);
        assert!(carregado.preferencias.orquestrador.guarda_comandos());

        // round-trip preservando `false`
        let mut cfg = Config::default();
        cfg.preferencias.orquestrador.guarda_comandos = Some(false);
        let texto = toml::to_string_pretty(&cfg).unwrap();
        let volta: Config = toml::from_str(&texto).unwrap();
        assert_eq!(volta.preferencias.orquestrador.guarda_comandos, Some(false));
        assert!(!volta.preferencias.orquestrador.guarda_comandos());

        // round-trip preservando `true`
        cfg.preferencias.orquestrador.guarda_comandos = Some(true);
        let texto_true = toml::to_string_pretty(&cfg).unwrap();
        let volta_true: Config = toml::from_str(&texto_true).unwrap();
        assert_eq!(volta_true.preferencias.orquestrador.guarda_comandos, Some(true));
        assert!(volta_true.preferencias.orquestrador.guarda_comandos());
    }

    #[test]
    fn carregar_de_valida_toml_sem_sobrescrever() {
        let dir = std::env::temp_dir().join(format!("atelier-cfg-teste-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let arq = dir.join("config.toml");

        // ausente -> padrão
        let _ = std::fs::remove_file(&arq);
        let padrao = carregar_de(&arq).unwrap();
        assert_eq!(padrao.preferencias.tema, Config::default().preferencias.tema);
        assert_eq!(padrao.preferencias.idioma, "pt-BR");

        // válido -> lê valores
        std::fs::write(&arq, "[preferencias]\ntema = \"escuro\"\nzoom = 110\n").unwrap();
        let valido = carregar_de(&arq).unwrap();
        assert_eq!(valido.preferencias.tema, "escuro");
        assert_eq!(valido.preferencias.zoom, 110);

        // inválido -> devolve erro claro e preserva o conteúdo do arquivo
        let quebrado = "[preferencias\ntema = \"escuro\"\n";
        std::fs::write(&arq, quebrado).unwrap();
        let err = carregar_de(&arq).unwrap_err().to_string();
        assert!(err.contains("config.toml"), "erro esperado mencionando config.toml, veio: {err}");
        assert_eq!(std::fs::read_to_string(&arq).unwrap(), quebrado);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_rede_padrao_desligada_e_retrocompativel() {
        let padrao = Config::default();
        assert_eq!(padrao.preferencias.rede.estado, "desligada");
        assert_eq!(padrao.preferencias.rede.porta, 7478);
        assert!(padrao.preferencias.rede.interfaces.is_empty());
        assert!(padrao.preferencias.rede.descoberta_lan);
        assert!(!padrao.preferencias.rede.controle_remoto_bloqueado);
        assert!(padrao.preferencias.rede.enderecos_pares.is_empty());
        assert!(padrao.preferencias.rede.workspaces_sincronizados.is_none());
        assert!(padrao.preferencias.rede.workspaces_ocultos.is_empty());

        // config antigo sem [preferencias.rede] carrega intacto e com rede desligada
        let antigo = "[preferencias]\ntema = \"escuro\"\nidioma = \"pt-BR\"\nzoom = 105\n";
        let carregado: Config = toml::from_str(antigo).unwrap();
        assert_eq!(carregado.preferencias.tema, "escuro");
        assert_eq!(carregado.preferencias.zoom, 105);
        assert_eq!(carregado.preferencias.rede, ConfigRede::default());

        // round-trip completo com ConfigRede preenchido (incluindo Selective Sync)
        let mut cfg = Config::default();
        cfg.preferencias.rede.estado = "pausada".into();
        cfg.preferencias.rede.porta = 8478;
        cfg.preferencias.rede.interfaces = vec!["192.168.1.10".into(), "100.64.0.2".into()];
        cfg.preferencias.rede.descoberta_lan = false;
        cfg.preferencias.rede.controle_remoto_bloqueado = true;
        cfg.preferencias.rede.enderecos_pares.insert(
            "dev-pc-b".into(),
            vec!["192.168.1.20:7478".into(), "100.64.0.3:7478".into()],
        );
        cfg.preferencias.rede.workspaces_sincronizados = Some(vec!["banc-a".into(), "banc-b".into()]);
        cfg.preferencias.rede.workspaces_ocultos = vec!["banc-privada".into()];
        let serializado = toml::to_string_pretty(&cfg).unwrap();
        let volta: Config = toml::from_str(&serializado).unwrap();
        assert_eq!(volta.preferencias.rede, cfg.preferencias.rede);
    }

    #[test]
    fn salvar_em_grava_atomicamente_sem_deixar_temporario() {
        let dir = std::env::temp_dir().join(format!("atelier-cfg-atomico-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let arq = dir.join("sub").join("config.toml");

        let mut cfg = Config::default();
        cfg.preferencias.tema = "claro".into();
        cfg.preferencias.rede.estado = "desligada".into();
        salvar_em(&arq, &cfg).unwrap();

        let lido = carregar_de(&arq).unwrap();
        assert_eq!(lido.preferencias.tema, "claro");
        assert_eq!(lido.preferencias.rede.estado, "desligada");

        // sobrescreve atomicamente e não deixa arquivos .tmp
        cfg.preferencias.tema = "escuro".into();
        salvar_em(&arq, &cfg).unwrap();
        let lido2 = carregar_de(&arq).unwrap();
        assert_eq!(lido2.preferencias.tema, "escuro");

        let tmps: Vec<_> = std::fs::read_dir(arq.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(tmps.is_empty(), "não deve sobrar arquivo temporário: {tmps:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_local_mapeamento_cwd_retrocompativel_e_round_trip() {
        // config.toml antigo sem seção [local] continua carregando sem erro
        let antigo = "ativa = \"/home/paulo/atelier/bancadas/principal\"\n\n[preferencias]\ntema = \"nord\"\nidioma = \"pt-BR\"\n";
        let carregado: Config = toml::from_str(antigo).unwrap();
        assert_eq!(carregado.local, ConfigLocal::default());
        assert!(carregado.local.mapeamento_cwd.is_empty());

        // round-trip completo de [local.mapeamento_cwd] com caminhos Linux e Windows
        let mut cfg = Config::default();
        cfg.ativa = Some("/home/paulo/atelier/bancadas/trabalho".into());
        cfg.local.mapeamento_cwd.insert(
            "C:/Users/paulo/projetos/atelier".into(),
            "/home/paulo/projects/atelier".into(),
        );
        cfg.local.mapeamento_cwd.insert(
            "/home/paulo/outro".into(),
            "D:\\work\\outro".into(),
        );
        cfg.local
            .conversas_companion_permitidas
            .insert("conv-uuid-123".into());
        cfg.workspaces.push(Workspace {
            nome: "Trabalho".into(),
            caminho: "/home/paulo/atelier/bancadas/trabalho".into(),
        });

        let serializado = toml::to_string_pretty(&cfg).unwrap();
        let volta: Config = toml::from_str(&serializado).unwrap();
        assert_eq!(volta.local, cfg.local);
        assert!(volta.local.conversas_companion_permitidas.contains("conv-uuid-123"));
        assert_eq!(
            volta.local.mapeamento_cwd.get("C:/Users/paulo/projetos/atelier").map(String::as_str),
            Some("/home/paulo/projects/atelier")
        );
        assert_eq!(
            volta.local.mapeamento_cwd.get("/home/paulo/outro").map(String::as_str),
            Some("D:\\work\\outro")
        );
    }

    #[test]
    fn companions_somente_leitura_retrocompativel_e_round_trip() {
        // sem a chave: lista vazia (tudo liberado por padrão) e nada sai no TOML
        let antigo = "[local]\nconversas_companion_permitidas = [\"c1\"]\n";
        let carregado: Config = toml::from_str(antigo).unwrap();
        assert!(carregado.local.companions_somente_leitura.is_empty());
        let vazio = toml::to_string_pretty(&carregado).unwrap();
        assert!(!vazio.contains("companions_somente_leitura"), "{vazio}");

        let mut cfg = Config::default();
        cfg.local.companions_somente_leitura.insert("dev-celular-1".into());
        cfg.local.companions_somente_leitura.insert("dev-celular-2".into());
        let t = toml::to_string_pretty(&cfg).unwrap();
        assert!(t.contains("companions_somente_leitura"), "{t}");
        let volta: Config = toml::from_str(&t).unwrap();
        assert_eq!(volta.local, cfg.local);
        assert!(volta.local.companions_somente_leitura.contains("dev-celular-1"));
    }

    #[test]
    fn canal_atualizacao_retrocompativel_normaliza_e_round_trip() {
        // config.toml antigo, sem [local] ou sem o campo: Estável, e o Estável nem é gravado
        for antigo in ["ativa = \"/x\"\n", "[local]\nconversas_companion_permitidas = [\"c1\"]\n"] {
            let c: Config = toml::from_str(antigo).unwrap();
            assert_eq!(c.local.canal_atualizacao, "release", "{antigo}");
            assert!(!toml::to_string_pretty(&c).unwrap().contains("canal_atualizacao"));
        }
        assert_eq!(ConfigLocal::default().canal_atualizacao, "release");

        // apelido antigo, maiúsculas, canal desconhecido e valor que não é texto: Estável
        for v in ["\"estavel\"", "\"Estável\"", "\"canary\"", "\"\"", "42", "true"] {
            let c: Config = toml::from_str(&format!("[local]\ncanal_atualizacao = {v}\n")).unwrap();
            assert_eq!(c.local.canal_atualizacao, "release", "{v}");
        }
        let c: Config = toml::from_str("[local]\ncanal_atualizacao = \" RC \"\n").unwrap();
        assert_eq!(c.local.canal_atualizacao, "rc");

        // round-trip do RC, junto com os outros campos locais
        let mut cfg = Config::default();
        cfg.local.canal_atualizacao = "rc".into();
        cfg.local.conversas_companion_permitidas.insert("c1".into());
        let t = toml::to_string_pretty(&cfg).unwrap();
        assert!(t.contains("canal_atualizacao = \"rc\""), "{t}");
        let volta: Config = toml::from_str(&t).unwrap();
        assert_eq!(volta.local, cfg.local);
        assert_eq!(volta.local.canal_atualizacao, "rc");
    }

    #[test]
    fn canal_atualizacao_nunca_vai_para_as_preferencias_sincronizadas() {
        // é por instalação: nem a chave nem o campo podem estar entre as preferências globais do P1
        #[cfg(feature = "rede")]
        for chave in ["canal_atualizacao", "canal", "local"] {
            assert!(!crate::rede::catalogo::eh_chave_preferencia_global(chave), "{chave} não pode sincronizar");
        }
        let prefs = serde_json::to_value(Preferencias::default()).unwrap();
        assert!(prefs.get("canal_atualizacao").is_none());
        assert!(prefs["atualizacao"].get("canal_atualizacao").is_none());
    }
}

/// O código já está em uso em algum workspace desta máquina? O código do documento é único no atelier inteiro, não só
/// no workspace (o link `atelier://doc/<código>` não diz o workspace). Abre os bancos só para ler, sem migrar nem criar.
pub fn codigo_em_uso(codigo: &str) -> bool {
    if cfg!(test) {
        return false; // os testes não olham os workspaces de verdade
    }
    use rusqlite::{Connection, OpenFlags};
    carregar().workspaces.iter().any(|b| {
        let banco = banco_da(&b.caminho);
        banco.exists()
            && Connection::open_with_flags(&banco, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .ok()
                .and_then(|conn| conn.query_row("SELECT 1 FROM itens WHERE codigo = ?", [codigo], |_| Ok(())).ok())
                .is_some()
    })
}

/// Em que workspace mora o documento deste código (para um link `atelier://doc/<código>` abrir a janela certa).
pub fn achar_codigo(codigo: &str) -> Option<Workspace> {
    let c = codigo.trim().trim_start_matches('#').to_lowercase();
    let cfg = carregar();
    let mut ordem: Vec<&Workspace> = cfg.ativa().into_iter().collect();
    ordem.extend(cfg.workspaces.iter().filter(|b| cfg.ativa().is_none_or(|a| !mesmo_caminho(&a.caminho, &b.caminho))));
    ordem.into_iter().find(|b| {
        crate::db::abrir(&banco_da(&b.caminho))
            .ok()
            .and_then(|conn| conn.query_row("SELECT 1 FROM itens WHERE codigo = ?", [&c], |_| Ok(())).ok())
            .is_some()
    }).cloned()
}
