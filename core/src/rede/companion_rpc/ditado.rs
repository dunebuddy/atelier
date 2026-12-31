//! Ditado silencioso do Companion (`ditado_*`, capacidade `companion_ditado_nativo`): o celular grava, manda o áudio
//! em PCM16 e o motor nativo do PC (`crate::ditado`: Cohere Transcribe ou Nemotron) devolve o texto.
//!
//! Fluxo: `ditado_iniciar` (o servidor gera o `sessao_id`) → `ditado_audio` em ordem (`seq`) → `ditado_finalizar`
//! (texto final) ou `ditado_cancelar`.
//!
//! Garantias:
//! - o motor é **um só** no processo (`crate::ditado` é singleton), então só existe **uma** sessão por vez. O mesmo
//!   celular que abre outra encerra a anterior; outro celular recebe `ditado_ocupado` enquanto a sessão tiver tido
//!   atividade nos últimos 60 s (parada há mais que isso, é abandono e a nova assume). A tela do app ditando também
//!   conta como "ocupado";
//! - toda sessão fica presa a `(device_pub, sessao_id)`: outro celular recebe sempre `sessao_invalida`, exista o id ou
//!   não (sem oráculo). A política é a de qualquer RPC do Companion (papel, kill-switch, par ativo), sem exigir Workspace
//!   (o ditado é do celular, não de um Workspace);
//! - a inferência **nunca** roda com o mutex do estado preso: ela roda na tranca do motor (um mutex só dela), numa
//!   thread de `spawn_blocking` (o despacho do Companion já é assim), e as chamadas da mesma sessão ficam em fila;
//! - quadro de áudio: no máximo 256 KiB já decodificados, tamanho par, conversão `i16` little-endian → `f32`;
//! - queda da conexão, revogação, kill-switch e 10 min sem nenhum quadro descartam a sessão (a pausa de quem pensa
//!   entre uma frase e outra, de 1 a 5 min, não derruba nada). Enquanto ela existe, o modelo não sai da memória;
//! - queda e revogação também viram a **época** do celular (o kill-switch, a de todos): um `ditado_iniciar` que já
//!   estava rodando (o `abort` da tarefa não para um `spawn_blocking`) confere a época antes de gravar a sessão e de
//!   novo depois do `comecar`, e desiste se ela mudou, sem deixar sessão fantasma nem o modelo retido.

use super::*;
use crate::ditado::{Modelo, MotorDitado, MotorNativo};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// Tamanho máximo de um quadro de áudio já decodificado (256 KiB ≈ 8 s a 16 kHz).
pub const MAX_BYTES_PCM_QUADRO: usize = 256 * 1024;
/// Uma sessão com atividade dentro deste prazo impede outro celular de começar a sua.
pub const PRAZO_SESSAO_ATIVA: Duration = Duration::from_secs(60);
/// Sem nenhum quadro por este tempo, a sessão é descartada (a pausa de pensamento não entra: é de 1 a 5 min).
pub const TTL_OCIOSIDADE_DITADO: Duration = Duration::from_secs(600);
/// Teto de áudio de uma sessão (30 min a 16 kHz): ditado é mensagem, não gravação de reunião.
const TETO_AMOSTRAS_SESSAO: u64 = 16_000 * 60 * 30;

fn sessao_invalida() -> ErroCompanion {
    ErroCompanion::novo("sessao_invalida", "sessão de ditado desconhecida")
}

fn motor_erro(e: impl std::fmt::Display) -> ErroCompanion {
    ErroCompanion::novo("motor_erro", format!("o motor de ditado falhou: {e}"))
}

/// `sessao_id` gerado pelo servidor: 32 hexadecimais minúsculos.
pub fn sessao_id_valido(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Decodifica o `pcm16_b64` (PCM16 little-endian, 16 kHz, mono) para `f32` em [-1, 1): `amostra / 32768`.
pub fn decodificar_pcm16(pcm16_b64: &str) -> Result<Vec<f32>, ErroCompanion> {
    let b64 = pcm16_b64.trim();
    // base64 de 256 KiB com folga: nada maior é decodificado
    if b64.len() > MAX_BYTES_PCM_QUADRO.div_ceil(3) * 4 + 16 {
        return Err(ErroCompanion::novo("audio_grande", "quadro de áudio acima de 256 KiB"));
    }
    let bytes = BASE64_STD
        .decode(b64)
        .map_err(|_| ErroCompanion::novo("audio_invalido", "pcm16_b64 não é base64 válido"))?;
    if bytes.len() > MAX_BYTES_PCM_QUADRO {
        return Err(ErroCompanion::novo("audio_grande", "quadro de áudio acima de 256 KiB"));
    }
    if bytes.len() % 2 != 0 {
        return Err(ErroCompanion::novo("audio_invalido", "o PCM16 tem de ter um número par de bytes"));
    }
    Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect())
}

/// Nome curto do motor para o celular: `<modelo>/<onde>` (ex.: `cohere-transcribe-2.0-Q4_K_M/gpu`).
fn rotulo_motor(modelo: &Modelo, info: &Value) -> String {
    let nome = match &modelo.arquivo {
        Some(a) => a.strip_suffix(".gguf").unwrap_or(a).to_string(),
        None => modelo.repo.rsplit('/').next().unwrap_or(&modelo.repo).to_string(),
    };
    format!("{nome}/{}", info.get("onde").and_then(Value::as_str).unwrap_or("cpu"))
}

#[derive(Default)]
struct Andamento {
    ultimo_seq: Option<u64>,
    texto: String,
    rotulo: String,
    amostras: u64,
}

struct SessaoDitado {
    id: String,
    device_pub: [u8; 32],
    modelo: Modelo,
    ultima_atividade: Mutex<Instant>,
    /// Já saiu do mapa: quem ainda a tem na mão (esperando a tranca do motor) desiste.
    encerrada: AtomicBool,
    andamento: Mutex<Andamento>,
}

impl SessaoDitado {
    fn nova(device_pub: [u8; 32], modelo: Modelo) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            device_pub,
            modelo,
            ultima_atividade: Mutex::new(Instant::now()),
            encerrada: AtomicBool::new(false),
            andamento: Mutex::new(Andamento::default()),
        }
    }

    fn tocar(&self) {
        *self.ultima_atividade.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn ociosa_ha(&self) -> Duration {
        self.ultima_atividade.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }

    fn encerrada(&self) -> bool {
        self.encerrada.load(Ordering::Acquire)
    }

    fn andamento(&self) -> std::sync::MutexGuard<'_, Andamento> {
        self.andamento.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Quantas vezes as sessões foram derrubadas: `(todas, deste celular)`. Um `ditado_iniciar` guarda a época de quando
/// chegou e só vale se ela ainda for a mesma (ver o cabeçalho).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Epoca(u64, u64);

/// A sessão atual e as épocas, sob o mesmo mutex: conferir a época e gravar a sessão é uma coisa só.
#[derive(Default)]
struct Mapa {
    atual: Option<Arc<SessaoDitado>>,
    epoca_todas: u64,
    epoca_par: std::collections::HashMap<[u8; 32], u64>,
}

impl Mapa {
    fn epoca(&self, par_pub: &[u8; 32]) -> Epoca {
        Epoca(self.epoca_todas, self.epoca_par.get(par_pub).copied().unwrap_or(0))
    }

    fn virar_par(&mut self, par_pub: &[u8; 32]) {
        let e = self.epoca_par.entry(*par_pub).or_insert(0);
        *e = e.wrapping_add(1);
    }

    fn virar_todas(&mut self) {
        self.epoca_todas = self.epoca_todas.wrapping_add(1);
    }
}

fn sessao_encerrada_antes() -> ErroCompanion {
    // o mesmo código de uma sessão desconhecida: quem ainda ouve a resposta (raro: a conexão caiu) recomeça
    ErroCompanion::novo("sessao_invalida", "a sessão de ditado foi encerrada antes de começar")
}

/// O que o motor e as sessões compartilham. Hierarquia de travas: `tranca` (o motor) vem antes de `sessao` (o mapa);
/// o mapa nunca é segurado enquanto o motor trabalha.
struct Interno {
    motor: Mutex<Arc<dyn MotorDitado>>,
    sessao: Mutex<Mapa>,
    /// Quem mexe no motor (começar, aceitar, terminar, cancelar) segura esta tranca, e só ela.
    tranca: Mutex<()>,
}

impl Interno {
    fn motor(&self) -> Arc<dyn MotorDitado> {
        Arc::clone(&self.motor.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn mapa(&self) -> std::sync::MutexGuard<'_, Mapa> {
        self.sessao.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tranca(&self) -> std::sync::MutexGuard<'_, ()> {
        self.tranca.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A sessão do dono, atualizando a atividade. Qualquer outro caso (id desconhecido, de outro celular, já
    /// encerrada) é o mesmo erro.
    fn sessao_do_dono(&self, par_pub: &[u8; 32], sessao_id: &str) -> Result<Arc<SessaoDitado>, ErroCompanion> {
        let g = self.mapa();
        match g.atual.as_ref() {
            Some(s) if sessao_id_valido(sessao_id) && s.id == sessao_id && &s.device_pub == par_pub && !s.encerrada() => {
                s.tocar();
                Ok(Arc::clone(s))
            }
            _ => Err(sessao_invalida()),
        }
    }

    /// Tira `s` do mapa (se ainda é a atual) e a marca como encerrada. Devolve se era a atual.
    fn remover(&self, s: &Arc<SessaoDitado>) -> bool {
        let mut g = self.mapa();
        let atual = g.atual.as_ref().is_some_and(|x| Arc::ptr_eq(x, s));
        if atual {
            g.atual = None;
        }
        s.encerrada.store(true, Ordering::Release);
        atual
    }

    /// Com a tranca do motor já na mão: descarta a sessão e limpa o motor.
    fn descartar_sob_tranca(&self, s: &Arc<SessaoDitado>) {
        self.remover(s);
        self.motor().cancelar();
    }

    /// Tira a sessão do mapa se `f` diz que sim (depois de `virar` a época, na mesma seção crítica); o motor é limpo
    /// em segundo plano (quem chama pode estar numa tarefa assíncrona, e a tranca pode estar com uma inferência em curso).
    fn descartar_se(self: &Arc<Self>, virar: impl FnOnce(&mut Mapa), f: impl Fn(&SessaoDitado) -> bool) -> bool {
        let tirada = {
            let mut g = self.mapa();
            virar(&mut g);
            if g.atual.as_ref().is_some_and(|s| f(s)) { g.atual.take() } else { None }
        };
        let Some(s) = tirada else { return false };
        s.encerrada.store(true, Ordering::Release);
        let interno = Arc::clone(self);
        let subiu = std::thread::Builder::new().name("atelier-ditado-companion".into()).spawn(move || {
            let _t = interno.tranca();
            // outra sessão pode ter começado enquanto esperávamos a tranca: o motor já é dela
            if interno.mapa().atual.is_none() {
                interno.motor().cancelar();
            }
        });
        if subiu.is_err() && self.mapa().atual.is_none() {
            // sem a thread, o motor fica sujo até o próximo `comecar`, mas o modelo não pode ficar retido para sempre
            self.motor().soltar_retencao();
        }
        true
    }
}

/// Estado do ditado do Companion: a sessão única e o motor (o nativo; os testes trocam por um falso).
pub(crate) struct EstadoDitado {
    interno: Arc<Interno>,
}

/// Resposta de um quadro de áudio.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RespostaAudio {
    pub seq: u64,
    pub texto: String,
    pub motor: String,
}

impl Default for EstadoDitado {
    fn default() -> Self {
        Self {
            interno: Arc::new(Interno {
                motor: Mutex::new(Arc::new(MotorNativo)),
                sessao: Mutex::new(Mapa::default()),
                tranca: Mutex::new(()),
            }),
        }
    }
}

impl EstadoDitado {
    /// Troca o motor (testes: um falso, sem o modelo de 1,4 GB).
    pub(crate) fn definir_motor(&self, motor: Arc<dyn MotorDitado>) {
        *self.interno.motor.lock().unwrap_or_else(|e| e.into_inner()) = motor;
    }

    /// A época do celular agora: o `ditado_iniciar` a guarda **antes** de ir para o `spawn_blocking`.
    pub(crate) fn epoca(&self, par_pub: &[u8; 32]) -> Epoca {
        self.interno.mapa().epoca(par_pub)
    }

    /// Abre uma sessão para o celular, com a época de agora. Devolve `(sessao_id, motor)`.
    #[cfg(test)]
    pub(crate) fn iniciar(&self, par_pub: [u8; 32], idioma: Option<&str>) -> Result<(String, String), ErroCompanion> {
        self.iniciar_na_epoca(par_pub, idioma, self.epoca(&par_pub))
    }

    /// Abre uma sessão para o celular se a época dele ainda é `epoca` (ninguém o derrubou desde que o pedido chegou).
    /// Devolve `(sessao_id, motor)`.
    pub(crate) fn iniciar_na_epoca(
        &self,
        par_pub: [u8; 32],
        idioma: Option<&str>,
        epoca: Epoca,
    ) -> Result<(String, String), ErroCompanion> {
        let i = &self.interno;
        let motor = i.motor();
        let Some((modelo, na_placa)) = motor.modelo_nativo() else {
            return Err(ErroCompanion::novo(
                "ditado_indisponivel",
                "Nenhum modelo nativo de ditado baixado neste PC",
            ));
        };
        let nova = Arc::new(SessaoDitado::nova(par_pub, modelo.clone()));
        // decide e reserva numa seção crítica só: dois celulares começando juntos nunca ficam os dois com sessão
        let anterior = {
            let mut g = i.mapa();
            if g.epoca(&par_pub) != epoca {
                // a conexão caiu, o celular foi revogado ou o kill-switch desceu enquanto o pedido esperava
                return Err(sessao_encerrada_antes());
            }
            if let Some(s) = g.atual.as_ref()
                && s.device_pub != par_pub
                && s.ociosa_ha() < PRAZO_SESSAO_ATIVA
            {
                return Err(ErroCompanion::novo("ditado_ocupado", "o ditado do PC está em uso por outro celular"));
            }
            // com ou sem sessão ociosa no mapa: a tela ditando nunca é atropelada
            if motor.ocupado_pela_tela() {
                return Err(ErroCompanion::novo("ditado_ocupado", crate::ditado::OCUPADO_TELA));
            }
            g.atual.replace(Arc::clone(&nova))
        };
        if let Some(a) = anterior {
            // a anterior (do mesmo celular, ou de outro mas abandonada) deixa de valer; o `comecar` abaixo zera o motor
            a.encerrada.store(true, Ordering::Release);
        }
        let _t = i.tranca();
        if nova.encerrada() {
            // outra abertura passou na frente enquanto esperávamos a tranca
            return Err(ErroCompanion::novo("ditado_ocupado", "outra sessão de ditado assumiu o motor"));
        }
        let idioma = crate::ditado::idioma_do_companion(idioma);
        match motor.comecar(&modelo, idioma, na_placa) {
            Ok(_) if {
                // de novo, agora que o motor começou: derrubada no meio do `comecar` não pode deixar sessão nem retenção
                let g = i.mapa();
                g.epoca(&par_pub) != epoca || nova.encerrada()
            } =>
            {
                i.remover(&nova);
                if i.mapa().atual.is_none() {
                    motor.cancelar();
                }
                Err(sessao_encerrada_antes())
            }
            Ok(info) => {
                let rotulo = rotulo_motor(&modelo, &info);
                nova.andamento().rotulo = rotulo.clone();
                nova.tocar();
                Ok((nova.id.clone(), rotulo))
            }
            Err(e) if e == crate::ditado::OCUPADO_TELA => {
                // a tela começou entre a conferência acima e o `comecar` (conferido de novo lá, sob o modelo)
                i.remover(&nova);
                Err(ErroCompanion::novo("ditado_ocupado", crate::ditado::OCUPADO_TELA))
            }
            Err(e) => {
                i.remover(&nova);
                motor.cancelar();
                Err(motor_erro(e))
            }
        }
    }

    /// Mais áudio da sessão do dono. Um `seq` já visto não toca o motor de novo (a resposta é a do ponto onde está).
    pub(crate) fn audio(
        &self,
        par_pub: [u8; 32],
        sessao_id: &str,
        seq: u64,
        pcm16_b64: &str,
    ) -> Result<RespostaAudio, ErroCompanion> {
        let i = &self.interno;
        let s = i.sessao_do_dono(&par_pub, sessao_id)?;
        let pcm = decodificar_pcm16(pcm16_b64)?;
        let _t = i.tranca();
        if s.encerrada() {
            return Err(sessao_invalida());
        }
        let atual = |s: &SessaoDitado| {
            let a = s.andamento();
            RespostaAudio { seq, texto: a.texto.clone(), motor: a.rotulo.clone() }
        };
        {
            let a = s.andamento();
            if a.ultimo_seq.is_some_and(|u| seq <= u) || pcm.is_empty() {
                drop(a);
                s.tocar();
                return Ok(atual(&s));
            }
            if a.amostras.saturating_add(pcm.len() as u64) > TETO_AMOSTRAS_SESSAO {
                drop(a);
                i.descartar_sob_tranca(&s);
                return Err(ErroCompanion::novo("ditado_longo_demais", "o ditado passou do limite de 30 minutos de áudio"));
            }
        }
        match i.motor().aceitar(&pcm) {
            Ok((texto, info)) => {
                let mut a = s.andamento();
                a.ultimo_seq = Some(seq);
                a.amostras += pcm.len() as u64;
                a.texto = texto;
                a.rotulo = rotulo_motor(&s.modelo, &info);
                drop(a);
                s.tocar();
                Ok(atual(&s))
            }
            Err(e) => {
                // o fluxo do motor ficou torto: a sessão não segue; o celular cai no reconhecedor dele
                i.descartar_sob_tranca(&s);
                Err(motor_erro(e))
            }
        }
    }

    /// Fecha a fala da sessão do dono e devolve o texto final. A sessão acaba aqui, com ou sem erro do motor.
    pub(crate) fn finalizar(&self, par_pub: [u8; 32], sessao_id: &str) -> Result<String, ErroCompanion> {
        let i = &self.interno;
        let s = i.sessao_do_dono(&par_pub, sessao_id)?;
        let _t = i.tranca();
        if s.encerrada() {
            return Err(sessao_invalida());
        }
        match i.motor().terminar() {
            Ok(texto) => {
                i.remover(&s);
                Ok(texto)
            }
            Err(e) => {
                i.descartar_sob_tranca(&s);
                Err(motor_erro(e))
            }
        }
    }

    /// Cancela a sessão do dono (sem texto final).
    pub(crate) fn cancelar(&self, par_pub: [u8; 32], sessao_id: &str) -> Result<(), ErroCompanion> {
        let i = &self.interno;
        let s = i.sessao_do_dono(&par_pub, sessao_id)?;
        // sai do mapa já: quem estiver na fila da tranca desiste; só então espera a inferência em curso
        i.remover(&s);
        let _t = i.tranca();
        if i.mapa().atual.is_none() {
            i.motor().cancelar();
        }
        Ok(())
    }

    /// A conexão do celular caiu, ele foi revogado/suspenso ou perdeu o acesso: a sessão dele acaba.
    pub(crate) fn descartar_do_par(&self, par_pub: &[u8; 32]) -> bool {
        self.interno.descartar_se(|m| m.virar_par(par_pub), |s| &s.device_pub == par_pub)
    }

    /// Kill-switch ou parada da rede: toda sessão acaba.
    pub(crate) fn descartar_todas(&self) -> bool {
        self.interno.descartar_se(Mapa::virar_todas, |_| true)
    }

    /// Faxina periódica: a sessão sem nenhum quadro há 10 min acaba.
    pub(crate) fn faxinar(&self) -> bool {
        self.interno.descartar_se(|_| {}, |s| s.ociosa_ha() >= TTL_OCIOSIDADE_DITADO)
    }

    /// Dono da sessão ativa (para a revalidação de revogados).
    pub(crate) fn dono_da_sessao(&self) -> Option<[u8; 32]> {
        self.interno.mapa().atual.as_ref().map(|s| s.device_pub)
    }
}

impl RedeGerente {
    /// Troca o motor do ditado do Companion (testes, sem o modelo nativo).
    pub(crate) fn definir_motor_ditado(&self, motor: Arc<dyn MotorDitado>) {
        self.companion.ditado.definir_motor(motor);
    }

    /// Política do Companion para o ditado: papel `Companion`, par ativo no log e kill-switch desligado. Sem Workspace.
    fn politica_ditado(&self, par_pub: [u8; 32]) -> Result<(), ErroCompanion> {
        self.politica_companion(par_pub, "").map(|_| ())
    }

    fn ditado_iniciar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        idioma: Option<&str>,
        epoca: Epoca,
    ) -> Result<MensagemRpc, ErroCompanion> {
        self.politica_ditado(par_pub)?;
        let (sessao_id, motor) = self.companion.ditado.iniciar_na_epoca(par_pub, idioma, epoca)?;
        Ok(MensagemRpc::DitadoIniciarResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            sessao_id: Some(sessao_id),
            motor: Some(motor),
            erro: None,
            codigo: None,
        })
    }

    fn ditado_audio_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: &str,
        sessao_id: &str,
        seq: u64,
        pcm16_b64: &str,
    ) -> Result<MensagemRpc, ErroCompanion> {
        self.politica_ditado(par_pub)?;
        let r = self.companion.ditado.audio(par_pub, sessao_id, seq, pcm16_b64)?;
        Ok(MensagemRpc::DitadoAudioResp {
            request_uuid: request_uuid.to_string(),
            ok: true,
            sessao_id: Some(sessao_id.to_string()),
            seq: Some(r.seq),
            texto: Some(r.texto),
            motor: Some(r.motor),
            erro: None,
            codigo: None,
        })
    }

    /// `ditado_iniciar` com a época guardada quando o quadro chegou (antes do `spawn_blocking`).
    pub(super) fn responder_ditado_iniciar_sync(
        &self,
        par_pub: [u8; 32],
        request_uuid: String,
        idioma: Option<String>,
        epoca: Epoca,
    ) -> MensagemRpc {
        self.ditado_iniciar_sync(par_pub, &request_uuid, idioma.as_deref(), epoca).unwrap_or_else(|e| {
            MensagemRpc::DitadoIniciarResp {
                request_uuid,
                ok: false,
                sessao_id: None,
                motor: None,
                erro: Some(e.mensagem),
                codigo: Some(e.codigo.to_string()),
            }
        })
    }

    /// Roteia os quadros `ditado_*` (chamado por `responder_rpc_companion_sync`).
    pub(super) fn responder_ditado_sync(&self, par_pub: [u8; 32], msg: MensagemRpc) -> Option<MensagemRpc> {
        Some(match msg {
            MensagemRpc::DitadoIniciar { request_uuid, idioma } => {
                let epoca = self.companion.ditado.epoca(&par_pub);
                self.responder_ditado_iniciar_sync(par_pub, request_uuid, idioma, epoca)
            }
            MensagemRpc::DitadoAudio { request_uuid, sessao_id, seq, pcm16_b64 } => self
                .ditado_audio_sync(par_pub, &request_uuid, &sessao_id, seq, &pcm16_b64)
                .unwrap_or_else(|e| MensagemRpc::DitadoAudioResp {
                    request_uuid,
                    ok: false,
                    sessao_id: None,
                    seq: Some(seq),
                    texto: None,
                    motor: None,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            MensagemRpc::DitadoFinalizar { request_uuid, sessao_id } => self
                .politica_ditado(par_pub)
                .and_then(|_| self.companion.ditado.finalizar(par_pub, &sessao_id))
                .map(|texto| MensagemRpc::DitadoFinalizarResp {
                    request_uuid: request_uuid.clone(),
                    ok: true,
                    sessao_id: Some(sessao_id.clone()),
                    texto: Some(texto),
                    erro: None,
                    codigo: None,
                })
                .unwrap_or_else(|e| MensagemRpc::DitadoFinalizarResp {
                    request_uuid,
                    ok: false,
                    sessao_id: None,
                    texto: None,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            MensagemRpc::DitadoCancelar { request_uuid, sessao_id } => self
                .politica_ditado(par_pub)
                .and_then(|_| self.companion.ditado.cancelar(par_pub, &sessao_id))
                .map(|_| MensagemRpc::DitadoCancelarResp {
                    request_uuid: request_uuid.clone(),
                    ok: true,
                    erro: None,
                    codigo: None,
                })
                .unwrap_or_else(|e| MensagemRpc::DitadoCancelarResp {
                    request_uuid,
                    ok: false,
                    erro: Some(e.mensagem),
                    codigo: Some(e.codigo.to_string()),
                }),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const A: [u8; 32] = [1; 32];
    const B: [u8; 32] = [2; 32];

    /// Motor falso: cada bloco de áudio acrescenta uma palavra ao texto parcial.
    struct Falso {
        modelo: Mutex<Option<(Modelo, bool)>>,
        tela: AtomicBool,
        falha_aceitar: AtomicBool,
        cancelados: AtomicUsize,
        log: Mutex<Vec<String>>,
        audios: Mutex<Vec<Vec<f32>>>,
    }

    impl Falso {
        fn novo() -> Arc<Self> {
            Arc::new(Self {
                modelo: Mutex::new(Some((crate::ditado::modelo_cohere(), true))),
                tela: AtomicBool::new(false),
                falha_aceitar: AtomicBool::new(false),
                cancelados: AtomicUsize::new(0),
                log: Mutex::new(Vec::new()),
                audios: Mutex::new(Vec::new()),
            })
        }
    }

    impl MotorDitado for Falso {
        fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
            self.modelo.lock().unwrap().clone()
        }
        fn ocupado_pela_tela(&self) -> bool {
            self.tela.load(Ordering::Acquire)
        }
        fn comecar(&self, _m: &Modelo, idioma: &str, na_placa: bool) -> Result<Value, String> {
            self.log.lock().unwrap().push(format!("comecar:{idioma}:{na_placa}"));
            self.audios.lock().unwrap().clear();
            Ok(json!({ "onde": "gpu" }))
        }
        fn aceitar(&self, audio: &[f32]) -> Result<(String, Value), String> {
            if self.falha_aceitar.load(Ordering::Acquire) {
                return Err("o modelo travou".into());
            }
            let mut a = self.audios.lock().unwrap();
            a.push(audio.to_vec());
            let texto = ["um", "dois", "tres", "quatro"][..a.len().min(4)].join(" ");
            Ok((texto, json!({ "onde": "gpu" })))
        }
        fn terminar(&self) -> Result<String, String> {
            self.log.lock().unwrap().push("terminar".into());
            Ok(format!("{}.", ["um", "dois", "tres"][..self.audios.lock().unwrap().len().min(3)].join(" ")))
        }
        fn cancelar(&self) {
            self.cancelados.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn estado(motor: &Arc<Falso>) -> EstadoDitado {
        let e = EstadoDitado::default();
        e.definir_motor(motor.clone());
        e
    }

    fn pcm(amostras: &[i16]) -> String {
        BASE64_STD.encode(amostras.iter().flat_map(|a| a.to_le_bytes()).collect::<Vec<u8>>())
    }

    fn esperar(cond: impl Fn() -> bool, o_que: &str) {
        let ini = Instant::now();
        while !cond() {
            assert!(ini.elapsed() < Duration::from_secs(3), "demorou demais: {o_que}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn envelhecer(e: &EstadoDitado, ha: Duration) {
        let g = e.interno.mapa();
        *g.atual.as_ref().unwrap().ultima_atividade.lock().unwrap() = Instant::now().checked_sub(ha).unwrap();
    }

    #[test]
    fn pcm16_vira_f32_little_endian_e_recusa_grande_impar_e_base64_ruim() {
        let f = decodificar_pcm16(&pcm(&[0, 16384, -16384, 32767, -32768])).unwrap();
        assert_eq!(f, vec![0.0, 0.5, -0.5, 32767.0 / 32768.0, -1.0]);
        // little-endian de verdade: 0x0100 = 256 → bytes [0x00, 0x01]
        assert_eq!(decodificar_pcm16(&BASE64_STD.encode([0x00u8, 0x01])).unwrap(), vec![256.0 / 32768.0]);
        assert!(decodificar_pcm16("").unwrap().is_empty());

        let no_limite = BASE64_STD.encode(vec![0u8; MAX_BYTES_PCM_QUADRO]);
        assert_eq!(decodificar_pcm16(&no_limite).unwrap().len(), MAX_BYTES_PCM_QUADRO / 2);
        let grande = BASE64_STD.encode(vec![0u8; MAX_BYTES_PCM_QUADRO + 2]);
        assert_eq!(decodificar_pcm16(&grande).unwrap_err().codigo, "audio_grande");
        // texto absurdo nem chega a ser decodificado
        assert_eq!(decodificar_pcm16(&"A".repeat(10 * 1024 * 1024)).unwrap_err().codigo, "audio_grande");
        assert_eq!(decodificar_pcm16(&BASE64_STD.encode([1u8, 2, 3])).unwrap_err().codigo, "audio_invalido");
        assert_eq!(decodificar_pcm16("não é base64!").unwrap_err().codigo, "audio_invalido");
    }

    #[test]
    fn rotulo_do_motor_diz_o_modelo_e_onde_roda() {
        let info = json!({ "onde": "gpu" });
        assert_eq!(rotulo_motor(&crate::ditado::modelo_cohere(), &info), "cohere-transcribe-2.0-Q4_K_M/gpu");
        assert_eq!(rotulo_motor(&crate::ditado::modelo_nemotron(), &json!({})), "nemotron-3.5-asr-streaming-0.6b-onnx-int4/cpu");
    }

    #[test]
    fn sessao_id_e_32_hexadecimais_minusculos() {
        assert!(sessao_id_valido(&uuid::Uuid::new_v4().simple().to_string()));
        for ruim in ["", "abc", "../../x", &"A".repeat(32), &"g".repeat(32), &"a".repeat(33)] {
            assert!(!sessao_id_valido(ruim), "{ruim}");
        }
    }

    #[test]
    fn fluxo_completo_com_tres_blocos_e_texto_final() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, motor) = e.iniciar(A, Some("pt")).unwrap();
        assert!(sessao_id_valido(&id), "{id}");
        assert_eq!(motor, "cohere-transcribe-2.0-Q4_K_M/gpu");
        assert_eq!(m.log.lock().unwrap().as_slice(), ["comecar:pt-BR:true"], "pt vira pt-BR; Cohere roda na placa");

        let r1 = e.audio(A, &id, 0, &pcm(&[0, 16384])).unwrap();
        assert_eq!((r1.seq, r1.texto.as_str()), (0, "um"));
        let r2 = e.audio(A, &id, 1, &pcm(&[-16384, 32767])).unwrap();
        assert_eq!(r2.texto, "um dois");
        let r3 = e.audio(A, &id, 2, &pcm(&[-32768])).unwrap();
        assert_eq!((r3.texto.as_str(), r3.motor.as_str()), ("um dois tres", "cohere-transcribe-2.0-Q4_K_M/gpu"));
        assert_eq!(
            *m.audios.lock().unwrap(),
            vec![vec![0.0, 0.5], vec![-0.5, 32767.0 / 32768.0], vec![-1.0]],
            "i16 LE → f32 por amostra / 32768"
        );

        assert_eq!(e.finalizar(A, &id).unwrap(), "um dois tres.");
        assert!(e.dono_da_sessao().is_none());
        // a sessão acabou: nada mais vale
        assert_eq!(e.audio(A, &id, 3, &pcm(&[1])).unwrap_err().codigo, "sessao_invalida");
        assert_eq!(e.finalizar(A, &id).unwrap_err().codigo, "sessao_invalida");
        assert_eq!(e.cancelar(A, &id).unwrap_err().codigo, "sessao_invalida");
    }

    #[test]
    fn seq_repetido_ou_antigo_nao_toca_o_motor_e_quadro_vazio_so_renova() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        assert_eq!(*m.log.lock().unwrap(), vec!["comecar:auto:true".to_string()], "sem idioma: detecta sozinho");
        assert_eq!(e.audio(A, &id, 5, &pcm(&[1, 2])).unwrap().texto, "um");
        // a resposta se perdeu e o celular repete o quadro: a mesma resposta, sem alimentar o motor de novo
        assert_eq!(e.audio(A, &id, 5, &pcm(&[1, 2])).unwrap().texto, "um");
        assert_eq!(e.audio(A, &id, 4, &pcm(&[9])).unwrap().texto, "um");
        assert_eq!(m.audios.lock().unwrap().len(), 1);
        // quadro vazio (batimento): renova a atividade e devolve o texto de agora
        envelhecer(&e, Duration::from_secs(30));
        assert_eq!(e.audio(A, &id, 6, "").unwrap().texto, "um");
        assert!(e.interno.mapa().atual.as_ref().unwrap().ociosa_ha() < Duration::from_secs(5));
        assert_eq!(m.audios.lock().unwrap().len(), 1);
        // pulo no seq é aceito (um quadro perdido não derruba o ditado)
        assert_eq!(e.audio(A, &id, 9, &pcm(&[3])).unwrap().texto, "um dois");
    }

    #[test]
    fn audio_grande_e_invalido_nao_derrubam_a_sessao() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        let grande = BASE64_STD.encode(vec![0u8; MAX_BYTES_PCM_QUADRO + 2]);
        assert_eq!(e.audio(A, &id, 0, &grande).unwrap_err().codigo, "audio_grande");
        assert_eq!(e.audio(A, &id, 0, &BASE64_STD.encode([1u8, 2, 3])).unwrap_err().codigo, "audio_invalido");
        assert_eq!(e.audio(A, &id, 0, "%%%").unwrap_err().codigo, "audio_invalido");
        assert_eq!(e.audio(A, &id, 0, &pcm(&[7])).unwrap().texto, "um");
    }

    #[test]
    fn outro_celular_so_recebe_sessao_invalida_sem_oraculo() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        let inventado = uuid::Uuid::new_v4().simple().to_string();
        for alvo in [id.as_str(), inventado.as_str(), "../../x", ""] {
            let erros = [
                e.audio(B, alvo, 0, &pcm(&[1])).unwrap_err(),
                e.finalizar(B, alvo).unwrap_err(),
                e.cancelar(B, alvo).unwrap_err(),
            ];
            for er in erros {
                assert_eq!(er, sessao_invalida(), "{alvo}");
            }
        }
        // o dono segue com a sessão intacta e nada foi cancelado
        assert_eq!(m.cancelados.load(Ordering::Acquire), 0);
        assert_eq!(e.audio(A, &id, 0, &pcm(&[1])).unwrap().texto, "um");
    }

    #[test]
    fn ocupado_para_outro_celular_ativo_e_assume_a_abandonada() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id_a, _) = e.iniciar(A, None).unwrap();
        let ocupado = e.iniciar(B, None).unwrap_err();
        assert_eq!(ocupado.codigo, "ditado_ocupado");
        // 59 s ainda é ativa; ≥ 60 s é abandono
        envelhecer(&e, Duration::from_secs(59));
        assert_eq!(e.iniciar(B, None).unwrap_err().codigo, "ditado_ocupado");
        envelhecer(&e, PRAZO_SESSAO_ATIVA);
        let (id_b, _) = e.iniciar(B, None).unwrap();
        assert_ne!(id_a, id_b);
        assert_eq!(e.dono_da_sessao(), Some(B));
        // a sessão abandonada de A deixou de valer
        assert_eq!(e.audio(A, &id_a, 0, &pcm(&[1])).unwrap_err().codigo, "sessao_invalida");
        assert_eq!(e.audio(B, &id_b, 0, &pcm(&[1])).unwrap().texto, "um");
    }

    #[test]
    fn mesmo_celular_que_reabre_encerra_a_anterior() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id1, _) = e.iniciar(A, None).unwrap();
        e.audio(A, &id1, 0, &pcm(&[1])).unwrap();
        let (id2, _) = e.iniciar(A, Some("en")).unwrap();
        assert_ne!(id1, id2);
        assert_eq!(e.audio(A, &id1, 1, &pcm(&[1])).unwrap_err().codigo, "sessao_invalida");
        assert_eq!(e.audio(A, &id2, 0, &pcm(&[1])).unwrap().texto, "um", "o motor recomeçou do zero");
        assert_eq!(m.log.lock().unwrap().last().unwrap(), "comecar:en-US:true");
    }

    #[test]
    fn a_tela_do_app_ditando_conta_como_ocupado() {
        let m = Falso::novo();
        let e = estado(&m);
        m.tela.store(true, Ordering::Release);
        assert_eq!(e.iniciar(A, None).unwrap_err().codigo, "ditado_ocupado");
        m.tela.store(false, Ordering::Release);
        e.iniciar(A, None).unwrap();
        // a tela começou depois (a sessão do celular ficou ociosa): reabrir por cima não atropela a tela
        m.tela.store(true, Ordering::Release);
        let er = e.iniciar(A, None).unwrap_err();
        assert_eq!(er.codigo, "ditado_ocupado");
        assert_eq!(er.mensagem, crate::ditado::OCUPADO_TELA);
        // nem um outro celular que assumiria a sessão abandonada
        envelhecer(&e, PRAZO_SESSAO_ATIVA);
        assert_eq!(e.iniciar(B, None).unwrap_err().codigo, "ditado_ocupado");
        assert_eq!(e.dono_da_sessao(), Some(A), "a sessão ociosa segue como estava");
        m.tela.store(false, Ordering::Release);
        e.iniciar(A, None).unwrap();
    }

    #[test]
    fn sem_modelo_nativo_baixado_e_ditado_indisponivel() {
        let m = Falso::novo();
        *m.modelo.lock().unwrap() = None;
        let e = estado(&m);
        let er = e.iniciar(A, None).unwrap_err();
        assert_eq!(er.codigo, "ditado_indisponivel");
        assert_eq!(er.mensagem, "Nenhum modelo nativo de ditado baixado neste PC");
        assert!(e.dono_da_sessao().is_none());
        assert!(m.log.lock().unwrap().is_empty(), "nada foi carregado");
    }

    #[test]
    fn erro_do_motor_no_comecar_ou_no_audio_encerra_a_sessao() {
        struct Quebrado;
        impl MotorDitado for Quebrado {
            fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
                Some((crate::ditado::modelo_nemotron(), false))
            }
            fn ocupado_pela_tela(&self) -> bool {
                false
            }
            fn comecar(&self, _: &Modelo, _: &str, _: bool) -> Result<Value, String> {
                Err("sem memória".into())
            }
            fn aceitar(&self, _: &[f32]) -> Result<(String, Value), String> {
                unreachable!()
            }
            fn terminar(&self) -> Result<String, String> {
                unreachable!()
            }
            fn cancelar(&self) {}
        }
        let e = EstadoDitado::default();
        e.definir_motor(Arc::new(Quebrado));
        let er = e.iniciar(A, None).unwrap_err();
        assert_eq!(er.codigo, "motor_erro");
        assert!(er.mensagem.contains("sem memória"), "{er:?}");
        assert!(e.dono_da_sessao().is_none(), "uma abertura que falhou não deixa sessão");

        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        m.falha_aceitar.store(true, Ordering::Release);
        assert_eq!(e.audio(A, &id, 0, &pcm(&[1])).unwrap_err().codigo, "motor_erro");
        assert!(e.dono_da_sessao().is_none());
        assert_eq!(m.cancelados.load(Ordering::Acquire), 1, "o motor foi limpo");
        // com a sessão encerrada, outro celular já pode ditar
        assert!(e.iniciar(B, None).is_ok());
    }

    #[test]
    fn cancelar_encerra_e_limpa_o_motor() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        e.audio(A, &id, 0, &pcm(&[1])).unwrap();
        e.cancelar(A, &id).unwrap();
        assert_eq!(m.cancelados.load(Ordering::Acquire), 1);
        assert!(e.dono_da_sessao().is_none());
        assert_eq!(e.finalizar(A, &id).unwrap_err().codigo, "sessao_invalida");
        assert!(!m.log.lock().unwrap().contains(&"terminar".to_string()), "cancelar não lê o resto do áudio");
        // e outro celular pode começar na hora
        assert!(e.iniciar(B, None).is_ok());
    }

    #[test]
    fn queda_revogacao_kill_switch_e_ttl_descartam_a_sessao() {
        let m = Falso::novo();
        let e = estado(&m);

        // conexão caiu / celular revogado: só a sessão dele
        e.iniciar(A, None).unwrap();
        assert!(!e.descartar_do_par(&B));
        assert!(e.dono_da_sessao().is_some());
        assert!(e.descartar_do_par(&A));
        assert!(e.dono_da_sessao().is_none());
        esperar(|| m.cancelados.load(Ordering::Acquire) == 1, "motor limpo após a queda");

        // kill-switch: todas
        let (id, _) = e.iniciar(B, None).unwrap();
        assert!(e.descartar_todas());
        assert_eq!(e.audio(B, &id, 0, &pcm(&[1])).unwrap_err().codigo, "sessao_invalida");
        esperar(|| m.cancelados.load(Ordering::Acquire) == 2, "motor limpo após o kill-switch");
        assert!(!e.descartar_todas(), "sem sessão, nada a descartar");

        // TTL de 10 min: uma pausa de pensamento de 5 min não derruba, 10 min derruba
        let (id, _) = e.iniciar(A, None).unwrap();
        envelhecer(&e, Duration::from_secs(5 * 60));
        assert!(!e.faxinar());
        assert_eq!(e.audio(A, &id, 0, &pcm(&[1])).unwrap().texto, "um", "voltou depois de pensar 5 min");
        envelhecer(&e, TTL_OCIOSIDADE_DITADO - Duration::from_secs(1));
        assert!(!e.faxinar());
        envelhecer(&e, TTL_OCIOSIDADE_DITADO);
        assert!(e.faxinar());
        assert_eq!(e.audio(A, &id, 1, &pcm(&[1])).unwrap_err().codigo, "sessao_invalida");
        esperar(|| m.cancelados.load(Ordering::Acquire) == 3, "motor limpo após o TTL");
    }

    #[test]
    fn a_limpeza_assincrona_nao_atrapalha_uma_sessao_nova() {
        let m = Falso::novo();
        let e = estado(&m);
        e.iniciar(A, None).unwrap();
        // segura a tranca do motor: a limpeza de A fica esperando e, nesse meio tempo, B abre a sua
        let tranca = e.interno.tranca();
        assert!(e.descartar_do_par(&A));
        let interno = Arc::clone(&e.interno);
        let nova = std::thread::spawn(move || {
            let e2 = EstadoDitado { interno };
            e2.iniciar(B, None)
        });
        std::thread::sleep(Duration::from_millis(100));
        drop(tranca);
        let (id_b, _) = nova.join().unwrap().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(e.dono_da_sessao(), Some(B));
        assert_eq!(e.audio(B, &id_b, 0, &pcm(&[1])).unwrap().texto, "um");
        assert_eq!(m.cancelados.load(Ordering::Acquire), 0, "a limpeza velha não pode zerar o motor da sessão nova");
    }

    #[test]
    fn teto_de_audio_por_sessao() {
        let m = Falso::novo();
        let e = estado(&m);
        let (id, _) = e.iniciar(A, None).unwrap();
        e.interno.mapa().atual.as_ref().unwrap().andamento().amostras = TETO_AMOSTRAS_SESSAO;
        assert_eq!(e.audio(A, &id, 0, &pcm(&[1])).unwrap_err().codigo, "ditado_longo_demais");
        assert!(e.dono_da_sessao().is_none());
    }

    #[test]
    fn duas_chamadas_da_mesma_sessao_ficam_em_fila_e_nunca_prendem_o_mapa() {
        struct Lento(AtomicUsize, AtomicUsize);
        impl MotorDitado for Lento {
            fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
                Some((crate::ditado::modelo_nemotron(), false))
            }
            fn ocupado_pela_tela(&self) -> bool {
                false
            }
            fn comecar(&self, _: &Modelo, _: &str, _: bool) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn aceitar(&self, _: &[f32]) -> Result<(String, Value), String> {
                // se duas inferências rodassem juntas, o contador passaria de 1
                let n = self.0.fetch_add(1, Ordering::AcqRel) + 1;
                self.1.fetch_max(n, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(80));
                self.0.fetch_sub(1, Ordering::AcqRel);
                Ok((String::new(), json!({})))
            }
            fn terminar(&self) -> Result<String, String> {
                Ok(String::new())
            }
            fn cancelar(&self) {}
        }
        let motor = Arc::new(Lento(AtomicUsize::new(0), AtomicUsize::new(0)));
        let e = Arc::new(EstadoDitado::default());
        e.definir_motor(motor.clone());
        let (id, _) = e.iniciar(A, None).unwrap();
        let hs: Vec<_> = (0..4u64)
            .map(|n| {
                let (e, id) = (Arc::clone(&e), id.clone());
                std::thread::spawn(move || e.audio(A, &id, n, &pcm(&[1])))
            })
            .collect();
        // com o motor ocupado, o mapa continua livre: dá para consultar e tentar abrir como outro celular
        std::thread::sleep(Duration::from_millis(30));
        let ini = Instant::now();
        assert_eq!(e.dono_da_sessao(), Some(A));
        assert_eq!(e.iniciar(B, None).unwrap_err().codigo, "ditado_ocupado");
        assert!(ini.elapsed() < Duration::from_millis(60), "o mapa ficou preso durante a inferência");
        for h in hs {
            h.join().unwrap().unwrap();
        }
        assert_eq!(motor.1.load(Ordering::Acquire), 1, "no máximo uma inferência por vez");
    }

    /// Motor que para num ponto (`modelo_nativo` ou `comecar`) até o teste soltar, e conta a retenção do modelo.
    struct Pausavel {
        pausar_no_comecar: bool,
        chegou: Mutex<std::sync::mpsc::Sender<()>>,
        soltar: Mutex<std::sync::mpsc::Receiver<()>>,
        retido: AtomicBool,
        comecos: AtomicUsize,
    }

    impl Pausavel {
        fn novo(pausar_no_comecar: bool) -> (Arc<Self>, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
            let (tx_chegou, rx_chegou) = std::sync::mpsc::channel();
            let (tx_soltar, rx_soltar) = std::sync::mpsc::channel();
            let m = Arc::new(Self {
                pausar_no_comecar,
                chegou: Mutex::new(tx_chegou),
                soltar: Mutex::new(rx_soltar),
                retido: AtomicBool::new(false),
                comecos: AtomicUsize::new(0),
            });
            (m, rx_chegou, tx_soltar)
        }

        fn pausar(&self) {
            let _ = self.chegou.lock().unwrap().send(());
            let _ = self.soltar.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
    }

    impl MotorDitado for Pausavel {
        fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
            if !self.pausar_no_comecar {
                self.pausar();
            }
            Some((crate::ditado::modelo_nemotron(), false))
        }
        fn ocupado_pela_tela(&self) -> bool {
            false
        }
        fn comecar(&self, _: &Modelo, _: &str, _: bool) -> Result<Value, String> {
            if self.pausar_no_comecar {
                self.pausar();
            }
            self.comecos.fetch_add(1, Ordering::AcqRel);
            self.retido.store(true, Ordering::Release);
            Ok(json!({}))
        }
        fn aceitar(&self, _: &[f32]) -> Result<(String, Value), String> {
            Ok((String::new(), json!({})))
        }
        fn terminar(&self) -> Result<String, String> {
            self.retido.store(false, Ordering::Release);
            Ok(String::new())
        }
        fn cancelar(&self) {
            self.retido.store(false, Ordering::Release);
        }
        fn soltar_retencao(&self) {
            self.retido.store(false, Ordering::Release);
        }
    }

    #[test]
    fn queda_durante_a_politica_ou_o_modelo_nao_deixa_sessao_fantasma() {
        let (m, chegou, soltar) = Pausavel::novo(false);
        let e = Arc::new(EstadoDitado::default());
        e.definir_motor(m.clone());
        let e2 = Arc::clone(&e);
        let h = std::thread::spawn(move || e2.iniciar(A, None));
        chegou.recv_timeout(Duration::from_secs(3)).unwrap();
        // a conexão cai com o `ditado_iniciar` ainda no bloqueante: não há sessão para descartar, mas a época vira
        assert!(!e.descartar_do_par(&A));
        soltar.send(()).unwrap();
        assert_eq!(h.join().unwrap().unwrap_err(), sessao_encerrada_antes());
        assert!(e.dono_da_sessao().is_none(), "nada de sessão fantasma");
        assert_eq!(m.comecos.load(Ordering::Acquire), 0, "o motor nem chegou a começar");
        assert!(!m.retido.load(Ordering::Acquire));
    }

    #[test]
    fn queda_durante_o_comecar_solta_a_sessao_e_a_retencao() {
        let (m, chegou, soltar) = Pausavel::novo(true);
        let e = Arc::new(EstadoDitado::default());
        e.definir_motor(m.clone());
        let e2 = Arc::clone(&e);
        let h = std::thread::spawn(move || e2.iniciar(A, None));
        chegou.recv_timeout(Duration::from_secs(3)).unwrap();
        // a sessão já está no mapa e o motor está começando (com a tranca): a revogação a tira dali
        assert!(e.descartar_do_par(&A));
        soltar.send(()).unwrap();
        assert_eq!(h.join().unwrap().unwrap_err(), sessao_encerrada_antes());
        assert!(e.dono_da_sessao().is_none());
        assert_eq!(m.comecos.load(Ordering::Acquire), 1);
        esperar(|| !m.retido.load(Ordering::Acquire), "a retenção do modelo foi solta");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!m.retido.load(Ordering::Acquire), "e não volta");

        // o celular reconecta e abre de novo: vale normalmente
        let e3 = Arc::clone(&e);
        let h = std::thread::spawn(move || e3.iniciar(A, None));
        chegou.recv_timeout(Duration::from_secs(3)).unwrap();
        soltar.send(()).unwrap();
        h.join().unwrap().unwrap();
        assert_eq!(e.dono_da_sessao(), Some(A));
        assert!(m.retido.load(Ordering::Acquire));
    }

    #[test]
    fn epoca_guardada_antes_do_bloqueante_vale_por_celular_e_o_kill_switch_vira_todas() {
        let m = Falso::novo();
        let e = estado(&m);
        let (ep_a, ep_b) = (e.epoca(&A), e.epoca(&B));
        // A cai antes de o `spawn_blocking` rodar: o pedido atrasado de A desiste; o de B não tem nada com isso
        assert!(!e.descartar_do_par(&A));
        assert_eq!(e.iniciar_na_epoca(A, None, ep_a).unwrap_err(), sessao_encerrada_antes());
        assert!(e.dono_da_sessao().is_none());
        let (id_b, _) = e.iniciar_na_epoca(B, None, ep_b).unwrap();
        e.cancelar(B, &id_b).unwrap();
        // kill-switch: a época de todos vira
        let ep_b = e.epoca(&B);
        assert!(!e.descartar_todas());
        assert_eq!(e.iniciar_na_epoca(B, None, ep_b).unwrap_err().codigo, "sessao_invalida");
        assert!(e.dono_da_sessao().is_none());
        // a faxina por ociosidade não vira época nenhuma
        let ep_a = e.epoca(&A);
        assert!(!e.faxinar());
        e.iniciar_na_epoca(A, None, ep_a).unwrap();
    }
}
