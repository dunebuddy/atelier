//! O que a conversa espera do Paulo: as perguntas sem resposta, os formulários e as permissões que o agente ainda aguarda
//! (depois de parar ou reabrir o app, o pedido antigo não tem mais quem receba a resposta: não conta) e as permissões
//! pedidas pela equipe, e os logins de MCP por fazer (o cartão fica de pé mesmo sem o agente: "Tentar de novo" serve
//! depois de reabrir). Ele pode ignorar uma: sai da contagem sem ser respondida, e continua podendo ser.

use super::Ator;
use serde_json::{json, Value};

/// Os estados do cartão de login de MCP (mcp_login.rs) em que ele ainda espera o Paulo; `abrindo` é o meio do caminho
/// entre dois deles, e sair da conta ali faria o indicador piscar e pular para outra.
pub(super) const LOGIN_ESPERA: [&str; 6] = ["precisa", "abrindo", "pronto", "esperando", "falhou", "venceu"];

/// O cartão de login deste evento conta? Vale o mais novo de cada servidor (um antigo que falhou foi superado), e
/// qualquer um que esteja com o login em andamento.
fn login_espera(eventos: &[Value], i: usize) -> bool {
    let e = &eventos[i];
    let estado = e["estado"].as_str().unwrap_or("");
    LOGIN_ESPERA.contains(&estado)
        && (matches!(estado, "abrindo" | "pronto" | "esperando")
            || !eventos[i + 1..].iter().any(|d| d["tipo"] == "mcp_login" && d["servidor"] == e["servidor"]))
}

/// As pendências sem resposta, na ordem da conversa; as da equipe no fim. `aberto`: o agente ainda espera a resposta do
/// pedido deste evento. `ignoradas`: as da equipe que ele ignorou (as da conversa levam `ignorada` no próprio evento).
pub(super) fn calcular(eventos: &[Value], aberto: impl Fn(&str, usize) -> bool, equipe: &[Value], ignoradas: &Value) -> Vec<Value> {
    let mut l: Vec<Value> = eventos.iter().enumerate()
        .filter_map(|(i, e)| {
            let tipo = e["tipo"].as_str().filter(|t| matches!(*t, "pergunta" | "formulario" | "permissao" | "mcp_login"))?;
            // recolhida pelo agente (respondida no chat ou superada): nem aparece na lista
            if e["dispensada"] == true {
                return None;
            }
            let espera = match tipo {
                "mcp_login" => login_espera(eventos, i),
                _ => e["resposta"].is_null() && (tipo == "pergunta" || aberto(tipo, i)),
            };
            espera.then(|| json!({ "tipo": tipo, "evento": i, "ignorada": e["ignorada"] == true }))
        })
        .collect();
    // a equipe vem com a tarefa mais nova primeiro
    l.extend(equipe.iter().rev().filter(|t| t["estado"] == "esperando").filter_map(|t| {
        let (tarefa, evento) = (t["id"].as_i64()?, t["espera"]["evento"].as_u64()?);
        let chave = json!(chave_da_equipe(tarefa, evento));
        Some(json!({ "tipo": "equipe", "tarefa": tarefa, "evento": evento, "ignorada": ignoradas.as_array().is_some_and(|l| l.contains(&chave)) }))
    }));
    l
}

fn chave_da_equipe(tarefa: i64, evento: u64) -> String {
    format!("{tarefa}:{evento}")
}

/// Quantas contam (as ignoradas não).
pub(super) fn ativas(l: &[Value]) -> usize {
    l.iter().filter(|p| p["ignorada"] != true).count()
}

/// A pergunta ainda espera o Paulo: sem resposta, e nem ele (`ignorada`) nem o agente (`dispensada`) a tiraram do caminho.
fn pergunta_aberta(e: &Value) -> bool {
    e["tipo"] == "pergunta" && e["resposta"].is_null() && e["ignorada"] != true && e["dispensada"] != true
}

/// Uma linha com o que a pergunta diz (a primeira, se são várias), para o agente reconhecê-la.
fn resumo_da_pergunta(e: &Value) -> String {
    let spec = &e["spec"];
    let texto = spec["pergunta"].as_str()
        .or_else(|| spec["perguntas"][0]["pergunta"].as_str().or_else(|| spec["perguntas"][0].as_str()))
        .unwrap_or("");
    let texto = texto.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut linha: String = texto.chars().take(70).collect();
    if texto.chars().count() > 70 {
        linha.push('…');
    }
    let mais = spec["perguntas"].as_array().map_or(0, |l| l.len().saturating_sub(1));
    if mais > 0 { format!("{linha} (+{mais})") } else { linha }
}

/// A nota discreta que vai ao agente junto da mensagem do Paulo (`i_msg` é o índice dela): as perguntas ainda abertas
/// antes dela, e como recolher as que ela já respondeu ou tornou irrelevantes. Sem nenhuma aberta, nada.
pub(super) fn nota_de_perguntas_abertas(eventos: &[Value], i_msg: usize) -> Option<String> {
    let abertas: Vec<String> = eventos.iter().enumerate().take(i_msg)
        .filter(|(_, e)| pergunta_aberta(e))
        .map(|(i, e)| format!("#{i} \"{}\"", resumo_da_pergunta(e)))
        .collect();
    (!abertas.is_empty()).then(|| format!(
        "[atelier] Pergunta(s) ainda aberta(s) antes desta mensagem: {}. Se a mensagem do Paulo já respondeu ou tornou alguma \
         irrelevante, recolha-a com dispensar_pergunta(evento: N, motivo: \"Respondida no chat\" ou \"Superada\"). Se ainda \
         estiver de pé (assunto paralelo), NÃO mexa nela.",
        abertas.join("; ")
    ))
}

/// Pode dispensar este evento? Tem de ser uma pergunta ainda aberta, e o Paulo precisa ter falado depois dela (o agente
/// não recolhe uma pergunta sozinho, só por causa de algo que o Paulo disse).
pub(super) fn validar_dispensa(eventos: &[Value], evento: usize) -> Result<(), String> {
    let e = eventos.get(evento).ok_or_else(|| format!("não há evento {evento} nesta conversa."))?;
    if e["tipo"] != "pergunta" {
        return Err(format!("o evento {evento} não é uma pergunta."));
    }
    if !e["resposta"].is_null() {
        return Err(format!("a pergunta {evento} já foi respondida."));
    }
    if e["dispensada"] == true {
        return Err(format!("a pergunta {evento} já foi dispensada."));
    }
    if e["ignorada"] == true {
        return Err(format!("a pergunta {evento} já foi ignorada pelo Paulo."));
    }
    // mensagem dele de verdade: as que o orquestrador manda a uma tarefa não valem
    if !eventos[evento + 1..].iter().any(|d| d["tipo"] == "usuario" && d["orquestrador"] != true) {
        return Err("Só é possível dispensar uma pergunta após uma nova mensagem do Paulo.".into());
    }
    Ok(())
}

/// O motivo que fica no cartão: curto, e "Superada" se não vier nenhum.
fn motivo_da_dispensa(a: &Value) -> String {
    let m: String = a["motivo"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    if m.is_empty() { "Superada".into() } else { m }
}

impl Ator {
    /// A ferramenta `dispensar_pergunta`: o agente recolhe a pergunta que a fala do Paulo já respondeu ou superou. Fica no
    /// chat, recolhida, e sai da contagem (como a ignorada, mas por decisão do agente).
    pub(super) fn dispensar_pergunta(&mut self, a: &Value) -> Result<Value, String> {
        let evento = a["evento"].as_u64().ok_or("informe `evento`: o número da pergunta (o #N que veio na nota do atelier)")? as usize;
        self.q(|q| validar_dispensa(&q.eventos, evento))?;
        let motivo = motivo_da_dispensa(a);
        let m = motivo.clone();
        // `ignorada` junto: quem só conhece a ignorada (contagem da lista, aba, sync de versão antiga) também a tira do caminho
        self.mudar_evento(evento, |e| {
            e["dispensada"] = json!(true);
            e["dispensada_motivo"] = json!(m);
            e["ignorada"] = json!(true);
        });
        self.ver_pendencias();
        self.gravar();
        if self.q(|q| ativas(&q.pendencias)) == 0 {
            self.avisar(if self.q(|q| q.trabalhando) || self.equipe_ativa() { "trabalhando" } else { "parado" });
        }
        Ok(json!(format!("Pergunta {evento} recolhida ({motivo}). Siga com a mensagem do Paulo.")))
    }

    /// Recalcula, e conta à tela se mudou.
    pub(super) fn ver_pendencias(&mut self) {
        let (formularios, permissoes) = (&self.formularios, &self.permissoes);
        let mudou = self.q(|q| {
            let l = calcular(&q.eventos, |tipo, i| if tipo == "formulario" { formularios.contains_key(&i) } else { permissoes.contains_key(&i) }, &q.equipe, &q.linha.estado["equipe_ignorada"]);
            (l != q.pendencias).then(|| { q.pendencias = l.clone(); l })
        });
        if let Some(l) = mudou {
            self.mandar(json!({ "op": "pendencias", "pendencias": l }));
        }
    }

    /// Tira da contagem, sem responder: `so` esta (o evento e, se for de alguém da equipe, a tarefa; o evento é então o da
    /// conversa dele), ou, sem ela, todas as que ainda contam.
    pub(super) fn ignorar(&mut self, so: Option<(usize, Option<i64>)>) {
        self.ver_pendencias();
        let alvos: Vec<(usize, Option<i64>)> = self.q(|q| {
            q.pendencias.iter().filter(|p| p["ignorada"] != true)
                .filter_map(|p| Some((p["evento"].as_u64()? as usize, p["tarefa"].as_i64())))
                .filter(|alvo| so.is_none_or(|s| s == *alvo))
                .collect()
        });
        if alvos.is_empty() {
            return;
        }
        // tudo de uma vez, e a lista nova uma vez só: a tela não passeia de uma à outra enquanto elas saem
        let mudados: Vec<(usize, Value)> = self.q(|q| {
            alvos.iter().filter(|a| a.1.is_none())
                .filter_map(|&(i, _)| q.eventos.get_mut(i).map(|e| { e["ignorada"] = json!(true); (i, e.clone()) }))
                .collect()
        });
        for (i, ev) in mudados {
            self.sujos.insert(i);
            self.mandar(json!({ "op": "ev", "i": i, "ev": ev }));
        }
        let equipe: Vec<Value> = alvos.iter().filter_map(|&(i, t)| Some(json!(chave_da_equipe(t?, i as u64)))).collect();
        if !equipe.is_empty() {
            // sem `mudar_linha`: ignorar não põe a conversa no alto da lista
            self.q(|q| {
                let mut l = q.linha.estado["equipe_ignorada"].as_array().cloned().unwrap_or_default();
                l.extend(equipe);
                // só as últimas: os pedidos antigos não voltam
                l.drain(..l.len().saturating_sub(50));
                q.linha.estado["equipe_ignorada"] = json!(l);
            });
            self.linha_suja = true;
        }
        self.ver_pendencias();
        self.gravar();
        // não sobrou nenhuma: a aba e o workspace deixam de dizer que ele espera você
        if self.q(|q| ativas(&q.pendencias)) == 0 {
            self.avisar(if self.q(|q| q.trabalhando) || self.equipe_ativa() { "trabalhando" } else { "parado" });
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn so_conta_o_que_ainda_se_responde() {
        let e = |t: &str, r: Value| json!({ "tipo": t, "resposta": r });
        let eventos = [
            e("pergunta", Value::Null), e("pergunta", json!("a")), e("permissao", Value::Null), e("permissao", Value::Null),
            e("formulario", Value::Null), e("texto", Value::Null), json!({ "tipo": "pergunta", "resposta": null, "ignorada": true }),
        ];
        let equipe = [json!({ "id": 4, "estado": "rodando" }), json!({ "id": 3, "estado": "esperando", "espera": { "evento": 8 } })];
        let l = calcular(&eventos, |_, i| i != 2, &equipe, &Value::Null);
        assert_eq!(l.iter().map(|p| p["evento"].as_u64().unwrap()).collect::<Vec<_>>(), [0, 3, 4, 6, 8], "o pedido que ninguém espera mais não conta");
        assert_eq!(ativas(&l), 4);
        assert_eq!(ativas(&calcular(&eventos, |_, i| i != 2, &equipe, &json!(["3:8"]))), 3);
    }
}
