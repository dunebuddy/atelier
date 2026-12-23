//! As ferramentas com que um agente fala com os outros: `chat` (quem está aí) e `falar`.

use super::super::banco::Linha;
use super::{banco::{self, Agente}, chamar::{self, Licenca}, sync::ResolucaoEndereco, tela, texto::{apresentar, uma_linha}};
use crate::db::{self, Erro, Res};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

/// Quantos agentes a lista mostra, além dos conectados.
const FECHADOS: usize = 15;

fn invalido<T>(s: impl Into<String>) -> Res<T> {
    Err(Erro::Invalido(s.into()))
}

/// O que a tela lê quando um endereço serve a mais de um agente de máquinas diferentes (HTTP 409).
fn aviso_ambiguo(endereco: &str) -> String {
    format!("O endereço @{endereco} é ambíguo entre máquinas. Escolha qual agente chamar.")
}

/// A mesma recusa para quem lê texto, o agente: com os endereços completos de cada um.
pub(super) fn texto_ambiguo(endereco: &str, l: &[Agente]) -> String {
    let opcoes: Vec<String> = l.iter().map(|a| format!("{} ({})", a.endereco, uma_linha(a.rotulo()))).collect();
    format!("{} Use o endereço completo: {}.", aviso_ambiguo(endereco), opcoes.join(", "))
}

/// O primeiro destes endereços (com ou sem @) que serve a mais de um agente: o corpo da resposta 409, no formato que a tela já
/// lê (`erro` e `candidatos: [{ endereco, nome, bancada, papel }]`). None: nenhum é ambíguo.
pub fn ambiguidade<'a>(enderecos: impl IntoIterator<Item = &'a str>) -> Res<Option<Value>> {
    let snap = chamar::estado_rede();
    banco::com_sem_sync(|c| {
        for e in enderecos {
            let e = e.trim().trim_start_matches('@');
            if let ResolucaoEndereco::Ambiguo(l) = banco::resolver_endereco(c, e)? {
                let candidatos: Vec<Value> = l.iter().map(|a| json!({
                    "endereco": a.endereco, "nome": a.nome, "bancada": tela::nome_do_workspace_de(c, &snap, a), "papel": Some(&a.papel).filter(|p| !p.is_empty()),
                })).collect();
                return Ok(Some(json!({ "erro": aviso_ambiguo(e), "candidatos": candidatos })));
            }
        }
        Ok(None)
    })
}

/// Um agente numa linha, sem dúvida de quem é: o endereço, o papel, a bancada, o título e o que faz agora.
fn linha(a: &Value) -> String {
    let v = |x: &Value| x.as_str().unwrap_or("").to_string();
    let papel = a["papel"].as_str().map(|p| format!("{p} · ")).unwrap_or_default();
    let situacao = match a["situacao"].as_str().unwrap_or("") { "esperando" => "esperando o Paulo", "fechada" => "fechada (acorda se for chamada)", s => s };
    format!("{} · {papel}workspace {} · \"{}\" · {} · {situacao}", v(&a["id"]), v(&a["bancada"]["nome"]), uma_linha(&v(&a["titulo"])), super::super::agentes::nome(a["agente"].as_str().unwrap_or("")))
}

fn simples(s: &str) -> String {
    crate::pastas::slug(s)
}

/// Quem foi chamado, por extenso: quem trocou um número percebe na hora.
fn por_extenso(a: &Agente) -> String {
    let papel = if a.papel.is_empty() { String::new() } else { format!("{} · ", uma_linha(&a.papel)) };
    let ocupado = if a.conversa.is_some_and(|n| tela::ocupado(&a.workspace, n)) { " (está ocupado e responde em seguida)" } else { "" };
    format!("{} · {papel}workspace {} · \"{}\"{ocupado}", a.endereco, banco::nome_do_workspace(&a.workspace), uma_linha(&a.nome))
}

/// Os agentes que este pode chamar: por enquanto, os da bancada dele.
fn chamaveis(workspace: &str, eu: i64) -> Res<Vec<Value>> {
    Ok(tela::agentes(workspace)?.into_iter()
        .filter(|a| a["bancada"]["caminho"] == workspace && a["conversa"].as_i64().is_some_and(|n| n != eu) && a["situacao"] != "arquivada").collect())
}

/// Os que a lista mostra, e quantos ficaram de fora. `procura`: no papel, no título ou no endereço.
fn quem_serve(workspace: &str, eu: i64, procura: &str) -> Res<(Vec<Value>, usize)> {
    let q = simples(procura);
    let mut l = chamaveis(workspace, eu)?;
    l.retain(|a| q.is_empty() || [&a["papel"], &a["titulo"], &a["id"]].iter().any(|x| x.as_str().is_some_and(|x| simples(x).contains(&q))));
    // os conectados primeiro; dos fechados, os mais recentes
    l.sort_by_key(|a| a["situacao"] == "fechada");
    let abertos = l.iter().take_while(|a| a["situacao"] != "fechada").count();
    let fora = l.len().saturating_sub(abertos + FECHADOS);
    l.truncate(abertos + FECHADOS);
    Ok((l, fora))
}

/// Por que não deu para chamar, com quem dá. Nunca se adivinha de quem era o nome.
fn recusar<T>(workspace: &str, eu: i64, porque: &str, procura: &str) -> Res<T> {
    let (mut l, _) = quem_serve(workspace, eu, procura)?;
    let titulo = if l.is_empty() || procura.is_empty() { l = quem_serve(workspace, eu, "")?.0; "Quem você pode chamar:" } else { "Com esse nome há:" };
    let lista = if l.is_empty() { "Não há outro agente neste workspace.".into() } else { format!("{titulo}\n{}", l.iter().map(linha).collect::<Vec<_>>().join("\n")) };
    invalido(format!("{porque} Ninguém foi chamado e nada foi enviado. Use o endereço exato (workspace/número). Na dúvida de qual é, pergunte ao Paulo.\n{lista}"))
}

/// `chat { procura, papel }`
pub fn quem_esta(workspace: &str, eu: &Linha, a: &Value) -> Res<String> {
    if let Some(p) = a["papel"].as_str() {
        chamar::papel(workspace, eu, p)?;
    }
    let (l, fora) = quem_serve(workspace, eu.id, a["procura"].as_str().unwrap_or(""))?;
    let (dele, canais) = banco::com(|c| {
        let dele = banco::registrar(c, workspace, eu)?;
        let ids: Vec<(i64, i64)> = c.prepare("SELECT m.canal, m.visto FROM membros m JOIN canais k ON k.id = m.canal WHERE m.agente = ? AND m.saiu_em IS NULL AND k.encerrado_em IS NULL AND k.especie <> 'geral' ORDER BY m.canal")?
            .query_map([dele.id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        let canais = ids.into_iter().map(|(id, visto)| {
            let k = banco::canal(c, id)?;
            let por = match k.criado_por { Some(p) => banco::agente(c, p)?.endereco, None => "Paulo".into() };
            let novas: i64 = c.query_row("SELECT COUNT(*) FROM mensagens WHERE canal = ? AND id > ? AND especie <> 'aviso' AND COALESCE(autor, 0) <> ?", [id, visto, dele.id], |r| r.get(0))?;
            let com: Vec<String> = banco::membros(c, id)?.iter().filter(|m| m.id != dele.id).map(apresentar).collect();
            let novas = match novas { 0 => String::new(), 1 => " · 1 mensagem que você não leu".into(), n => format!(" · {n} mensagens que você não leu") };
            let espera = if banco::ajudas(c, id)?.is_empty() { "" } else { " · parado até o Paulo responder a um pedido de ajuda" };
            Ok(format!("{id} · \"{}\" · com {} · aberto por {por}{novas}{espera}", k.titulo(), com.join(", ")))
        }).collect::<Res<Vec<_>>>()?;
        Ok((dele, canais))
    })?;
    let mut s = format!("Você: {}, workspace {}.\n\nOs outros agentes:\n", apresentar(&dele), banco::nome_do_workspace(workspace));
    if l.is_empty() {
        s.push_str("nenhum\n");
    }
    l.iter().for_each(|a| s.push_str(&format!("{}\n", linha(a))));
    if fora > 0 {
        s.push_str(&format!("Há mais {fora} com a conversa fechada: ache com `procura`.\n"));
    }
    if !canais.is_empty() {
        s.push_str(&format!("\nOnde você já fala (use o número em `falar`):\n{}\n", canais.join("\n")));
    }
    Ok(s)
}

/// Um nome escrito com @ que é de algum agente, no lugar do endereço.
fn nome_citado(texto: &str, agentes: &[Value]) -> Option<String> {
    let mut resto = texto;
    while let Some(i) = resto.find('@') {
        let colado = resto[..i].chars().next_back().is_some_and(|x| x.is_alphanumeric() || x == '_' || x == '.' || x == '`');
        resto = &resto[i + 1..];
        if colado {
            continue;
        }
        // o nome pode ter espaços: vale o começo da linha, palavra por palavra
        let escrito = simples(resto.lines().next().unwrap_or(""));
        let dele = agentes.iter().flat_map(|a| [&a["papel"], &a["titulo"]]).filter_map(|n| n.as_str()).filter(|n| !simples(n).is_empty())
            .find(|n| { let n = simples(n); escrito == n || escrito.starts_with(&format!("{n}-")) });
        if let Some(n) = dele {
            return Some(n.to_string());
        }
    }
    None
}

/// O que disseram a um agente há pouco.
#[derive(Default)]
pub struct Ouviu {
    pub dito: String,
    /// os endereços que ele ofereceu ao Paulo numa pergunta, quando a resposta trouxe outro
    pub preteridos: Vec<String>,
}

impl Ouviu {
    /// O Paulo respondeu a uma pergunta do agente. Vale o que ele respondeu, nunca as opções. Do mais novo para o mais antigo.
    pub fn respondida(&mut self, pergunta: &str, resposta: &str) {
        self.dito.push_str(&format!("{resposta}\n"));
        let soltos = |t: &str| -> Vec<String> {
            t.split(|x: char| !(x.is_alphanumeric() || x == '-' || x == '/')).filter(|p| banco::e_endereco(p)).map(String::from).collect()
        };
        if !soltos(resposta).is_empty() {
            self.preteridos.extend(soltos(pergunta).into_iter().filter(|e| !traz(&self.dito, e)));
        }
    }
}

/// Dois com o mesmo nome: o agente não escolhe no chute. Vêm os outros com o nome de `a`, se ninguém disse a `eu` qual é: nem o
/// endereço, no que ele ouviu há pouco, nem o próprio `a`, falando com ele neste canal. Se o Paulo escolheu outro, nada disso vale.
pub fn no_chute(workspace: &str, eu: &Agente, canal: Option<i64>, ouviu: &Ouviu, a: &Agente) -> Res<Vec<Value>> {
    let sabe = || Ok::<_, Erro>(traz(&ouviu.dito, &a.endereco) || canal.map_or(Ok(false), |k| banco::com(|c| banco::conversam(c, k, eu.id, a.id)))?);
    if !ouviu.preteridos.contains(&a.endereco) && sabe()? {
        return Ok(vec![]);
    }
    mesmo_nome(workspace, eu, a)
}

/// Os outros da bancada com o papel ou o título deste.
fn mesmo_nome(workspace: &str, eu: &Agente, a: &Agente) -> Res<Vec<Value>> {
    let nomes: Vec<String> = [&a.papel, &a.nome].into_iter().map(|n| simples(n)).filter(|n| !n.is_empty()).collect();
    Ok(tela::agentes(workspace)?.into_iter().filter(|x| {
        x["bancada"]["caminho"] == workspace && x["id"] != a.endereco.as_str() && x["id"] != eu.endereco.as_str() && !x["conversa"].is_null() && x["situacao"] != "arquivada"
            && [&x["papel"], &x["titulo"]].iter().any(|n| n.as_str().is_some_and(|n| nomes.contains(&simples(n))))
    }).collect())
}

/// O texto traz este endereço (`casa/1` não é `casa/12`).
fn traz(texto: &str, endereco: &str) -> bool {
    texto.match_indices(endereco).any(|(i, _)| {
        !texto[..i].ends_with(|x: char| x.is_alphanumeric() || x == '-' || x == '/') && !texto[i + endereco.len()..].starts_with(|x: char| x.is_ascii_digit())
    })
}

enum Onde {
    Canal(i64),
    Agente(String),
}

/// O que foi decidido antes de escrever: para quem, e onde.
struct Alvo {
    canal: Option<i64>,
    /// numa conversa entre dois, o outro
    outro: Option<Agente>,
    chamados: Vec<Agente>,
}

/// `falar { onde, texto, chamar, assunto }`. `em_chamado`: o turno começou pelo chat; `volta`: o canal em que ele responde;
/// `ouviu`: o que disseram a ele há pouco.
pub fn falar(workspace: &str, eu: &Linha, em_chamado: bool, volta: Option<i64>, licenca: Licenca, remota: bool, ouviu: &Ouviu, a: &Value) -> Res<String> {
    let texto = a["texto"].as_str().unwrap_or("").trim();
    if texto.is_empty() {
        return invalido("informe `texto`");
    }
    let chama = a["chamar"] != false;
    let dito = a["onde"].as_str().map(str::trim).map(String::from).or(a["onde"].as_i64().map(|n| n.to_string())).unwrap_or_default();
    let assunto = &uma_linha(a["assunto"].as_str().unwrap_or(""));
    let onde = match (dito.trim_start_matches("canal ").parse(), banco::e_endereco(&dito)) {
        (Ok(n), _) => Onde::Canal(n),
        (_, true) => Onde::Agente(dito.clone()),
        _ if dito.is_empty() => return recusar(workspace, eu.id, "Informe `onde`: o número do canal ou o endereço do agente.", ""),
        _ => return recusar(workspace, eu.id, &format!("\"{dito}\" não é um endereço nem o número de um canal."), &dito),
    };
    if matches!(onde, Onde::Agente(_)) && assunto.is_empty() {
        return invalido("Para falar com um agente, informe `assunto`: em poucas palavras, o que se quer resolver. Para continuar uma conversa que já existe, use o número dela.");
    }
    if banco::sem_codigo(texto).to_lowercase().split('@').skip(1).any(|p| p.strip_prefix("todos").is_some_and(|r| !r.starts_with(char::is_alphanumeric))) {
        return invalido("Só o Paulo chama @todos. Cite cada um pelo endereço.");
    }
    if let Some(n) = nome_citado(&banco::sem_codigo(texto), &chamaveis(workspace, eu.id)?) {
        return recusar(workspace, eu.id, &format!("No texto, \"@{n}\" é um nome, não um endereço."), &n);
    }

    // primeiro quem: um endereço errado não deixa rastro
    let alvo = banco::com(|c| {
        let mim = banco::registrar(c, workspace, eu)?;
        Ok((achar(c, workspace, &mim, &onde, texto, chama, assunto)?, mim))
    });
    let (alvo, mim) = match alvo {
        Ok(a) => a,
        Err(Erro::Invalido(porque)) if porque.starts_with(QUEM) => {
            // um endereço velho: os que têm o nome de quem ele era
            let nome = banco::com(|c| banco::do_endereco(c, &dito))?.map(|a| a.rotulo().to_string()).unwrap_or_default();
            return recusar(workspace, eu.id, porque.trim_start_matches(QUEM), &nome);
        }
        Err(e) => return Err(e),
    };
    for a in &alvo.chamados {
        let iguais = no_chute(workspace, &mim, alvo.canal, ouviu, a)?;
        if !iguais.is_empty() {
            return invalido(format!(
                "Há mais de um agente com o nome de {}, e ninguém disse que é este. Ninguém foi chamado e nada foi enviado. Não escolha. Se o Paulo já respondeu com um endereço, use esse. Senão, use `perguntar`: uma opção para cada um, sempre com o endereço escrito nela (\"{} · {}\"), porque só o endereço na resposta vale.\n{}\n{}",
                a.endereco, a.endereco, uma_linha(&a.nome), por_extenso(a), iguais.iter().map(linha).collect::<Vec<_>>().join("\n"),
            ));
        }
    }
    let (canal, mensagem, k, espera) = banco::com(|c| {
        let mim = banco::registrar(c, workspace, eu)?;
        let canal = match alvo.canal { Some(k) => k, None => abrir(c, mim.id, alvo.outro.as_ref().expect("sem canal, há o outro").id, assunto, volta)? };
        let k = banco::aberto(c, canal)?;
        if k.parado {
            if em_chamado {
                return invalido("O Paulo parou esta troca. Ela só continua se ele pedir.");
            }
            c.execute("UPDATE canais SET parado = 0 WHERE id = ?", [canal])?;
        }
        // com a rede ativa, quem é de bancada privada não entra em canal que sai da máquina, nem o contrário
        let mut quem: Vec<Agente> = alvo.chamados.iter().chain(&alvo.outro).cloned().collect();
        quem.dedup_by_key(|a| a.id);
        // a conversa que nasce agora só tem quem a abriu: o outro ainda é alvo
        let existentes = if alvo.canal.is_some() { banco::membros(c, canal)? } else { vec![mim.clone()] };
        chamar::conferir_publicavel(c, Some(&k), &existentes, &quem)?;
        banco::entrar(c, canal, mim.id)?;
        let m = banco::dizer(c, canal, "fala", Some(mim.id), texto)?;
        for a in &alvo.chamados {
            banco::entrar(c, canal, a.id)?;
            chamar::chamado_de_agente(c, m, a.id, volta, licenca, remota.then(|| chamar::LicencaRemota::do_teto(Some(licenca))))?;
        }
        Ok((canal, m, k, !banco::ajudas(c, canal)?.is_empty()))
    })?;
    tela::disse(canal, mensagem);
    // num aviso entre dois, quem vai ler também aparece
    let quem: Vec<String> = alvo.chamados.iter().chain(alvo.outro.iter().filter(|_| !chama)).map(por_extenso).collect();
    chamar::chamar(&alvo.chamados);
    let fim = if !chama || quem.is_empty() { "Ninguém foi chamado: fica como aviso." }
        else if espera { "Só começa quando o Paulo responder ao pedido de ajuda que está aberto ali. Encerre o turno e aguarde." }
        else { "Encerre o turno: a resposta chega sozinha e acorda você." };
    let quem = if quem.is_empty() { String::new() } else { format!("{}:\n{}\nSe não era quem você queria, avise ali mesmo.\n", if chama { "Chamou" } else { "Para" }, quem.join("\n")) };
    Ok(format!("Enviado. {}.\n{quem}{fim}", k.rotulo()))
}

/// Marca as recusas que pedem a lista de quem dá para chamar.
const QUEM: &str = "\u{1}";

fn achar(c: &Connection, workspace: &str, mim: &Agente, onde: &Onde, texto: &str, chama: bool, assunto: &str) -> Res<Alvo> {
    let agente = |e: &str| -> Res<Agente> {
        let a = chamar::chamavel(c, workspace, e).map_err(|e| match e { Erro::Invalido(m) => Erro::Invalido(format!("{QUEM}{m}")), e => e })?;
        if a.workspace != workspace {
            return invalido(format!("{QUEM}{e} é de outro workspace. Por enquanto, só dá para chamar os do seu."));
        }
        Ok(a)
    };
    let mut citados: Vec<Agente> = vec![];
    for (e, _) in banco::enderecos(texto) {
        if e != mim.endereco && !citados.iter().any(|a| a.endereco == e) {
            citados.push(agente(e)?);
        }
    }
    let (canal, outro) = match onde {
        Onde::Agente(e) if *e == mim.endereco => return invalido(format!("{QUEM}{e} é você.")),
        Onde::Agente(e) => {
            let outro = agente(e)?;
            (entre(c, mim.id, outro.id, assunto)?, Some(outro))
        }
        Onde::Canal(n) => {
            let k = banco::aberto(c, *n)?;
            let membros = banco::membros(c, *n)?;
            if k.especie != "geral" && !membros.iter().any(|a| a.id == mim.id) {
                return invalido(format!("Você não está no canal {n}. Veja com `chat` onde você já fala."));
            }
            if let Some(a) = citados.iter().find(|a| k.especie != "geral" && !membros.iter().any(|m| m.id == a.id)) {
                let aqui: Vec<String> = membros.iter().filter(|m| m.id != mim.id).map(apresentar).collect();
                return invalido(format!("{} não está neste canal, e nada foi enviado. Aqui estão: {}. Para só mencionar, escreva sem o @.", apresentar(a), aqui.join(", ")));
            }
            let outro = (k.especie == "direta").then(|| membros.into_iter().find(|a| a.id != mim.id)).flatten();
            // o outro pode ter sido apagado ou arquivado depois
            if k.especie == "direta" && outro.is_none() {
                return invalido("A conversa do outro agente foi apagada: não há mais com quem falar aqui.");
            }
            let outro = match outro { Some(o) if chama => Some(agente(&o.endereco)?), o => o };
            (Some(*n), outro)
        }
    };
    if let Some(a) = outro.as_ref().and_then(|o| citados.iter().find(|a| a.id != o.id)) {
        return invalido(format!("{} não está nesta conversa, que é só entre dois. Nada foi enviado. Para só mencionar, escreva sem o @.", apresentar(a)));
    }
    let chamados = if !chama { vec![] } else { match &outro { Some(o) => vec![o.clone()], None => citados } };
    Ok(Alvo { canal, outro, chamados })
}

/// A conversa aberta dos dois sobre este assunto.
fn entre(c: &Connection, um: i64, outro: i64, assunto: &str) -> Res<Option<i64>> {
    let l: Vec<(i64, String)> = c.prepare(
        "SELECT k.id, k.assunto FROM canais k WHERE k.especie = 'direta' AND k.encerrado_em IS NULL AND (SELECT COUNT(*) FROM membros m WHERE m.canal = k.id AND m.saiu_em IS NULL AND m.agente IN (?, ?)) = 2",
    )?.query_map([um, outro], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(l.into_iter().find(|(_, a)| simples(a) == simples(assunto)).map(|x| x.0))
}

/// Aberta num turno que veio de um canal, ela herda a conta dele: trocar de lugar não recomeça a contagem.
fn abrir(c: &Connection, um: i64, outro: i64, assunto: &str, de: Option<i64>) -> Res<i64> {
    c.execute("INSERT INTO canais (especie, assunto, criado_por, criado_em) VALUES ('direta', ?, ?, ?)", params![assunto, um, db::agora()])?;
    let id = c.last_insert_rowid();
    if let Some(de) = de {
        c.execute("UPDATE canais SET (vezes, vezes_vistas, vezes_lembradas) = (SELECT vezes, vezes_vistas, vezes_lembradas FROM canais WHERE id = ?) WHERE id = ?", [de, id])?;
    }
    banco::entrar(c, id, um)?;
    banco::entrar(c, id, outro)?;
    Ok(id)
}

#[cfg(test)]
mod testes {
    use super::*;
    use serde_json::json;

    #[test]
    fn o_endereco_no_texto() {
        for (t, sim) in [("é o casa/1.", true), ("@casa/1", true), ("casa/12", false), ("minha-casa/1", false), ("casa/12 ou casa/1", true)] {
            assert_eq!(traz(t, "casa/1"), sim, "{t}");
        }
    }

    #[test]
    fn so_a_resposta_do_paulo_conta() {
        let depois = |resposta: &str| {
            let mut o = Ouviu { dito: "fale também com casa/9\n".into(), ..Default::default() };
            o.respondida("Qual?\ncasa/4 · Revisor\ncasa/5 · Revisor\ncasa/9", resposta);
            (traz(&o.dito, "casa/4"), traz(&o.dito, "casa/5"), o.preteridos)
        };
        assert_eq!(depois("casa/4 · Revisor"), (true, false, vec!["casa/5".to_string()]), "o casa/9 foi dito depois");
        assert_eq!(depois("é o @casa/4.\ncasa/5"), (true, true, vec![]));
        for sem in ["o primeiro", "Revisor", "", "cancelado"] {
            assert_eq!(depois(sem), (false, false, vec![]), "{sem}");
        }
    }

    #[test]
    fn o_nome_no_lugar_do_endereco() {
        let l = [json!({ "papel": "Gerente de Arte", "titulo": "Capas" }), json!({ "papel": null, "titulo": "Revisão" })];
        for (t, quem) in [("oi @revisao, pode?", Some("Revisão")), ("@Gerente de arte veja", Some("Gerente de Arte")), ("@gerente veja", None), ("a@revisao.com @types/node", None), ("@revisaozinha", None)] {
            assert_eq!(nome_citado(t, &l).as_deref(), quem, "{t}");
        }
    }
}
