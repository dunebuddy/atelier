//! "Reiniciar sessão": encerra o processo do agente e abre de novo, lendo outra vez a configuração, os servidores MCP,
//! as instruções e o modo (YOLO, Planejar). A conversa continua: `abrir_agente` retoma a sessão gravada, ou abre uma
//! nova, que recebe a conversa inteira na próxima mensagem. No meio de um turno, para o que estava em andamento (a tela
//! pede a confirmação antes).

use super::{agentes, erros::Quando, Ator};
use serde_json::json;
use std::time::Duration;

/// O que a tarefa da equipe recebe na sessão reaberta: sem isso ela ficaria parada, e o orquestrador esperando.
const CONTINUE: &str = "[atelier] A sua sessão foi reiniciada pelo Paulo no meio do trabalho. Continue a tarefa de onde parou e, ao terminar, devolva o relato.";

impl Ator {
    pub(super) async fn reiniciar(&mut self) {
        let no_meio = self.q(|q| q.trabalhando);
        if no_meio {
            for i in self.permissoes.keys().copied().collect::<Vec<_>>() {
                self.mudar_evento(i, |e| e["resposta"] = json!("cancelado"));
            }
            self.parar().await;
            // um instante para ele fechar o turno e guardar a sessão
            if let Some(rx) = self.turno.take() {
                let _ = tokio::time::timeout(Duration::from_secs(3), rx).await;
            }
            while let Some(Ok(e)) = self.entrada.as_mut().map(|r| r.try_recv()) {
                self.do_agente(e).await;
            }
            self.encerrar_agente();
            // sem seguir: a fila e a entrega da tarefa esperam a sessão nova
            self.fim_do_turno(Ok(json!({ "stopReason": "cancelled" })), false).await;
        }
        self.encerrar_agente();
        self.permissoes.clear();
        self.formularios.clear();
        self.ferramentas.clear();
        self.compactacoes.clear();
        self.corrente = None;
        self.q(|q| q.sugestao = None);
        let agente = self.q(|q| q.linha.agente.clone());
        let abriu = self.garantir().await;
        match &abriu {
            Ok(()) => {
                // a sessão retomada pode ter guardado o modo de antes: a próxima mensagem aplica o de agora
                self.planejar_aplicado = None;
                let como = if self.precisa_historico {
                    "Não deu para retomar a anterior: a próxima mensagem leva a conversa inteira."
                } else {
                    "A conversa continua de onde estava."
                };
                self.aviso(&format!("Sessão do {} reiniciada. {como}", agentes::nome(&agente)), "info");
            }
            Err(e) => self.aviso_de_erro(Quando::Abrir, &agente, e),
        }
        self.meta();
        self.gravar();
        if abriu.is_err() {
            if self.filha() {
                self.entregar = Some("falhou");
                self.tentar_entregar();
            }
            return;
        }
        if self.filha() && no_meio {
            self.q(|q| q.fila.insert(0, json!({ "id": 0, "texto": CONTINUE, "anexos": [], "oculto": true, "retorno": null })));
        }
        self.proxima_da_fila().await;
    }
}
