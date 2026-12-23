//! Quem acorda, quando começa e o que volta ao canal.

use super::falar::Ouviu;
use super::super::{banco as conversas, conexao, cortar, obter, viva_se_houver, Ator, Cmd};
use super::{banco::{self, Agente, Canal}, sync::{self, ResolucaoEndereco}, tela, texto};
use crate::db::{self, Erro, Res};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// O que um agente pode fazer sem pedir. Quem é chamado por outro trabalha com a menor das duas: pedir a alguém não dá a
/// ninguém uma permissão que não tem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Licenca {
    Planeja,
    Pede,
    Yolo,
}

impl Licenca {
    pub fn texto(self) -> &'static str {
        match self { Licenca::Planeja => "planeja", Licenca::Pede => "pede", Licenca::Yolo => "yolo" }
    }

    pub fn de(s: &str) -> Licenca {
        match s { "yolo" => Licenca::Yolo, "planeja" => Licenca::Planeja, _ => Licenca::Pede }
    }
}

/// O que um chamado que vem de outro computador pode levar: só estes dois. Nunca `yolo`: quem chama de longe não dá a ninguém
/// uma permissão que só o dono do computador pode dar. O enum é fechado de propósito.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LicencaRemota {
    Planeja,
    Pede,
}

impl LicencaRemota {
    /// Só `"planeja"` e `"pede"`, exatamente assim. `"yolo"`, vazio, outra caixa ou qualquer outro valor: None.
    pub fn parse(s: &str) -> Option<Self> {
        match s { "planeja" => Some(Self::Planeja), "pede" => Some(Self::Pede), _ => None }
    }

    pub fn as_str(self) -> &'static str {
        match self { Self::Planeja => "planeja", Self::Pede => "pede" }
    }

    pub fn como_licenca(self) -> Licenca {
        match self { Self::Planeja => Licenca::Planeja, Self::Pede => Licenca::Pede }
    }

    /// O teto de um chamado que sai daqui para outro computador: a licença de quem chamou, nunca acima de `pede`.
    pub fn do_teto(de_quem_chamou: Option<Licenca>) -> Self {
        if de_quem_chamou == Some(Licenca::Planeja) { Self::Planeja } else { Self::Pede }
    }
}

/// A licença que o chamado impõe ao turno. `teto`: o que veio gravado (`licenca_teto`); `remota`: o chamado veio de outro
/// computador. Um chamado remoto sempre tem teto: o que não for `planeja` nem `pede` (inclusive vazio ou `yolo`) vale `pede`.
pub fn licenca_do_chamado(teto: &str, remota: bool) -> Option<Licenca> {
    if teto.is_empty() && !remota {
        return None;
    }
    Some(LicencaRemota::parse(teto).map_or(Licenca::Pede, LicencaRemota::como_licenca))
}

/// O que o turno pode fazer: o que a conversa pode ou, num chamado, a menor entre as duas. De outro computador, nunca `yolo`,
/// mesmo que a conversa daqui seja YOLO.
pub fn licenca_efetiva(dela: Licenca, do_chamado: Option<Licenca>, remota: bool) -> Licenca {
    let l = do_chamado.map_or(dela, |l| l.min(dela));
    if remota { l.min(Licenca::Pede) } else { l }
}

// ---------- a rede, vista daqui sem depender dela ----------

/// O que o chat precisa saber da rede. A Onda 2A registra o provedor; sem ele (rede desligada, testes, `atelier-mcp` sem a
/// feature `rede`) vale o padrão: rede inativa, ninguém online, nenhuma bancada privada.
#[derive(Clone, Debug, Default)]
pub struct EstadoRedeChatSnapshot {
    pub rede_ativa: bool,
    pub controle_remoto_bloqueado: bool,
    /// `bancada_id` ou caminho
    pub workspaces_privados: HashSet<String>,
    /// `device_id` -> (nome, controle remoto bloqueado)
    pub pares_online: HashMap<String, (String, bool)>,
    /// `bancada_id` -> nome
    pub nomes_workspaces: HashMap<String, String>,
}

type ProvedorRede = Arc<dyn Fn() -> EstadoRedeChatSnapshot + Send + Sync>;
static PROVEDOR_REDE: RwLock<Option<ProvedorRede>> = RwLock::new(None);

pub fn registrar_provedor_estado_rede(cb: impl Fn() -> EstadoRedeChatSnapshot + Send + Sync + 'static) {
    *PROVEDOR_REDE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
}

/// O estado da rede agora, ou o padrão se ninguém registrou o provedor.
pub fn estado_rede() -> EstadoRedeChatSnapshot {
    let provedor = PROVEDOR_REDE.read().unwrap_or_else(|e| e.into_inner()).clone();
    provedor.map(|f| f()).unwrap_or_default()
}

/// Um chamado para um agente que roda em outro computador, a caminho do RPC `chat.chamar`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PedidoChamadoRemoto {
    pub canal_uuid: String,
    pub mensagem_uuid: String,
    pub chamado_uuid: String,
    pub agente_uuid: String,
    pub workspace_id: String,
    pub conversa_uuid: String,
    pub executor_device_id: String,
    pub licenca: LicencaRemota,
}

type Despachante = Arc<dyn Fn(PedidoChamadoRemoto) -> Res<()> + Send + Sync>;
static DESPACHANTE: RwLock<Option<Despachante>> = RwLock::new(None);
/// Os chamados passivos (`mensagem`, `agente`) que esperam o fim da transação para ir ao RPC.
static PARA_DESPACHAR: Mutex<Vec<(i64, i64)>> = Mutex::new(Vec::new());

pub fn registrar_despachante_chamado_remoto(cb: impl Fn(PedidoChamadoRemoto) -> Res<()> + Send + Sync + 'static) {
    *DESPACHANTE.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(cb));
}

/// O Bastão da conversa, lido da bancada sem abrir nada de novo: `(dono, geração)`. None: a bancada não está aqui, e o
/// que roda nela roda aqui como sempre rodou.
pub(super) fn dono_do_bastao(workspace: &str, conversa: i64) -> Option<(String, i64)> {
    let arq = crate::workspace::banco_da(workspace);
    if !arq.exists() {
        return None;
    }
    let c = Connection::open_with_flags(&arq, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    c.busy_timeout(Duration::from_secs(5)).ok()?;
    c.query_row("SELECT COALESCE(mandatario_device_id, ''), COALESCE(mandatario_geracao, 0) FROM conversas WHERE id = ?", [conversa], |r| Ok((r.get(0)?, r.get(1)?))).ok()
}

/// Este computador é o dono do Bastão (vazio também é).
pub(super) fn bastao_e_daqui(dono: &str, local: &str) -> bool {
    dono.trim().is_empty() || dono.trim() == local.trim()
}

/// A bancada fica só nesta máquina: a rede a listou como privada, ou a configuração dela diz `rede_somente_local`.
fn workspace_privado(c: &Connection, snap: &EstadoRedeChatSnapshot, a: &Agente) -> bool {
    if !snap.rede_ativa {
        return false;
    }
    let id: String = c.query_row("SELECT bancada_id FROM agentes WHERE id = ?", [a.id], |r| r.get(0)).unwrap_or_default();
    workspace_privado_por(snap, &a.workspace, &id)
}

/// Como [`bancada_privada`], pelo caminho e pelo `bancada_id` (vazio, se ainda não tem).
pub(super) fn workspace_privado_por(snap: &EstadoRedeChatSnapshot, caminho: &str, workspace_id: &str) -> bool {
    snap.rede_ativa
        && ((!workspace_id.is_empty() && snap.workspaces_privados.contains(workspace_id)) || snap.workspaces_privados.contains(caminho) || somente_local_no_workspace(caminho))
}

fn somente_local_no_workspace(caminho: &str) -> bool {
    let arq = crate::workspace::banco_da(caminho);
    if !arq.exists() {
        return false;
    }
    let Ok(c) = Connection::open_with_flags(&arq, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else { return false };
    c.query_row("SELECT valor FROM sync_meta WHERE chave = 'rede_somente_local'", [], |r| r.get::<_, String>(0)).optional().ok().flatten().is_some_and(|v| v.trim() == "1")
}

const PRIVADA: &str = "Esta conversa pertence a um workspace privado/não publicado na rede.";

/// Um canal só de agentes de bancadas privadas nunca sai da máquina: `privado_local`. Vazio, o geral e os outros não são.
pub(super) fn canal_privado_local(c: &Connection, k: &Canal) -> bool {
    canal_privado_com(c, k, &estado_rede())
}

/// Como [`canal_privado_local`], com o estado da rede já lido (quem confere vários canais lê uma vez só).
pub(super) fn canal_privado_com(c: &Connection, k: &Canal, snap: &EstadoRedeChatSnapshot) -> bool {
    if !snap.rede_ativa || k.especie == "geral" {
        return false;
    }
    // quem já passou pelo canal conta, mesmo que tenha saído ou que a conversa tenha sido apagada: senão tirar o último agente
    // privado (ou apagar a conversa dele) tornaria público, de volta no tempo, o que foi dito ali
    banco::membros_historicos(c, k.id).is_ok_and(|m| !m.is_empty() && m.iter().all(|a| workspace_privado(c, snap, a)))
}

/// Quem vai ser chamado ou convidado (`alvos`) pode entrar neste canal? Com a rede ativa, um agente de bancada privada só fala
/// num canal só de privados (que fica nesta máquina), e um de bancada pública não entra num canal assim. O geral sai da máquina.
/// `canal`: None, o canal que vai nascer. `existentes`: quem já está nele.
pub(super) fn conferir_publicavel(c: &Connection, canal: Option<&Canal>, existentes: &[Agente], alvos: &[Agente]) -> Res<()> {
    let snap = estado_rede();
    if !snap.rede_ativa || alvos.is_empty() {
        return Ok(());
    }
    let geral = canal.is_some_and(|k| k.especie == "geral");
    let privada = |a: &Agente| workspace_privado(c, &snap, a);
    let (privados, publicos): (Vec<&Agente>, Vec<&Agente>) = alvos.iter().partition(|a| privada(a));
    if !privados.is_empty() && (geral || !publicos.is_empty() || !existentes.iter().all(privada)) {
        return Err(Erro::Invalido(PRIVADA.into()));
    }
    // um de bancada pública não entra no canal que não sai da máquina
    if !publicos.is_empty() && !geral && !existentes.is_empty() && existentes.iter().all(privada) {
        return Err(Erro::Invalido(PRIVADA.into()));
    }
    Ok(())
}

/// O que o chat pede ao ator de uma conversa.
pub enum Pedido {
    /// há um chamado para ela no banco
    Chamado,
    /// o Paulo parou ou encerrou este canal: para o turno, se é dele
    Parar { canal: i64 },
    /// o Paulo está escrevendo nesta conversa (`false`: apagou o texto)
    Digitando(bool),
}

/// O que o ator guarda do chat.
#[derive(Default)]
pub struct NoAtor {
    /// pode haver chamado no banco: o relógio procura
    procurar: bool,
    /// o chamado que o turno de agora atende
    atual: Option<Atual>,
    digitando: Option<Instant>,
    /// os pedidos de ajuda desta conversa já foram conferidos com o canal, depois que ela abriu
    conferiu: bool,
    /// o que a tela do chat soube por último: a situação, as permissões que esperam o Paulo, o título e o agente
    contado: (&'static str, Vec<usize>, String, String),
}

struct Atual {
    entrega: texto::Entrega,
    /// onde, nos eventos da conversa, o turno dele começa
    inicio: usize,
    /// até onde as permissões respondidas já foram ditas no canal
    contadas: usize,
    /// pediu ajuda ao Paulo: o que disser daqui até o fim do turno não vai para o canal
    pediu: bool,
}

/// Enquanto o Paulo escreve numa conversa, o chamado espera, até este tempo sem tecla nova.
const DIGITANDO: Duration = Duration::from_secs(120);

/// O que disseram a esta conversa neste turno e no anterior: as mensagens, com quem as escreveu, e as perguntas que o Paulo
/// respondeu. A lista de quem está no canal não vem aqui: estar nela não é alguém ter dito quem chamar.
fn ouviu(eventos: &[Value]) -> Ouviu {
    let (mut o, mut turnos) = (Ouviu::default(), 0);
    for e in eventos.iter().rev() {
        match e["tipo"].as_str() {
            Some("pergunta") if !e["resposta"].is_null() => o.respondida(&escrito(&e["spec"]), &escrito(&e["resposta"])),
            Some("usuario" | "chamado" | "retorno") => {
                o.dito.push_str(&format!("{} {}\n", e["citados"], e["texto"].as_str().unwrap_or("")));
                turnos += 1;
                if turnos == 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    o
}

/// Os textos de um JSON, um por linha.
fn escrito(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(l) => l.iter().map(escrito).collect::<Vec<_>>().join("\n"),
        Value::Object(m) => m.values().map(escrito).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// O que o agente responde quando não tem nada a acrescentar.
pub const CALADO: &str = "[nada a dizer]";

// ---------- o que o Paulo faz ----------

/// O agente deste endereço, se ainda dá para chamar: o endereço é de uma conversa só, e nunca passa a outra.
pub fn chamavel(c: &Connection, workspace: &str, endereco: &str) -> Res<Agente> {
    let mut a = resolver(c, endereco)?;
    if a.is_none() {
        // uma conversa que ninguém listou ainda
        tela::conhecer_todas(c, workspace)?;
        a = resolver(c, endereco)?;
    }
    let a = a.ok_or_else(|| Erro::Invalido(format!("{endereco} não existe")))?;
    // roda em outro computador: a conversa não está aqui para conferir, e o chamado vai por lá
    if a.conversa.is_none() && e_de_outro_computador(c, &a)? {
        return Ok(a);
    }
    let apagada = || Erro::Invalido(format!("A conversa de {endereco} (\"{}\") foi apagada.", a.nome));
    let l = conversas::ler(&tela::da_pasta(&a.workspace)?, a.conversa.ok_or_else(apagada)?).map_err(|e| if matches!(e, Erro::NaoEncontrado(_)) { apagada() } else { e })?;
    // a pasta da bancada é outra, e o número também voltou
    if l.criada_em != a.nascida {
        return Err(apagada());
    }
    if l.arquivada {
        return Err(Erro::Invalido(format!("\"{}\" está arquivada. Tire do arquivo para chamar.", banco::titulo(&l))));
    }
    banco::registrar(c, &a.workspace, &l)
}

/// O agente deste endereço. Um endereço que serve a mais de um agente de máquinas diferentes não escolhe nenhum.
fn resolver(c: &Connection, endereco: &str) -> Res<Option<Agente>> {
    match banco::resolver_endereco(c, endereco)? {
        ResolucaoEndereco::Unico(a) => Ok(Some(a)),
        ResolucaoEndereco::Ambiguo(l) => Err(Erro::Invalido(super::falar::texto_ambiguo(endereco, &l))),
        ResolucaoEndereco::NaoEncontrado => Ok(None),
    }
}

/// A conversa deste agente está em outro computador (e não foi apagada).
pub(super) fn e_de_outro_computador(c: &Connection, a: &Agente) -> Res<bool> {
    let local = sync::device_local(c)?.device_id;
    Ok(c.query_row("SELECT apagado_hlc = '' AND device_id <> '' AND device_id <> ? FROM agentes WHERE id = ?", params![local, a.id], |r| r.get(0))?)
}

fn do_canal(c: &Connection, workspace: &str, k: &Canal, endereco: &str) -> Res<Agente> {
    let dentro = banco::membros(c, k.id)?.iter().any(|a| a.endereco == endereco);
    let a = chamavel(c, workspace, endereco)?;
    if !dentro && (k.especie != "geral" || a.workspace != workspace) {
        return Err(Erro::Invalido(format!("{endereco} não está neste canal")));
    }
    Ok(a)
}

fn citados(l: &[Agente]) -> String {
    let mut l: Vec<String> = l.iter().map(|a| format!("@{}", a.endereco)).collect();
    match l.pop() {
        Some(ultimo) if l.is_empty() => ultimo,
        Some(ultimo) => format!("{} e {ultimo}", l.join(", ")),
        None => String::new(),
    }
}

/// Põe no canal quem ainda não está. Um canal é de uma bancada só enquanto os agentes não falam entre bancadas.
fn por_no_canal(c: &Connection, workspace: &str, canal: i64, enderecos: &[String]) -> Res<Vec<Agente>> {
    let dentro = banco::membros(c, canal)?;
    if dentro.iter().any(|a| a.workspace != workspace) {
        return Err(Erro::Invalido("este canal é de outro workspace".into()));
    }
    let mut novos: Vec<Agente> = vec![];
    for e in enderecos {
        let a = chamavel(c, workspace, e)?;
        if a.workspace != workspace {
            return Err(Erro::Invalido(format!("{e} não é deste workspace")));
        }
        if !dentro.iter().chain(&novos).any(|x| x.id == a.id) {
            novos.push(a);
        }
    }
    // com a rede ativa, quem é de bancada privada só entra num canal que fica nesta máquina
    conferir_publicavel(c, Some(&banco::canal(c, canal)?), &dentro, &novos)?;
    for a in &novos {
        banco::entrar(c, canal, a.id)?;
    }
    Ok(novos)
}

/// O papel da conversa no chat; vazio, tira.
pub fn papel(workspace: &str, l: &conversas::Linha, papel: &str) -> Res<()> {
    if l.pai_id.is_some() {
        return Err(Erro::Invalido("uma tarefa do orquestrador não tem papel no Swarm".into()));
    }
    let conn = conexao(workspace)?;
    let fora = |n: i64| conversas::ler(&conn, n).map_or(true, |l| l.arquivada);
    banco::com(|c| banco::definir_papel(c, &banco::registrar(c, workspace, l)?, papel, fora))?;
    tela::agente_mudou(workspace, l.id);
    Ok(())
}

pub fn criar(workspace: &str, nome: &str, assunto: &str, enderecos: &[String]) -> Res<i64> {
    let nome = nome.trim();
    if nome.is_empty() {
        return Err(Erro::Invalido("o canal precisa de nome".into()));
    }
    let id = banco::com(|c| {
        c.execute("INSERT INTO canais (especie, nome, assunto, criado_em) VALUES ('canal', ?, ?, ?)", params![nome, assunto.trim(), db::agora()])?;
        let id = c.last_insert_rowid();
        let novos = por_no_canal(c, workspace, id, enderecos)?;
        let convidou = if novos.is_empty() { String::new() } else { format!(" e convidou {}", citados(&novos)) };
        banco::dizer(c, id, "aviso", None, &format!("Você criou o canal{convidou}"))?;
        Ok(id)
    })?;
    tela::canal_mudou(id);
    Ok(id)
}

pub fn convidar(workspace: &str, canal: i64, enderecos: &[String]) -> Res<()> {
    banco::com(|c| {
        if banco::aberto(c, canal)?.especie != "canal" {
            return Err(Erro::Invalido("só dá para convidar para um canal".into()));
        }
        let novos = por_no_canal(c, workspace, canal, enderecos)?;
        if !novos.is_empty() {
            banco::dizer(c, canal, "aviso", None, &format!("Você convidou {}", citados(&novos)))?;
        }
        Ok(())
    })?;
    tela::canal_mudou(canal);
    Ok(())
}

pub fn tirar(canal: i64, endereco: &str) -> Res<()> {
    let sai = banco::com(|c| {
        if banco::aberto(c, canal)?.especie != "canal" {
            return Err(Erro::Invalido("só dá para tirar alguém de um canal".into()));
        }
        let a = banco::membros(c, canal)?.into_iter().find(|a| a.endereco == endereco).ok_or_else(|| Erro::Invalido(format!("{endereco} não está neste canal")))?;
        c.execute("UPDATE membros SET saiu_em = ? WHERE canal = ? AND agente = ?", params![db::agora(), canal, a.id])?;
        banco::dizer(c, canal, "aviso", None, &format!("Você tirou @{} do canal", a.endereco))?;
        desistir(c, canal, Some(a.id))?;
        Ok(a)
    })?;
    interromper(canal, vec![sai]);
    // ele podia ser o último que faltava responder, ou o que segurava a fila à espera do Paulo
    cutucar(&[canal], true);
    Ok(())
}

pub fn encerrar(canal: i64, conclusao: &str) -> Res<()> {
    let conclusao = conclusao.trim();
    if conclusao.is_empty() {
        return Err(Erro::Invalido("diga em uma frase o que ficou decidido".into()));
    }
    let membros = banco::com(|c| {
        if banco::aberto(c, canal)?.especie != "canal" {
            return Err(Erro::Invalido("este não se encerra".into()));
        }
        c.execute("UPDATE canais SET encerrado_em = ?, conclusao = ? WHERE id = ?", params![db::agora(), conclusao, canal])?;
        desistir(c, canal, None)?;
        banco::membros(c, canal)
    })?;
    interromper(canal, membros);
    Ok(())
}

/// O Paulo para a troca: quem trabalhava por causa dela para, e ninguém acorda com o que já chegou. Um agente não a
/// recomeça sozinho (`falar`): só o Paulo, aqui ou na conversa dele.
pub fn parar(canal: i64) -> Res<()> {
    let membros = banco::com(|c| {
        let membros = banco::membros(c, canal)?;
        let trabalha = membros.iter().any(|a| tela::trabalha_em(a, canal));
        if desistir(c, canal, None)? || trabalha {
            banco::dizer(c, canal, "aviso", None, "Você parou a troca. Ninguém volta a trabalhar aqui até ser chamado")?;
        }
        c.execute("UPDATE canais SET parado = 1 WHERE id = ?", [canal])?;
        Ok(membros)
    })?;
    interromper(canal, membros);
    Ok(())
}

/// Fecha os chamados do canal (os de um agente só, se vier), e ninguém é acordado pelo que eles já responderam. O pedido
/// de ajuda aberto continua esperando o Paulo. Devolve se havia algum.
fn desistir(c: &Connection, canal: i64, so: Option<i64>) -> Res<bool> {
    let dele = so.map(|a| format!(" AND h.agente = {a}")).unwrap_or_default();
    let mut havia = !banco::fechar(c, &format!("m.canal = {canal}{dele}"), "parado", "")?.is_empty();
    if so.is_none() {
        havia |= c.execute("UPDATE chamados SET lida_em = ?1 WHERE lida_em IS NULL AND mensagem IN (SELECT id FROM mensagens WHERE autor IS NOT NULL AND canal = ?2)", params![db::agora(), canal])? > 0;
        c.execute("UPDATE chamados SET lida_em = ? WHERE lida_em IS NULL AND devolve = ?", params![db::agora(), canal])?;
    }
    Ok(havia)
}

/// Para o turno de quem trabalhava por causa deste canal.
fn interromper(canal: i64, quem: Vec<Agente>) {
    tela::canal_mudou(canal);
    for a in quem {
        if let Some(v) = a.conversa.and_then(|n| viva_se_houver(&a.workspace, n)) {
            let _ = v.cmd.send(Cmd::Chat(Pedido::Parar { canal }));
        }
    }
}

/// Avisa a conversa de que há o que ler; fechada, ela acorda. Quem roda em outro computador não acorda aqui: o chamado dele
/// já está no banco, e vai por lá (`despachar_pendentes`).
pub fn chamar(l: &[Agente]) {
    despachar_pendentes();
    if l.is_empty() {
        return;
    }
    let local = banco::com_sem_sync(|c| Ok(sync::device_local(c)?.device_id)).unwrap_or_default();
    for a in l {
        let Some(n) = a.conversa else { continue };
        if dono_do_bastao(&a.workspace, n).is_some_and(|(dono, _)| !bastao_e_daqui(&dono, &local)) {
            continue;
        }
        if let Ok(v) = obter(&a.workspace, n) {
            let _ = v.cmd.send(Cmd::Chat(Pedido::Chamado));
        }
    }
}

/// Acorda quem esperava respostas que chegaram nestes canais. `fila`: e quem tem chamado esperando neles (um canal que
/// deixou de esperar o Paulo). Quem acorda confere no banco se já é hora.
pub fn cutucar(canais: &[i64], fila: bool) {
    let nestes = canais.iter().map(|k| k.to_string()).collect::<Vec<_>>().join(",");
    let na_fila = if fila { format!("OR a.id IN (SELECT h.agente FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE h.estado = 'fila' AND m.canal IN ({nestes}))") } else { String::new() };
    let l = banco::com(|c| banco::agentes(c, &format!(
        "WHERE a.id IN (SELECT m.autor FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE h.lida_em IS NULL AND h.terminou_em IS NOT NULL AND (m.canal IN ({nestes}) OR h.devolve IN ({nestes}))) {na_fila}"
    ), []));
    match l {
        Ok(l) => chamar(&l),
        Err(e) => eprintln!("atelier: chat, canais {nestes}: {e}"),
    }
}

/// O Paulo fala no canal. `para`: quem a tela disse que ia acordar; vazio, ninguém. `todos`: escreveu @todos, e quem não foi
/// citado pelo nome só acorda se está conectado. `responde`: o pedido de ajuda que a opção clicada responde; escrita, a fala
/// responde a todos os abertos. Quem pediu acorda com ela.
pub fn falar(workspace: &str, canal: i64, texto: &str, para: &[String], todos: bool, responde: Option<i64>) -> Res<i64> {
    let texto = texto.trim();
    if texto.is_empty() {
        return Err(Erro::Invalido("mensagem vazia".into()));
    }
    let (id, chamados, respondeu) = banco::com(|c| {
        let k = banco::aberto(c, canal)?;
        let mut ajudas = banco::ajudas(c, canal)?;
        if let Some(r) = responde {
            ajudas.retain(|a| a.0 == r);
            if ajudas.is_empty() {
                return Err(Erro::Invalido("este pedido já foi respondido".into()));
            }
        }
        let id = banco::dizer(c, canal, "fala", None, texto)?;
        let rede = estado_rede();
        let mut chamados: Vec<Agente> = vec![];
        for (ajuda, autor) in &ajudas {
            c.execute("UPDATE mensagens SET resposta = ? WHERE id = ?", [id, *ajuda])?;
            // arquivado no meio, não acorda; a resposta fica no canal
            if let Ok(a) = chamavel(c, workspace, &banco::agente(c, *autor)?.endereco) {
                chamados.push(a);
            }
        }
        let citados = banco::enderecos(texto);
        for e in para {
            let a = do_canal(c, workspace, &k, e)?;
            if !todos || citados.iter().any(|x| x.0 == e) || tela::conectado(&a) || executor_remoto_online(c, &a, &rede) {
                chamados.push(a);
            }
        }
        chamados.sort_by_key(|a| a.id);
        chamados.dedup_by_key(|a| a.id);
        let membros = banco::membros(c, canal)?;
        let novos: Vec<Agente> = chamados.iter().filter(|a| !ajudas.iter().any(|(_, autor)| *autor == a.id)).cloned().collect();
        conferir_publicavel(c, Some(&k), &membros, &novos)?;
        for a in &chamados {
            banco::entrar(c, canal, a.id)?;
            inserir_chamado(c, id, a.id, None, None)?;
        }
        Ok((id, chamados, !ajudas.is_empty()))
    })?;
    tela::disse(canal, id);
    chamar(&chamados);
    if respondeu {
        cutucar(&[canal], true);
    }
    Ok(id)
}

/// Caminho próprio e blindado para o Companion responder a pedidos de ajuda abertos no Swarm:
/// - exige pedido de ajuda aberto no canal;
/// - exige opt-in explícito (`conversas_companion_permitidas`) na conversa de **cada** agente que será acordado;
/// - recusa explicitamente se o autor da ajuda estiver com `yolo = true` na conversa local;
/// - grava a mensagem com autoria remota estruturada (`Autor::humano_companion_remoto`) e o chamado com
///   `origem_remota = 1`, `autorizado_rpc = 1`, `licenca = 'pede'` e `licenca_teto = 'pede'` (nunca `None`/`yolo`).
pub fn responder_ajuda_companion(
    workspace: &str,
    canal: i64,
    texto: &str,
    mandatario_local_device_id: &str,
    conversas_companion_permitidas: &[String],
    companion_device_id: &str,
    companion_nome: &str,
) -> Res<i64> {
    let texto = texto.trim();
    if texto.is_empty() {
        return Err(Erro::Invalido("mensagem vazia".into()));
    }
    let (id, chamados) = banco::com(|c| {
        let k = banco::aberto(c, canal)?;
        let ajudas = banco::ajudas(c, canal)?;
        if ajudas.is_empty() {
            return Err(Erro::Invalido("não há pedido de ajuda aberto neste canal".into()));
        }
        let chat_local = sync::device_local(c)?.device_id;
        let mand_local = if mandatario_local_device_id.trim().is_empty() {
            chat_local.as_str()
        } else {
            mandatario_local_device_id
        };
        let mut chamados: Vec<(Agente, i64)> = vec![];
        let mut vistos: HashSet<i64> = HashSet::new();
        for (_, autor) in &ajudas {
            if !vistos.insert(*autor) {
                continue;
            }
            let a_raw = banco::agente(c, *autor)?;
            let Some(conv_id) = a_raw.conversa else {
                return Err(Erro::Invalido(
                    "companion não pode acordar agente sem conversa local neste dispositivo".into(),
                ));
            };
            let conn_b = tela::da_pasta(&a_raw.workspace)?;
            let linha = conversas::ler(&conn_b, conv_id).map_err(|_| {
                Erro::Invalido(format!("A conversa de {} foi apagada.", a_raw.endereco))
            })?;
            if linha.criada_em != a_raw.nascida {
                return Err(Erro::Invalido(format!("A conversa de {} foi apagada.", a_raw.endereco)));
            }
            if linha.arquivada {
                return Err(Erro::Invalido(format!(
                    "\"{}\" está arquivada. Tire do arquivo para chamar.",
                    banco::titulo(&linha)
                )));
            }
            if !conversas::eh_mandatario_local(&linha, mand_local) {
                return Err(Erro::Invalido(
                    "este dispositivo não detém o Bastão da conversa que pediu ajuda".into(),
                ));
            }
            if let Ok(raiz_id) = conversas::raiz_da_arvore(&conn_b, conv_id)
                && raiz_id != conv_id
                && let Ok(raiz) = conversas::ler(&conn_b, raiz_id)
                && !conversas::eh_mandatario_local(&raiz, mand_local)
            {
                return Err(Erro::Invalido(
                    "este dispositivo não detém o Bastão da conversa que pediu ajuda".into(),
                ));
            }
            let conv_uuid = if !linha.uuid.is_empty() {
                linha.uuid.clone()
            } else {
                c.query_row("SELECT conversa_uuid FROM agentes WHERE id = ?", [a_raw.id], |r| r.get(0))
                    .unwrap_or_default()
            };
            if conv_uuid.is_empty() || !conversas_companion_permitidas.iter().any(|u| u == &conv_uuid) {
                return Err(Erro::Invalido(
                    "companion_sem_opt_in: esta conversa não habilitou resposta remota pelo companion".into(),
                ));
            }
            if linha.yolo {
                return Err(Erro::Invalido(
                    "yolo_proibido: companion não pode acordar conversa em modo YOLO".into(),
                ));
            }
            let a = chamavel(c, workspace, &a_raw.endereco)?;
            chamados.push((a, linha.mandatario_geracao));
        }
        chamados.sort_by_key(|(a, _)| a.id);
        let membros = banco::membros(c, canal)?;
        let agentes_chamados: Vec<Agente> = chamados.iter().map(|(a, _)| a.clone()).collect();
        conferir_publicavel(c, Some(&k), &membros, &[])?;

        let autor_remoto = crate::sync::identidade::Autor::humano_companion_remoto(
            companion_device_id,
            companion_nome,
        );
        let autor_json = sync::json(&autor_remoto)?;
        let id = banco::dizer_com_autor_json(c, canal, "fala", None, texto, &autor_json)?;
        for (ajuda, _) in &ajudas {
            c.execute("UPDATE mensagens SET resposta = ? WHERE id = ?", [id, *ajuda])?;
        }
        for (a, geracao) in &chamados {
            banco::entrar(c, canal, a.id)?;
            c.execute(
                "INSERT INTO chamados (mensagem, agente, devolve, licenca, executor_device_id, executor_geracao, licenca_teto, origem_remota, autorizado_rpc)
                 VALUES (?, ?, NULL, 'pede', ?, ?, 'pede', 1, 1)",
                params![id, a.id, chat_local, geracao],
            )?;
        }
        Ok((id, agentes_chamados))
    })?;
    tela::disse(canal, id);
    chamar(&chamados);
    cutucar(&[canal], true);
    Ok(id)
}

/// O app fechou antes da resposta, e o Paulo chama de novo. `aviso`: a mensagem do canal que conta isso.
pub fn de_novo(workspace: &str, canal: i64, aviso: i64) -> Res<()> {
    let (a, avisos) = banco::com(|c| {
        banco::aberto(c, canal)?;
        let autor: Option<i64> = c.query_row("SELECT autor FROM mensagens WHERE id = ? AND canal = ?", [aviso, canal], |r| r.get(0)).optional()?.flatten();
        let autor = match autor { Some(a) if banco::da_para_repetir(c, aviso)? => a, _ => return Err(Erro::Invalido("este chamado já foi refeito".into())) };
        let a = chamavel(c, workspace, &banco::agente(c, autor)?.endereco)?;
        let avisos: Vec<i64> = c.prepare("SELECT id FROM mensagens WHERE canal = ? AND autor = ? AND especie = 'aviso'")?.query_map([canal, a.id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let avisos = avisos.into_iter().filter(|m| banco::da_para_repetir(c, *m).unwrap_or(false)).collect::<Vec<_>>();
        let reabertos = banco::repetir(c, canal, a.id)?;
        reabrir_no_executor(c, &a, &reabertos)?;
        Ok((a, avisos))
    })?;
    // o botão sai dos avisos
    avisos.into_iter().for_each(|m| tela::disse(canal, m));
    chamar(&[a]);
    Ok(())
}

/// A conversa foi arquivada: sai do chat, e o que ela ainda ia responder não vem mais.
pub fn conversa_arquivada(workspace: &str, conversa: i64) {
    let r = banco::com(|c| {
        let Some(a) = banco::da_conversa(c, workspace, conversa)? else { return Ok(None) };
        Ok(Some((banco::fechar(c, &format!("h.agente = {}", a.id), "parado", "Você arquivou a conversa antes da resposta de")?, a)))
    });
    match r {
        Ok(Some((canais, a))) => {
            canais.iter().for_each(|k| interromper(*k, vec![a.clone()]));
            cutucar(&canais, false);
        }
        Ok(None) => {}
        Err(e) => eprintln!("atelier: chat, conversa {conversa} arquivada: {e}"),
    }
}

/// A conversa foi apagada. O número dela pode voltar em outra; o endereço, não.
pub fn conversa_apagada(workspace: &str, conversa: i64) {
    let r = banco::com(|c| {
        let Some(a) = banco::da_conversa(c, workspace, conversa)? else { return Ok(None) };
        let canais = banco::soltar(c, &a)?;
        Ok(Some((banco::agente(c, a.id)?, canais)))
    });
    match r {
        Ok(Some((a, canais))) => {
            tela::agente_saiu(&a);
            canais.iter().copied().for_each(tela::canal_mudou);
            cutucar(&canais, true);
        }
        Ok(None) => {}
        Err(e) => eprintln!("atelier: chat, conversa {conversa} apagada: {e}"),
    }
}

/// A conversa tem o que fazer ou o que esperar no chat: um chamado para ela sem fim, ou um que ela fez e ainda não leu a
/// resposta. Sem conseguir ler, vale que sim.
pub fn pendente(workspace: &str, conversa: i64) -> bool {
    banco::com(|c| {
        let Some(a) = banco::da_conversa(c, workspace, conversa)? else { return Ok(false) };
        Ok(c.query_row(
            "SELECT EXISTS (SELECT 1 FROM chamados h JOIN mensagens m ON m.id = h.mensagem \
             WHERE (h.agente = ?1 AND h.estado IN ('fila', 'lendo', 'esperando')) OR (m.autor = ?1 AND h.lida_em IS NULL))",
            [a.id], |r| r.get(0),
        )?)
    })
    .unwrap_or(true)
}

// ---------- o ator ----------

/// Como um turno de chamado acaba.
#[derive(Debug, PartialEq)]
enum Fim {
    Respondeu(String),
    Calado,
    Falhou(String),
    /// uma mensagem do Paulo furou a vez: o chamado volta para a fila
    Furado,
    /// o Paulo parou a conversa
    Parado,
    /// pediu ajuda ao Paulo: quem o chamou continua esperando
    Pediu,
}

/// `eventos`: os do turno. `furou`: foi interrompido por uma mensagem do Paulo.
fn como_acabou(motivo: &str, eventos: &[Value], furou: bool) -> Fim {
    let ultimo = |tipo: &str| eventos.iter().rev().find(|e| e["tipo"] == tipo && e["pai"].is_null()).and_then(|e| e["texto"].as_str()).unwrap_or("").trim().to_string();
    let texto = ultimo("texto");
    match motivo {
        "cancelled" if furou => Fim::Furado,
        "cancelled" => Fim::Parado,
        "erro" => Fim::Falhou(ultimo("aviso")),
        _ if texto == CALADO => Fim::Calado,
        _ if !texto.is_empty() => Fim::Respondeu(texto),
        "end_turn" => Fim::Calado,
        _ => Fim::Falhou(ultimo("aviso")),
    }
}

/// O que o Paulo respondeu a uma permissão; None se ela acabou sem resposta dele.
fn permitiu(permissao: &Value) -> Option<bool> {
    let o = permissao["opcoes"].as_array()?.iter().find(|o| o["id"] == permissao["resposta"])?;
    Some(!o["tipo"].as_str().unwrap_or("").starts_with("reject"))
}

impl Ator {
    pub(in super::super) fn em_chamado(&self) -> bool {
        self.chat.atual.is_some()
    }

    /// O canal em que a última mensagem deste turno vai aparecer. None: ela fica na conversa, para o Paulo, mesmo que o turno
    /// tenha começado com respostas de outros agentes.
    pub(in super::super) fn responde_em(&self) -> Option<i64> {
        self.chat.atual.as_ref()?.entrega.destino
    }

    /// O que este turno pode fazer: o que a conversa pode ou, chamada por outro agente, o que ele podia, se for menos.
    pub(in super::super) fn licenca(&self) -> Licenca {
        let dela = self.q(|q| if q.linha.estado["planejar"] == true { Licenca::Planeja } else if q.linha.yolo { Licenca::Yolo } else { Licenca::Pede });
        match self.chat.atual.as_ref() {
            Some(a) => licenca_efetiva(dela, a.entrega.licenca, a.entrega.remota),
            None => dela,
        }
    }

    /// A permissão com que o agente tem de estar aberto. A de planejar é um modo da sessão: não conta aqui. Um chamado de outro
    /// computador nunca abre o agente em YOLO, mesmo que esta conversa seja YOLO.
    pub(in super::super) fn com_yolo(&self) -> bool {
        self.q(|q| q.linha.yolo) && self.chat.atual.as_ref().is_none_or(|a| !a.entrega.remota && a.entrega.licenca.is_none_or(|l| l == Licenca::Yolo))
    }

    /// O turno de agora veio de outro computador: não vale aprovação automática de antes (YOLO, "sempre permitir").
    pub(in super::super) fn turno_remoto(&self) -> bool {
        self.chat.atual.as_ref().is_some_and(|a| a.entrega.remota)
    }

    /// O turno de agora é de outro computador, com o teto `planeja`: sem o modo Planejar ligado, ele não roda.
    pub(in super::super) fn exige_planeja(&self) -> bool {
        self.chat.atual.as_ref().is_some_and(|a| a.entrega.remota && a.entrega.licenca == Some(Licenca::Planeja))
    }

    pub(in super::super) async fn pedido_do_chat(&mut self, p: Pedido) {
        match p {
            Pedido::Chamado => self.chat.procurar = true,
            Pedido::Parar { canal } => {
                self.conferir_ajudas();
                if self.chat.atual.as_ref().is_some_and(|a| a.entrega.canal == canal || a.entrega.destino == Some(canal)) {
                    self.parar().await;
                }
            }
            Pedido::Digitando(sim) => self.chat.digitando = sim.then(Instant::now),
        }
    }

    /// A cada batida do relógio: conta à tela do chat se a situação mudou e, com a conversa parada, solta o próximo chamado.
    pub(in super::super) async fn cuidar_do_chat(&mut self) {
        if self.filha() {
            return;
        }
        if !self.chat.conferiu {
            self.chat.conferiu = true;
            self.conferir_ajudas();
        }
        self.contar_situacao();
        if self.turno.is_some() || self.q(|q| q.trabalhando || q.iniciando) {
            return;
        }
        // o turno sumiu sem fim: o Paulo trocou o agente, voltou a conversa ou a encerrou no meio
        if self.em_chamado() {
            self.chamado_acabou("cancelled");
        }
        if !self.chat.procurar || !self.permissoes.is_empty() || !self.formularios.is_empty() || self.chat.digitando.is_some_and(|t| t.elapsed() < DIGITANDO) {
            return;
        }
        // o Bastão é de outro computador: o chamado espera por lá, intocado (nunca vira `lendo`, nunca `falhou`)
        if self.verificar_mandatario_local().is_err() {
            return;
        }
        // a ajuda que o Paulo acabou de responder já não é pergunta em aberto
        self.conferir_ajudas();
        let pergunta = self.q(|q| tela::pergunta_aberta(&q.eventos));
        let (nascida, sessao) = self.q(|q| (q.linha.criada_em.clone(), q.linha.sessao.clone()));
        // abrir com menos permissão fecha o agente, e com ele o que deixou rodando: o chamado espera aquilo acabar
        let so_yolo = self.yolo_vivo && self.em_segundo_plano();
        let entrega = match banco::com(|c| texto::proxima(c, &self.workspace, self.id, &nascida, sessao.as_deref(), pergunta, so_yolo)) {
            Ok(Some(e)) => e,
            Ok(None) => {
                self.chat.procurar = so_yolo;
                return;
            }
            Err(e) => {
                self.chat.procurar = false;
                eprintln!("atelier: chat, conversa {}: {e}", self.id);
                return;
            }
        };
        let (texto, evento) = (entrega.texto.clone(), entrega.evento.clone());
        tela::canal_mudou(entrega.canal);
        self.chat.atual = Some(Atual { entrega, inicio: self.q(|q| q.eventos.len()), contadas: 0, pediu: false });
        self.enviar(texto, vec![], false, Some(evento)).await;
        if self.turno.is_none() {
            self.chamado_acabou("erro");
        }
        self.contar_situacao();
    }

    fn contar_situacao(&mut self) {
        // a tarefa do orquestrador não está no chat
        if self.filha() {
            return;
        }
        self.contar_respostas();
        let mut permissoes: Vec<usize> = self.permissoes.keys().copied().collect();
        permissoes.sort();
        let (titulo, agente) = self.q(|q| (q.linha.titulo.clone(), q.linha.agente.clone()));
        let agora = (tela::situacao(&self.viva), permissoes, titulo, agente);
        if agora != self.chat.contado {
            self.chat.contado = agora;
            tela::agente_mudou(&self.workspace, self.id);
            if let Some(a) = &self.chat.atual {
                canais_mudaram(&a.entrega);
            }
        }
    }

    /// O cartão de cada pedido de ajuda na conversa acompanha o do canal: respondido lá, ou sem efeito (encerrado, tirado).
    fn conferir_ajudas(&mut self) {
        let abertas: Vec<(usize, i64)> = self.q(|q| q.eventos.iter().enumerate().filter(|(_, e)| e["tipo"] == "pergunta" && e["resposta"].is_null()).filter_map(|(i, e)| Some((i, e["mensagem"].as_i64()?))).collect());
        for (i, mensagem) in abertas {
            if let Ok(Ok(fim)) = banco::com(|c| banco::fim_da_ajuda(c, mensagem)) {
                self.mudar_evento(i, |e| e["resposta"] = serde_json::json!(fim.unwrap_or_default()));
            }
        }
    }

    /// `perguntar` num turno que responde num canal: a pergunta vai para lá, com o que o agente explicou antes dela, e a troca
    /// espera o Paulo.
    pub(in super::super) fn pedir_ajuda(&mut self, canal: i64, spec: Value) -> Result<Value, String> {
        let Some(a) = &self.chat.atual else { return Err("este turno não é de um canal".into()) };
        let (inicio, agente, ja_pediu) = (a.inicio, a.entrega.agente, a.pediu);
        let antes = self.q(|q| q.eventos[inicio..].iter().rev().find(|e| e["tipo"] == "texto" && e["pai"].is_null()).and_then(|e| e["texto"].as_str()).unwrap_or("").trim().to_string());
        let mut pergunta = spec["pergunta"].as_str().unwrap_or("").trim().to_string();
        // várias de uma vez: no canal a resposta é escrita, então vão numeradas, com as opções ditas
        if let Some(l) = spec["perguntas"].as_array() {
            pergunta = l.iter().enumerate().map(|(i, p)| {
                let opcoes: Vec<&str> = p["opcoes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let opcoes = if opcoes.is_empty() { String::new() } else { format!(" ({})", opcoes.join(" · ")) };
                format!("{}. {}{opcoes}", i + 1, p["pergunta"].as_str().unwrap_or("").trim())
            }).collect::<Vec<_>>().join("\n");
        }
        if let Some(d) = spec["detalhe"].as_str().filter(|d| !d.trim().is_empty()) {
            pergunta.push_str(&format!("\n\n{d}"));
        }
        let (contexto, ajuda, titulo) = banco::com(|c| {
            let k = banco::aberto(c, canal)?;
            let contexto = if antes.is_empty() || ja_pediu { None } else { Some(banco::dizer(c, canal, "fala", Some(agente), &antes)?) };
            let ajuda = banco::dizer(c, canal, "ajuda", Some(agente), &pergunta)?;
            c.execute("UPDATE mensagens SET opcoes = ? WHERE id = ?", params![spec["opcoes"].as_array().map(|l| serde_json::json!(l).to_string()), ajuda])?;
            Ok((contexto, ajuda, k.titulo().to_string()))
        }).map_err(|e| e.to_string())?;
        contexto.into_iter().chain([ajuda]).for_each(|m| tela::disse(canal, m));
        if let Some(a) = &mut self.chat.atual {
            a.pediu = true;
        }
        self.corrente = None;
        let quem = self.agente_vivo.clone();
        self.novo_evento(serde_json::json!({ "tipo": "pergunta", "agente": quem, "spec": spec, "resposta": null, "canal": canal, "nome": titulo, "mensagem": ajuda }));
        self.mandar(serde_json::json!({ "op": "fim", "motivo": "pergunta", "chamado": true }));
        Ok(serde_json::json!("Pedido de ajuda mostrado ao Paulo no canal. Encerre o turno agora e aguarde: o que você disser daqui em diante não vai para o canal, e a resposta dele acorda você."))
    }

    /// `chat` e `falar`: o agente desta conversa fala com os outros.
    pub(in super::super) fn no_chat(&mut self, nome: &str, a: &Value) -> Result<Value, String> {
        if self.filha() {
            return Err("uma tarefa do orquestrador não participa do Swarm: devolva no relato o que precisa".into());
        }
        let linha = self.q(|q| q.linha.clone());
        let r = match nome {
            "chat" => super::falar::quem_esta(&self.workspace, &linha, a),
            _ => super::falar::falar(&self.workspace, &linha, self.em_chamado(), self.responde_em(), self.licenca(), self.turno_remoto(), &self.q(|q| ouviu(&q.eventos)), a),
        };
        r.map(Value::String).map_err(|e| e.to_string())
    }

    /// As permissões que o Paulo respondeu, no canal ou na conversa, ficam ditas no canal do chamado.
    fn contar_respostas(&mut self) {
        let Some(a) = &self.chat.atual else { return };
        let novas: Vec<(usize, bool, String)> = self.q(|q| {
            q.eventos.iter().enumerate().skip(a.inicio.max(a.contadas)).filter(|(_, e)| e["tipo"] == "permissao")
                .map_while(|(i, e)| permitiu(e).map(|sim| (i, sim, e["titulo"].as_str().unwrap_or("").to_string()))).collect()
        });
        let (canal, agente) = (a.entrega.destino.unwrap_or(a.entrega.canal), a.entrega.agente);
        for (i, sim, titulo) in novas {
            let verbo = if sim { "permitiu" } else { "não permitiu" };
            if let Ok(m) = banco::com(|c| banco::dizer(c, canal, "aviso", None, &format!("Você {verbo} a @{}: {titulo}", banco::agente(c, agente)?.endereco))) {
                tela::disse(canal, m);
            }
            if let Some(a) = &mut self.chat.atual {
                a.contadas = i + 1;
            }
        }
    }

    /// O fim do turno passa na frente do que o agente disse logo antes dele: num chamado (a resposta do canal) e numa
    /// tarefa do orquestrador (o relato), a última mensagem é o resultado, e tem de estar lida.
    pub(in super::super) async fn ouvir_o_resto(&mut self) {
        while self.em_chamado() || self.filha() {
            let Some(Ok(e)) = self.entrada.as_mut().map(|r| r.try_recv()) else { return };
            self.do_agente(e).await;
        }
    }

    /// Acabou um turno. Se era de um chamado, a resposta vai para o canal. Depois de um Parar, a conversa não emenda um
    /// chamado: ele espera o próximo turno dela, ou um chamado novo.
    pub(in super::super) fn chamado_acabou(&mut self, motivo: &str) {
        self.contar_situacao();
        let furou = self.q(|q| q.fila.first().is_some_and(|m| m["empurrada"] == true));
        // o Paulo parou a conversa: ela não espera mais as respostas que pediu
        if motivo == "cancelled" && !furou {
            let _ = banco::com(|c| Ok(c.execute(
                "UPDATE chamados SET lida_em = ? WHERE lida_em IS NULL AND mensagem IN (SELECT m.id FROM mensagens m JOIN agentes a ON a.id = m.autor WHERE a.bancada = ? AND a.conversa = ?)",
                params![db::agora(), self.workspace, self.id],
            )?));
        }
        let Some(a) = self.chat.atual.take() else {
            self.chat.procurar = motivo != "cancelled";
            return;
        };
        let fim = match self.q(|q| como_acabou(motivo, q.eventos.get(a.inicio..).unwrap_or_default(), furou)) {
            Fim::Respondeu(_) | Fim::Calado if a.pediu => Fim::Pediu,
            f => f,
        };
        let licenca = a.entrega.licenca.map_or(self.licenca(), |l| l.min(self.licenca()));
        let sessao = self.q(|q| q.linha.sessao.clone());
        let chute = match (&fim, a.entrega.destino) {
            (Fim::Respondeu(t), Some(d)) => citados_no_chute(&self.workspace, a.entrega.agente, d, t, &self.q(|q| ouviu(&q.eventos))),
            _ => Ok(vec![]),
        };
        let valia = match chute.and_then(|chute| banco::com(|c| entregar(c, &a.entrega, &fim, &chute, licenca, sessao.as_deref()))) {
            Ok(r) => {
                if let Some((canal, m)) = r.mensagem {
                    [Some(m), r.aviso].into_iter().flatten().for_each(|m| tela::disse(canal, m));
                }
                canais_mudaram(&a.entrega);
                // o cartão na conversa leva à resposta no canal
                if let (Fim::Respondeu(_), Some((_, m))) = (&fim, r.mensagem) {
                    self.mudar_evento(a.inicio, |e| e["resposta"] = serde_json::json!(m));
                }
                chamar(&r.chamados);
                let canais: Vec<i64> = [Some(a.entrega.canal), a.entrega.destino].into_iter().flatten().collect();
                cutucar(&canais, false);
                if r.falta {
                    // um deles demora: passado o prazo, quem chamou acorda com o que houver
                    tokio::spawn(async move {
                        tokio::time::sleep(texto::PRAZO).await;
                        let _ = tokio::task::spawn_blocking(move || cutucar(&canais, false)).await;
                    });
                }
                r.valia
            }
            Err(e) => {
                eprintln!("atelier: chat, resposta da conversa {}: {e}", self.id);
                false
            }
        };
        // parado pelo canal, os chamados dos outros canais seguem
        self.chat.procurar = fim != Fim::Parado || !valia;
    }
}

fn canais_mudaram(e: &texto::Entrega) {
    tela::canal_mudou(e.canal);
    if let Some(d) = e.destino.filter(|d| *d != e.canal) {
        tela::canal_mudou(d);
    }
}

/// O pedido de permissão é para usar o próprio chat? Num chamado ele passa sozinho: senão, falar ou pedir ajuda viraria outro
/// pedido. O nome tem de ser só o da ferramenta: um comando com esse texto no meio não passa. `evento`: o da ferramenta que
/// pede; o Antigravity só diz nele de que servidor ela é.
pub fn do_chat(pedido: &Value, evento: &Value) -> bool {
    let uma = |f: &str| matches!(f, "chat" | "falar" | "perguntar");
    if evento["nome"] == "call_mcp_tool" {
        let entrada: Value = evento["entrada"].as_str().and_then(|e| serde_json::from_str(e).ok()).unwrap_or_default();
        return entrada["ServerName"] == "atelier-conversa" && entrada["ToolName"].as_str().is_some_and(uma);
    }
    pedido["kind"] != "execute" && [&pedido["name"], &pedido["_meta"]["claudeCode"]["toolName"], &pedido["title"]].into_iter().filter_map(Value::as_str).any(|n| {
        let n = n.trim().trim_start_matches("Tool: ").trim_start_matches("mcp__").replace('-', "_");
        n.strip_prefix("atelier_conversa").is_some_and(|f| uma(f.trim_start_matches(['_', '.', '/', ':'])))
    })
}

#[derive(Default)]
struct Entregue {
    /// `false`: o canal já tinha desistido deste turno (Parar, encerrar), e nada foi publicado
    valia: bool,
    /// o canal e a mensagem que foi para ele
    mensagem: Option<(i64, i64)>,
    /// depois dela: quem foi citado e não foi chamado
    aviso: Option<i64>,
    /// quem a resposta citou
    chamados: Vec<Agente>,
    /// quem chamou ainda espera outros
    falta: bool,
}

/// Grava como o turno acabou, publica a última mensagem e chama quem ela cita, menos os de `chute`.
fn entregar(c: &Connection, e: &texto::Entrega, fim: &Fim, chute: &[i64], licenca: Licenca, sessao: Option<&str>) -> Res<Entregue> {
    let em = |l: &[i64]| l.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let chamados = em(&e.chamados);
    let valia = if e.chamados.is_empty() {
        // acordou com respostas: vale enquanto o canal a que responde não foi parado
        match e.destino { Some(d) => { let k = banco::canal(c, d)?; !k.parado && k.encerrado_em.is_none() } None => true }
    } else {
        c.query_row(&format!("SELECT COUNT(*) FROM chamados WHERE id IN ({chamados}) AND estado = 'lendo'"), [], |r| r.get::<_, i64>(0))? > 0
    };
    if !valia {
        return Ok(Entregue::default());
    }
    if *fim == Fim::Furado {
        c.execute(&format!("UPDATE chamados SET estado = 'fila', tentativa = tentativa + 1, comecou_em = NULL WHERE id IN ({chamados})"), [])?;
        c.execute(&format!("UPDATE chamados SET lida_em = NULL WHERE id IN ({})", em(&e.respostas)), [])?;
        return Ok(Entregue { valia, ..Default::default() });
    }
    if matches!(fim, Fim::Respondeu(_) | Fim::Calado | Fim::Pediu) {
        e.lido(c, sessao)?;
    }
    let Some(destino) = e.destino else { return Ok(Entregue { valia, ..Default::default() }) };
    let quem = format!("@{}", banco::agente(c, e.agente)?.endereco);
    // chamou alguém para poder responder, e ainda espera: o que disse agora não é o fim
    let espera = *fim == Fim::Pediu || c.query_row(
        "SELECT EXISTS (SELECT 1 FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE m.autor = ? AND h.devolve = ? AND h.lida_em IS NULL AND h.estado IN ('fila', 'lendo', 'esperando'))",
        [e.agente, destino], |r| r.get(0),
    )?;
    let (estado, mensagem) = match fim {
        Fim::Respondeu(t) => ("respondido", Some(banco::dizer(c, destino, "fala", Some(e.agente), t)?)),
        Fim::Calado => ("calado", None),
        Fim::Pediu | Fim::Furado => ("esperando", None),
        Fim::Falhou(m) => ("falhou", Some(banco::dizer(c, destino, "aviso", Some(e.agente), &format!("{quem} não conseguiu responder. {}", cortar(m, 500)))?)),
        Fim::Parado => ("parado", Some(banco::dizer(c, destino, "aviso", None, &format!("Você parou {quem} antes da resposta"))?)),
    };
    let resposta = mensagem.filter(|_| matches!(fim, Fim::Respondeu(_)));
    let (citados, em_duvida) = match (fim, resposta) {
        (Fim::Respondeu(t), Some(m)) => citados_na_resposta(c, e, destino, m, t, chute, licenca)?,
        _ => Default::default(),
    };
    let aviso = if em_duvida.is_empty() { None } else {
        let quem = em_duvida.iter().map(|a| format!("@{}", a.endereco)).collect::<Vec<_>>().join(" e ");
        let nao = if em_duvida.len() > 1 { "não foram chamados" } else { "não foi chamado" };
        Some(banco::dizer(c, destino, "aviso", None, &format!("{quem} {nao}: há mais de um agente com esse nome. Para chamar, escreva @ e escolha na lista."))?)
    };
    let aberto = espera && matches!(estado, "respondido" | "calado" | "esperando");
    c.execute(
        &format!("UPDATE chamados SET estado = ?, resposta = ?, terminou_em = ? WHERE id IN ({chamados})"),
        params![if aberto { "esperando" } else { estado }, resposta, (!aberto).then(db::agora)],
    )?;
    if !aberto {
        // os que esperavam por este fim acabam juntos; calado, vale o que ele já tinha dito
        c.execute(
            "UPDATE chamados SET estado = IIF(?1 = 'calado' AND resposta IS NOT NULL, 'respondido', ?1), resposta = COALESCE(?2, resposta), terminou_em = ?3 \
             WHERE agente = ?4 AND estado = 'esperando' AND mensagem IN (SELECT id FROM mensagens WHERE canal = ?5)",
            params![estado, resposta, db::agora(), e.agente, destino],
        )?;
    }
    // citado na resposta, quem chamou já acorda com ela: não acorda de novo
    let (lidas, atendidas) = (em(&citados.iter().map(|a| a.id).collect::<Vec<_>>()), resposta.unwrap_or(0));
    c.execute(&format!("UPDATE chamados SET lida_em = ? WHERE resposta = ? AND lida_em IS NULL AND estado <> 'esperando' AND mensagem IN (SELECT id FROM mensagens WHERE autor IN ({lidas}))"), params![db::agora(), atendidas])?;
    let falta = c.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM chamados h WHERE h.estado IN ('fila', 'lendo') AND h.mensagem IN (SELECT h.mensagem FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE h.id IN ({chamados}) AND m.autor IS NOT NULL))"),
        [], |r| r.get(0),
    )?;
    Ok(Entregue { valia, mensagem: mensagem.map(|m| (destino, m)), aviso, chamados: citados, falta })
}

/// Os que a resposta cita sem que ninguém tenha dito ao agente qual é, havendo outro de mesmo nome: a mesma regra de `falar`.
fn citados_no_chute(workspace: &str, agente: i64, canal: i64, texto: &str, ouviu: &Ouviu) -> Res<Vec<i64>> {
    let (eu, citados) = banco::com(|c| {
        let citados = banco::enderecos(texto).into_iter().filter_map(|(e, _)| banco::do_endereco(c, e).transpose()).collect::<Res<Vec<_>>>()?;
        Ok((banco::agente(c, agente)?, citados))
    })?;
    let mut l = vec![];
    for a in citados {
        if !super::falar::no_chute(workspace, &eu, Some(canal), ouviu, &a)?.is_empty() {
            l.push(a.id);
        }
    }
    Ok(l)
}

/// Quem a resposta cita e está no canal é chamado por ela. O resto é só menção: a resposta já foi dita, e não há a quem recusar.
/// Quem chamou a partir da própria conversa (`devolve` vazio) e espera esta resposta também fica de fora: ele acorda com ela,
/// em `respostas`, para contar o resultado ao Paulo; um chamado de canal o faria escrever só `[nada a dizer]`.
/// Devolve os chamados e os que, citados no chute, não foram.
fn citados_na_resposta(c: &Connection, e: &texto::Entrega, canal: i64, mensagem: i64, texto: &str, chute: &[i64], licenca: Licenca) -> Res<(Vec<Agente>, Vec<Agente>)> {
    let eu = banco::agente(c, e.agente)?;
    let respondidos = e.chamados.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let esperam: Vec<i64> = c.prepare(&format!("SELECT DISTINCT m.autor FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE h.id IN ({respondidos}) AND h.devolve IS NULL AND m.autor IS NOT NULL"))?
        .query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let membros = banco::membros(c, canal)?;
    // um turno que veio de outro computador não dá a quem chama dali o que ele mesmo não tem: os que ele chamar herdam a origem e o teto
    let herda = heranca_do_turno(c, e, licenca)?;
    let (mut l, mut em_duvida): (Vec<Agente>, Vec<Agente>) = Default::default();
    for (endereco, _) in banco::enderecos(texto) {
        if endereco == eu.endereco || !membros.iter().any(|a| a.endereco == endereco && a.workspace == eu.workspace) || l.iter().chain(&em_duvida).any(|a| a.endereco == endereco) {
            continue;
        }
        let Ok(a) = chamavel(c, &eu.workspace, endereco) else { continue };
        if esperam.contains(&a.id) {
            continue;
        }
        if chute.contains(&a.id) {
            em_duvida.push(a);
        } else {
            chamado_de_agente(c, mensagem, a.id, Some(canal), licenca, herda)?;
            l.push(a);
        }
    }
    Ok((l, em_duvida))
}

/// O teto que os chamados feitos por um turno herdam, se o turno veio de outro computador (`origem_remota`) ou tem teto gravado:
/// `planeja` se o turno é de planejar, senão `pede`. Turno do Paulo ou de chamado daqui: None.
pub(super) fn heranca_do_turno(c: &Connection, e: &texto::Entrega, licenca: Licenca) -> Res<Option<LicencaRemota>> {
    let ids = e.chamados.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let do_banco: Vec<(i64, String)> = c.prepare(&format!("SELECT origem_remota, licenca_teto FROM chamados WHERE id IN ({ids})"))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    if !e.remota && !do_banco.iter().any(|(origem, teto)| *origem != 0 || !teto.is_empty()) {
        return Ok(None);
    }
    let planeja = licenca == Licenca::Planeja || e.licenca == Some(Licenca::Planeja) || do_banco.iter().any(|(_, teto)| LicencaRemota::parse(teto) == Some(LicencaRemota::Planeja));
    Ok(Some(if planeja { LicencaRemota::Planeja } else { LicencaRemota::Pede }))
}

/// `herda`: o turno de quem chama veio de outro computador, e o chamado nasce com a mesma origem e o teto dele.
pub fn chamado_de_agente(c: &Connection, mensagem: i64, agente: i64, devolve: Option<i64>, licenca: Licenca, herda: Option<LicencaRemota>) -> Res<()> {
    inserir_chamado_herdando(c, mensagem, agente, devolve, Some(licenca), herda)
}

/// Onde o agente roda: no computador que tem o Bastão da conversa dele (`(computador, geração)`). Sem conversa aqui, no que o
/// diretório diz ser o dono dele. Sem nada disso, aqui.
fn executor_do(c: &Connection, a: &Agente, local: &str) -> Res<(String, i64)> {
    if let Some(n) = a.conversa {
        return Ok(match dono_do_bastao(&a.workspace, n) {
            Some((dono, geracao)) if !dono.trim().is_empty() => (dono, geracao),
            Some((_, geracao)) => (local.into(), geracao),
            None => (local.into(), 0),
        });
    }
    let dono: String = c.query_row("SELECT device_id FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?;
    Ok((if dono.is_empty() { local.into() } else { dono }, 0))
}

/// Grava o chamado. Daqui, nasce na fila com este computador como executor. De outro computador, fica passivo (o executor o
/// lê quando o diário chegar), com o teto de licença que ele pode ter (`pede` ou `planeja`, nunca `yolo`), sem acordar ninguém.
/// `licenca`: o que quem chamou podia fazer; None, o Paulo.
pub(super) fn inserir_chamado(c: &Connection, mensagem: i64, agente: i64, devolve: Option<i64>, licenca: Option<Licenca>) -> Res<()> {
    inserir_chamado_herdando(c, mensagem, agente, devolve, licenca, None)
}

/// Como [`inserir_chamado`]. `herda`: quem chama está num turno que veio de outro computador, e o chamado que roda aqui nasce
/// `origem_remota` com o teto dele: nunca volta a valer o que o Paulo deu a esta conversa ("sempre permitir", YOLO). Já veio
/// autorizado: foi o RPC que pôs o turno de quem chamou para rodar aqui.
fn inserir_chamado_herdando(c: &Connection, mensagem: i64, agente: i64, devolve: Option<i64>, licenca: Option<Licenca>, herda: Option<LicencaRemota>) -> Res<()> {
    let a = banco::agente(c, agente)?;
    let local = sync::device_local(c)?.device_id;
    let (executor, geracao) = executor_do(c, &a, &local)?;
    let texto = licenca.map(Licenca::texto);
    if executor == local {
        // daqui, e para uma conversa daqui: já nasce autorizado
        c.execute(
            "INSERT INTO chamados (mensagem, agente, devolve, licenca, executor_device_id, executor_geracao, licenca_teto, origem_remota, autorizado_rpc) VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1)",
            params![mensagem, agente, devolve, texto, local, geracao, herda.map_or("", LicencaRemota::as_str), herda.is_some()],
        )?;
        return Ok(());
    }
    c.execute(
        "INSERT INTO chamados (mensagem, agente, devolve, licenca, executor_device_id, executor_geracao, licenca_teto, origem_remota, autorizado_rpc) VALUES (?, ?, ?, ?, ?, ?, ?, 0, 0)",
        params![mensagem, agente, devolve, texto, executor, geracao, LicencaRemota::do_teto(licenca).as_str()],
    )?;
    PARA_DESPACHAR.lock().unwrap_or_else(|e| e.into_inner()).push((mensagem, agente));
    Ok(())
}

/// O agente roda em outro computador que está no ar (e não só tem a conversa registrada aqui): `@todos` o alcança.
fn executor_remoto_online(c: &Connection, a: &Agente, snap: &EstadoRedeChatSnapshot) -> bool {
    let Ok(local) = sync::device_local(c).map(|d| d.device_id) else { return false };
    executor_do(c, a, &local).is_ok_and(|(executor, _)| executor != local && snap.pares_online.contains_key(&executor))
}

/// O Paulo chamou de novo (`de_novo`): os chamados reabertos voltam para a fila de quem roda o agente agora, que pode já não ser
/// este computador. Os que vão para outro seguem o caminho de um chamado novo para lá: teto de licença e despacho.
fn reabrir_no_executor(c: &Connection, a: &Agente, reabertos: &[(i64, i64)]) -> Res<()> {
    let local = sync::device_local(c)?.device_id;
    let (executor, geracao) = executor_do(c, a, &local)?;
    for (id, mensagem) in reabertos {
        c.execute("UPDATE chamados SET executor_device_id = ?, executor_geracao = ? WHERE id = ?", params![executor, geracao, id])?;
        if executor != local {
            let licenca: Option<String> = c.query_row("SELECT licenca FROM chamados WHERE id = ?", [id], |r| r.get(0))?;
            let teto = LicencaRemota::do_teto(licenca.as_deref().map(Licenca::de));
            c.execute("UPDATE chamados SET licenca_teto = ?, origem_remota = 0, autorizado_rpc = 0 WHERE id = ?", params![teto.as_str(), id])?;
            PARA_DESPACHAR.lock().unwrap_or_else(|e| e.into_inner()).push((*mensagem, a.id));
        }
    }
    Ok(())
}

/// Manda ao RPC `chat.chamar` os chamados passivos cujo executor está online e deixa o controle remoto aberto. Sem despachante,
/// ou com o executor fora do ar ou bloqueado, o chamado só fica no banco: o diário o leva quando o par voltar.
fn despachar_pendentes() {
    let fila = std::mem::take(&mut *PARA_DESPACHAR.lock().unwrap_or_else(|e| e.into_inner()));
    if fila.is_empty() {
        return;
    }
    let Some(despachante) = DESPACHANTE.read().unwrap_or_else(|e| e.into_inner()).clone() else { return };
    let snap = estado_rede();
    if !snap.rede_ativa {
        return;
    }
    let pedidos = banco::com_sem_sync(|c| {
        let mut l = vec![];
        for (mensagem, agente) in &fila {
            let linha = c.query_row(
                "SELECT h.uuid, h.licenca_teto, h.executor_device_id, m.uuid, k.uuid, a.uuid, a.bancada_id, a.conversa_uuid
                 FROM chamados h JOIN mensagens m ON m.id = h.mensagem JOIN canais k ON k.id = m.canal JOIN agentes a ON a.id = h.agente
                 WHERE h.mensagem = ? AND h.agente = ? AND h.estado = 'fila' AND h.origem_remota = 0",
                [mensagem, agente], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, String>(7)?)),
            ).optional()?;
            // a transação que o criou pode ter voltado atrás
            let Some((chamado_uuid, teto, executor, mensagem_uuid, canal_uuid, agente_uuid, workspace_id, conversa_uuid)) = linha else { continue };
            let Some(licenca) = LicencaRemota::parse(&teto) else { continue };
            if chamado_uuid.is_empty() || snap.pares_online.get(&executor).is_none_or(|(_, bloqueado)| *bloqueado) {
                continue;
            }
            l.push(PedidoChamadoRemoto { canal_uuid, mensagem_uuid, chamado_uuid, agente_uuid, workspace_id, conversa_uuid, executor_device_id: executor, licenca });
        }
        Ok(l)
    });
    let Ok(pedidos) = pedidos else { return };
    for pedido in pedidos {
        let despachante = despachante.clone();
        // a rede pode demorar: quem chamou não espera
        std::thread::spawn(move || {
            if let Err(e) = despachante(pedido) {
                eprintln!("atelier: chat, chamado remoto: {e}");
            }
        });
    }
}

/// A conversa deste agente existe aqui de verdade: está na bancada, é a mesma de quando o agente nasceu e não está arquivada. O que o
/// diário diz do agente (`conversa_uuid`, `device_id`) vem de outro computador e não prova nada: só `agentes.conversa` e a bancada daqui.
fn conferir_conversa_daqui(c: &Connection, a: &Agente, agente_uuid: &str) -> Res<()> {
    let fora = || Erro::Invalido(format!("o agente {agente_uuid} não roda neste computador"));
    let n = a.conversa.ok_or_else(fora)?;
    let l = conversas::ler(&tela::da_pasta(&a.workspace)?, n).map_err(|_| fora())?;
    let conversa_uuid: String = c.query_row("SELECT conversa_uuid FROM agentes WHERE id = ?", [a.id], |r| r.get(0))?;
    if l.criada_em != a.nascida || l.arquivada || (!conversa_uuid.is_empty() && !l.uuid.is_empty() && conversa_uuid != l.uuid) {
        return Err(fora());
    }
    Ok(())
}

/// O RPC `chat.chamar`, depois de a rede ter conferido quem pediu. Grava (ou atualiza, se ainda está na fila) o chamado com
/// `origem_remota = 1`, `autorizado_rpc = 1` (só aqui um chamado de outro computador passa a poder rodar) e o teto de licença, que nunca é `yolo` (o tipo não deixa), e acorda o agente daqui. Devolve o id.
pub fn executar_chamado_remoto_autorizado(
    canal_uuid: &str, mensagem_uuid: &str, chamado_uuid: &str, agente_uuid: &str, licenca: LicencaRemota, local_device_id: &str, geracao_vigente: u64,
) -> Res<i64> {
    let (id, agente) = banco::com_sem_sync(|c| {
        let achar = |sql: &str, uuid: &str, o_que: &str| -> Res<i64> {
            c.query_row(sql, [uuid], |r| r.get(0)).optional()?.ok_or_else(|| Erro::NaoEncontrado(format!("{o_que} {uuid}")))
        };
        let canal = achar("SELECT id FROM canais WHERE uuid = ?", canal_uuid, "canal")?;
        let mensagem = achar(&format!("SELECT id FROM mensagens WHERE canal = {canal} AND uuid = ?"), mensagem_uuid, "mensagem")?;
        let agente = achar("SELECT id FROM agentes WHERE uuid = ?", agente_uuid, "agente")?;
        conferir_conversa_daqui(c, &banco::agente(c, agente)?, agente_uuid)?;
        let atual: Option<(i64, String)> = c.query_row("SELECT id, estado FROM chamados WHERE mensagem = ? AND agente = ?", [mensagem, agente], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let id = match atual {
            Some((id, estado)) => {
                // o que já andou não volta para a fila por um pedido repetido
                if estado == "fila" {
                    c.execute(
                        "UPDATE chamados SET origem_remota = 1, autorizado_rpc = 1, licenca_teto = ?, licenca = ?, executor_device_id = ?, executor_geracao = ? WHERE id = ?",
                        params![licenca.as_str(), licenca.as_str(), local_device_id, geracao_vigente as i64, id],
                    )?;
                }
                id
            }
            None => {
                c.execute(
                    "INSERT INTO chamados (uuid, mensagem, agente, estado, licenca, licenca_teto, origem_remota, autorizado_rpc, executor_device_id, executor_geracao)
                     VALUES (?, ?, ?, 'fila', ?, ?, 1, 1, ?, ?)",
                    params![chamado_uuid, mensagem, agente, licenca.as_str(), licenca.as_str(), local_device_id, geracao_vigente as i64],
                )?;
                c.last_insert_rowid()
            }
        };
        Ok((id, banco::agente(c, agente)?))
    })?;
    chamar(&[agente]);
    Ok(id)
}

/// O Bastão de uma conversa passou a outro computador (`Assumir aqui`). O que ainda esperava na fila vai com ele. `foi_offline`:
/// o dono anterior sumiu, então o que ele estava lendo (de geração anterior) volta para a fila, uma tentativa a mais. Devolve
/// quantos chamados mudaram; se o novo dono é este computador e há chamado para ele, o agente acorda.
pub fn assumiu_bastao_conversa(workspace_id: &str, conversa_uuid: &str, novo_device_id: &str, nova_geracao: u64, foi_offline: bool) -> Res<usize> {
    let (n, acordar) = banco::com(|c| {
        let local = sync::device_local(c)?.device_id;
        let novo = if novo_device_id.trim().is_empty() { local.clone() } else { novo_device_id.trim().to_string() };
        let uuid = sync::agente_uuid_deterministico(conversa_uuid);
        let Some(agente) = c.query_row(
            "SELECT id FROM agentes WHERE uuid = ?1 OR (bancada_id = ?2 AND conversa_uuid = ?3 AND ?2 <> '' AND ?3 <> '') ORDER BY (uuid = ?1) DESC LIMIT 1",
            params![uuid, workspace_id, conversa_uuid], |r| r.get::<_, i64>(0),
        ).optional()? else { return Ok((0, None)) };
        let geracao = nova_geracao as i64;
        // de volta a este computador, o chamado que nasceu aqui deixa o teto de quem o esperava passivo lá: ele é do Paulo de novo
        let daqui = novo == local;
        let mut n = c.execute(
            "UPDATE chamados SET executor_device_id = ?1, executor_geracao = ?2, licenca_teto = IIF(?4 AND origem_remota = 0, '', licenca_teto)
             WHERE agente = ?3 AND estado = 'fila'",
            params![novo, geracao, agente, daqui],
        )?;
        if foi_offline {
            n += c.execute(
                "UPDATE chamados SET estado = 'fila', tentativa = tentativa + 1, comecou_em = NULL, executor_device_id = ?1, executor_geracao = ?2,
                        licenca_teto = IIF(?4 AND origem_remota = 0, '', licenca_teto)
                 WHERE agente = ?3 AND estado = 'lendo' AND executor_geracao < ?2",
                params![novo, geracao, agente, daqui],
            )?;
        }
        let pendente = novo == local && c.query_row("SELECT EXISTS (SELECT 1 FROM chamados WHERE agente = ? AND estado = 'fila' AND (executor_device_id = ? OR executor_device_id = ''))", params![agente, local], |r| r.get::<_, bool>(0))?;
        Ok((n, pendente.then(|| banco::agente(c, agente)).transpose()?))
    })?;
    if let Some(a) = acordar {
        let canais = banco::com_sem_sync(|c| Ok(c.prepare("SELECT DISTINCT m.canal FROM chamados h JOIN mensagens m ON m.id = h.mensagem WHERE h.agente = ? AND h.estado = 'fila'")?
            .query_map([a.id], |r| r.get(0))?.collect::<Result<Vec<i64>, _>>()?)).unwrap_or_default();
        chamar(&[a]);
        cutucar(&canais, true);
    }
    Ok(n)
}

/// O `Assumir aqui` terminou para estas conversas da bancada: o que elas têm na fila do chat vai para o novo dono.
pub fn assumiu_bastao_arvore(workspace: &str, conversas_ids: &[i64], novo_device_id: &str, nova_geracao: u64, foi_offline: bool) {
    let Ok(conn) = conexao(workspace) else { return };
    let workspace_id = banco::com_sem_sync(|c| Ok(c.query_row("SELECT bancada_id FROM bancadas WHERE caminho = ?", [workspace], |r| r.get::<_, String>(0)).optional()?.unwrap_or_default())).unwrap_or_default();
    for &id in conversas_ids {
        let Ok(l) = conversas::ler(&conn, id) else { continue };
        if l.uuid.is_empty() {
            continue;
        }
        if let Err(e) = assumiu_bastao_conversa(&workspace_id, &l.uuid, novo_device_id, nova_geracao, foi_offline) {
            eprintln!("atelier: chat, bastão da conversa {id}: {e}");
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn o_que_vai_para_o_canal() {
        let t = |s: &str| json!({ "tipo": "texto", "texto": s });
        let turno = [json!({ "tipo": "chamado", "texto": "oi" }), t("vou ver"), json!({ "tipo": "ferramenta" }), t(" pronto "), json!({ "tipo": "texto", "texto": "de um subagente", "pai": "x" })];
        assert_eq!(como_acabou("end_turn", &turno, false), Fim::Respondeu("pronto".into()), "só a última mensagem");
        assert_eq!(como_acabou("end_turn", &[t(CALADO)], false), Fim::Calado);
        assert_eq!(como_acabou("end_turn", &[], false), Fim::Calado);
        assert_eq!(como_acabou("max_tokens", &turno, false), Fim::Respondeu("pronto".into()));
        assert_eq!(como_acabou("refusal", &[json!({ "tipo": "aviso", "texto": "recusou" })], false), Fim::Falhou("recusou".into()));
        assert_eq!(como_acabou("erro", &[t("comecei"), json!({ "tipo": "aviso", "texto": "caiu" })], false), Fim::Falhou("caiu".into()));
        assert_eq!(como_acabou("cancelled", &turno, true), Fim::Furado);
        assert_eq!(como_acabou("cancelled", &turno, false), Fim::Parado);
    }

    #[test]
    fn so_as_ferramentas_do_chat_passam_sozinhas() {
        let do_chat = |p: &Value| super::do_chat(p, &Value::Null);
        for t in ["mcp__atelier-conversa__falar", "atelier-conversa.perguntar", "Tool: atelier-conversa/chat"] {
            assert!(do_chat(&json!({ "title": t })), "{t}");
        }
        for t in ["mcp__atelier-conversa__mostrar", "mcp__atelier__falar", "atelier-conversa.falar; rm -rf x", "git push # atelier-conversa.falar"] {
            assert!(!do_chat(&json!({ "title": t })), "{t}");
        }
        assert!(!do_chat(&json!({ "title": "atelier-conversa.falar", "kind": "execute" })));
        assert!(do_chat(&json!({ "title": "Falar", "_meta": { "claudeCode": { "toolName": "mcp__atelier-conversa__falar" } } })));
        // o Antigravity: o pedido só tem o título, e o servidor está na entrada da ferramenta
        let agy = |nome: &str, entrada: Value| super::do_chat(&json!({ "title": "MCP Tool falar", "kind": "execute" }), &json!({ "nome": nome, "entrada": entrada.to_string() }));
        assert!(agy("call_mcp_tool", json!({ "ServerName": "atelier-conversa", "ToolName": "falar", "Arguments": {} })));
        assert!(!agy("call_mcp_tool", json!({ "ServerName": "outro", "ToolName": "falar" })));
        assert!(!agy("call_mcp_tool", json!({ "ServerName": "atelier-conversa", "ToolName": "mostrar" })));
        assert!(!agy("run_command", json!({ "ServerName": "atelier-conversa", "ToolName": "falar", "CommandLine": "rm -rf x" })));
    }

    fn conhecida(c: &Connection, workspace: &str, n: i64) -> Agente {
        super::super::sem_a_casa_do_paulo();
        banco::conhecer(c, workspace, n, "ontem", "Conversa", "claude").unwrap()
    }

    #[test]
    fn o_canal_privado_lembra_de_quem_ja_passou_por_ele() {
        let c = banco::abrir(std::path::Path::new(":memory:")).unwrap();
        let (a, b) = (conhecida(&c, "/x/privada", 1), conhecida(&c, "/x/privada", 2));
        c.execute("INSERT INTO canais (especie, nome, criado_em) VALUES ('canal', 'k', '')", []).unwrap();
        let canal = c.last_insert_rowid();
        banco::entrar(&c, canal, a.id).unwrap();
        banco::entrar(&c, canal, b.id).unwrap();
        let snap = EstadoRedeChatSnapshot { rede_ativa: true, workspaces_privados: HashSet::from(["/x/privada".to_string()]), ..Default::default() };
        let privado = || canal_privado_com(&c, &banco::canal(&c, canal).unwrap(), &snap);
        assert!(privado());
        // tirar todo mundo, ou apagar as conversas, não torna público o que já foi dito ali
        c.execute("UPDATE membros SET saiu_em = 'hoje'", []).unwrap();
        assert!(privado(), "ninguém no canal agora, mas quem esteve era de bancada privada");
        // um que passou por ali e é de bancada pública deixa de ser só privado
        let publica = conhecida(&c, "/x/publica", 1);
        c.execute("INSERT INTO membros (canal, agente, saiu_em) VALUES (?, ?, 'hoje')", [canal, publica.id]).unwrap();
        assert!(!privado());
    }

    #[test]
    fn o_chamado_daqui_nasce_autorizado_e_o_de_um_turno_remoto_herda_o_teto() {
        let c = banco::abrir(std::path::Path::new(":memory:")).unwrap();
        let a = conhecida(&c, "/x/casa", 1);
        let linha = |m: i64| c.query_row("SELECT origem_remota, autorizado_rpc, licenca_teto, licenca FROM chamados WHERE mensagem = ?", [m], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?))).unwrap();
        let (m1, m2, m3) = (banco::dizer(&c, 1, "fala", None, "um").unwrap(), banco::dizer(&c, 1, "fala", None, "dois").unwrap(), banco::dizer(&c, 1, "fala", None, "três").unwrap());
        inserir_chamado(&c, m1, a.id, None, None).unwrap();
        assert_eq!(linha(m1), (0, 1, String::new(), None), "do Paulo, daqui: autorizado, sem teto");
        // quem chama dentro de um turno que veio de longe: o que ele chama também vem de longe, com o teto dele
        chamado_de_agente(&c, m2, a.id, Some(1), Licenca::Pede, Some(LicencaRemota::Pede)).unwrap();
        assert_eq!(linha(m2), (1, 1, "pede".into(), Some("pede".into())));
        chamado_de_agente(&c, m3, a.id, Some(1), Licenca::Planeja, Some(LicencaRemota::Planeja)).unwrap();
        assert_eq!(linha(m3), (1, 1, "planeja".into(), Some("planeja".into())));
    }

    #[test]
    fn o_chamado_reaberto_vai_para_quem_roda_o_agente_agora() {
        let c = banco::abrir(std::path::Path::new(":memory:")).unwrap();
        let a = conhecida(&c, "/x/casa", 1);
        let m = banco::dizer(&c, 1, "fala", None, "um").unwrap();
        c.execute("INSERT INTO chamados (mensagem, agente, estado, licenca, executor_device_id) VALUES (?, ?, 'fila', 'yolo', 'antigo')", [m, a.id]).unwrap();
        let id = c.last_insert_rowid();
        let local = sync::device_local(&c).unwrap().device_id;
        // o agente passou a ser de outro computador (ele é o dono dele no diretório)
        c.execute("UPDATE agentes SET conversa = NULL, device_id = 'dev-outro' WHERE id = ?", [a.id]).unwrap();
        let a = banco::agente(&c, a.id).unwrap();
        reabrir_no_executor(&c, &a, &[(id, m)]).unwrap();
        let (executor, teto): (String, String) = c.query_row("SELECT executor_device_id, licenca_teto FROM chamados WHERE id = ?", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((executor.as_str(), teto.as_str()), ("dev-outro", "pede"), "o `yolo` de quem chamou vira `pede` lá");
        assert_ne!(executor, local);
        assert!(PARA_DESPACHAR.lock().unwrap().contains(&(m, a.id)));
    }

    #[test]
    fn a_menor_licenca() {
        assert_eq!(Licenca::Yolo.min(Licenca::Pede), Licenca::Pede);
        assert_eq!(Licenca::Pede.min(Licenca::Planeja), Licenca::Planeja);
        for l in [Licenca::Yolo, Licenca::Pede, Licenca::Planeja] {
            assert_eq!(Licenca::de(l.texto()), l);
        }
    }
}
