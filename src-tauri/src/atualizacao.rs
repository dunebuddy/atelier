//! O atualizador do Tauri apontado, em tempo de execução, para o manifesto do canal de atualização desta instalação
//! (issue #152). O `check()` do plugin JS só enxerga o endpoint fixo do `tauri.conf.json` (o Estável); aqui o endpoint
//! vem do canal gravado em `[local] canal_atualizacao` (catálogo em `atelier_core::atualizacao`), e a tela passa a falar
//! com estes comandos, que mantêm os mesmos eventos do plugin (`Started` / `Progress` / `Finished`).
//!
//! A assinatura Minisign dos instaladores é verificada pelo plugin com a mesma `pubkey` nos dois canais.

use atelier_core::atualizacao::{endpoint_do_canal, resolver_canal, eh_prerelease, normalizar_canal};
use serde::Serialize;
use std::sync::Mutex;
use tauri::ipc::Channel;
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

/// O que se sabe da atualização achada: a `Update` (a mesma que o `check()` devolveu, guardada para instalar sem
/// procurar de novo) e se já há uma instalação em curso.
#[derive(Default)]
pub struct EstadoAtualizador(Mutex<Interno>);

#[derive(Default)]
struct Interno {
    achada: Option<(String, Update)>,
    instalando: bool,
}

impl EstadoAtualizador {
    fn trava(&self) -> std::sync::MutexGuard<'_, Interno> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A atualização oferecida (`null` quando está na mais nova).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfertaAtualizacao {
    pub versao: String,
    pub notas: Option<String>,
    pub data: Option<String>,
    pub canal: String,
    pub prerelease: bool,
}

/// Os mesmos eventos do `downloadAndInstall` do plugin JS: `{ event, data }`, campos em camelCase.
#[derive(Serialize, Clone)]
#[serde(tag = "event", content = "data")]
pub enum EventoDownload {
    #[serde(rename_all = "camelCase")]
    Started { content_length: Option<u64> },
    #[serde(rename_all = "camelCase")]
    Progress { chunk_length: usize },
    Finished,
}

/// O canal gravado nesta instalação (`[local] canal_atualizacao`, Estável se faltar ou for desconhecido).
pub fn canal_configurado() -> String {
    normalizar_canal(&atelier_core::workspace::carregar().local.canal_atualizacao)
}

/// O canal pedido pela tela (ou o gravado, se ela não pediu um): desconhecido é erro, não vira Estável em silêncio.
fn canal_pedido(canal: Option<&str>) -> Result<String, String> {
    match canal {
        Some(c) => resolver_canal(c).ok_or_else(|| format!("canal de atualização desconhecido: {c}")),
        None => Ok(canal_configurado()),
    }
}

/// O atualizador do Tauri consultando o manifesto do canal (e só ele).
pub fn atualizador_do_canal(app: &tauri::AppHandle, canal: &str) -> Result<Updater, String> {
    let url = tauri::Url::parse(endpoint_do_canal(canal)).map_err(|e| format!("endereço do canal {canal}: {e}"))?;
    app.updater_builder().endpoints(vec![url]).map_err(|e| e.to_string())?.build().map_err(|e| e.to_string())
}

/// Procura no canal. Devolve o canal usado e a atualização achada (`None` = já está na mais nova).
pub async fn procurar(app: &tauri::AppHandle, canal: Option<&str>) -> Result<(String, Option<Update>), String> {
    let id = canal_pedido(canal)?;
    let achada = atualizador_do_canal(app, &id)?.check().await.map_err(|e| e.to_string())?;
    Ok((id, achada))
}

fn oferta(canal: &str, u: &Update) -> OfertaAtualizacao {
    OfertaAtualizacao {
        versao: u.version.clone(),
        notas: u.body.clone(),
        data: u.date.map(|d| d.to_string()),
        canal: canal.to_string(),
        prerelease: eh_prerelease(&u.version),
    }
}

/// «Tem versão nova neste canal?» Guarda a atualização achada para `instalar_atualizacao`. Com uma instalação em curso, não
/// procura nem apaga nada: devolve a que está sendo instalada.
#[tauri::command]
pub async fn verificar_atualizacao(
    app: tauri::AppHandle,
    estado: tauri::State<'_, EstadoAtualizador>,
    canal: Option<String>,
) -> Result<Option<OfertaAtualizacao>, String> {
    {
        let e = estado.trava();
        if e.instalando {
            return Ok(e.achada.as_ref().map(|(c, u)| oferta(c, u)));
        }
    }
    let (id, achada) = procurar(&app, canal.as_deref()).await?;
    let mut e = estado.trava();
    if e.instalando {
        // a instalação começou enquanto procurava: o que a procura trouxe não mexe nela
        return Ok(e.achada.as_ref().map(|(c, u)| oferta(c, u)));
    }
    let resposta = achada.as_ref().map(|u| oferta(&id, u));
    e.achada = achada.map(|u| (id, u));
    Ok(resposta)
}

/// Baixa e instala a atualização do canal (a que `verificar_atualizacao` guardou; se não há ou é de outro canal, procura de
/// novo antes). Não reinicia: a tela chama `reiniciar_app` no fim, como sempre. Uma instalação por vez.
#[tauri::command]
pub async fn instalar_atualizacao(
    app: tauri::AppHandle,
    estado: tauri::State<'_, EstadoAtualizador>,
    canal: Option<String>,
    on_event: Channel<EventoDownload>,
) -> Result<(), String> {
    let id = canal_pedido(canal.as_deref())?;
    let guardada = {
        let mut e = estado.trava();
        if e.instalando {
            return Err("já há uma instalação em andamento".into());
        }
        let guardada = e.achada.as_ref().filter(|(c, _)| *c == id).map(|(_, u)| u.clone());
        if guardada.is_some() {
            e.instalando = true;
        }
        guardada
    };
    let update = match guardada {
        Some(u) => u,
        None => {
            let (_, achada) = procurar(&app, Some(&id)).await?;
            let Some(u) = achada else { return Err("não há atualização neste canal".into()) };
            let mut e = estado.trava();
            if e.instalando {
                return Err("já há uma instalação em andamento".into());
            }
            e.instalando = true;
            e.achada = Some((id.clone(), u.clone()));
            u
        }
    };
    super::anotar_atualizacao(&format!("canal {id}: baixando e instalando {}", update.version));
    let mut primeiro = true;
    let r = update
        .download_and_install(
            |chunk_length, content_length| {
                if primeiro {
                    primeiro = false;
                    let _ = on_event.send(EventoDownload::Started { content_length });
                }
                let _ = on_event.send(EventoDownload::Progress { chunk_length });
            },
            || {
                let _ = on_event.send(EventoDownload::Finished);
            },
        )
        .await;
    match r {
        Ok(()) => Ok(()),
        Err(e) => {
            estado.trava().instalando = false;
            super::anotar_atualizacao(&format!("falhou ao instalar: {e}"));
            Err(e.to_string())
        }
    }
}

/// A checagem automática do `ATELIER_ATUALIZAR_SOZINHO`: procura no canal desta instalação, instala e reinicia.
pub async fn atualizar_sozinho(app: tauri::AppHandle) {
    super::anotar_atualizacao("procurando versão nova");
    match procurar(&app, None).await {
        Ok((canal, Some(u))) => {
            super::anotar_atualizacao(&format!("canal {canal}: achou {}; baixando e instalando", u.version));
            match u.download_and_install(|_, _| {}, || {}).await {
                Ok(()) => {
                    super::anotar_atualizacao("instalada; reiniciando");
                    super::reiniciar(app);
                }
                Err(e) => super::anotar_atualizacao(&format!("falhou ao instalar: {e}")),
            }
        }
        Ok((canal, None)) => super::anotar_atualizacao(&format!("canal {canal}: já está na mais nova")),
        Err(e) => super::anotar_atualizacao(&format!("falhou ao procurar: {e}")),
    }
}
