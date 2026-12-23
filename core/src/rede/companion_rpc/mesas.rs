//! Bancadas, documentos e comandos do terminal no Workspace autorizado do Companion.

use super::*;
use crate::api::TipoAbaTela;
use crate::terminal;
use rusqlite::params;

const MAX_CORPO: usize = 512 * 1024;

pub(super) fn chave_da_mesa(item_id: Option<i64>) -> String {
    item_id.map_or_else(|| "geral".into(), |id| format!("item:{id}"))
}

struct DocumentoLido {
    codigo: String,
    titulo: String,
    tipo: Option<String>,
    propriedades: Vec<PropriedadeDocWire>,
    corpo: String,
    atualizado_em: String,
    notas: Vec<NotaDocWire>,
}

fn ler_documento(conn: &Connection, codigo: &str) -> Result<DocumentoLido, ErroCompanion> {
    let codigo = codigo.trim();
    let id = terminal::item_da_mesa(codigo);
    let codigo = codigo.strip_prefix('#').unwrap_or(codigo);
    let (id, codigo, titulo, tipo, corpo, atualizado_em, props): (i64, _, _, _, Vec<u8>, _, String) = conn
        .query_row(
            "SELECT i.id, i.codigo, i.titulo, t.nome, substr(CAST(i.corpo AS BLOB), 1, ?3), i.atualizado_em, i.props
             FROM itens i LEFT JOIN tipos t ON t.id = i.tipo_id
             WHERE i.apagado_em IS NULL AND (i.id = ?1 OR (?1 IS NULL AND i.codigo = ?2 COLLATE NOCASE))",
            params![id, codigo, MAX_CORPO],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional().map_err(erro_interno)?
        .ok_or_else(|| ErroCompanion::novo("documento_nao_encontrado", "documento não encontrado"))?;
    // O limite conta bytes. Descarta uma eventual sequência UTF-8 cortada no fim.
    let fim = std::str::from_utf8(&corpo)
        .err()
        .map_or(corpo.len(), |e| e.valid_up_to());
    let corpo = String::from_utf8_lossy(&corpo[..fim]).into_owned();

    let props: Value = serde_json::from_str(&props).map_err(erro_interno)?;
    let mut st = conn
        .prepare("SELECT id, nome, especie FROM propriedades ORDER BY id")
        .map_err(erro_interno)?;
    let propriedades = st
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let Some(valor) = props.get(id.to_string()) else {
                return Ok(None);
            };
            Ok(Some(PropriedadeDocWire {
                id,
                nome: r.get(1)?,
                especie: r.get(2)?,
                valor: valor.clone(),
            }))
        })
        .map_err(erro_interno)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(erro_interno)?
        .into_iter()
        .flatten()
        .collect();
    let mut st = conn
        .prepare(
            "SELECT id, texto, autor, criado_em, editado_em FROM notas
         WHERE item_id = ?1 AND apagado_em IS NULL ORDER BY criado_em DESC, id DESC LIMIT 20",
        )
        .map_err(erro_interno)?;
    let notas = st
        .query_map([id], |r| {
            Ok(NotaDocWire {
                id: r.get(0)?,
                texto: r.get(1)?,
                autor: r.get(2)?,
                criado_em: r.get(3)?,
                editado_em: r.get(4)?,
            })
        })
        .map_err(erro_interno)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(erro_interno)?;
    Ok(DocumentoLido {
        codigo,
        titulo,
        tipo,
        propriedades,
        corpo,
        atualizado_em,
        notas,
    })
}

struct DocumentoDaMesa {
    codigo: Option<String>,
    titulo: String,
    tipo: Option<String>,
}

#[derive(Default)]
struct Mesa {
    foto: Option<crate::api::MesaAbertaTela>,
    nome: Option<String>,
    usado_em: i64,
    conversas: Vec<(String, String)>,
    conversas_ativas: u32,
    pendencias: u32,
    terminais: Vec<TerminalResumoWire>,
}

fn aba(tipo: TipoAbaTela, titulo: String, ref_id: String) -> AbaMesaWire {
    AbaMesaWire {
        tipo,
        titulo,
        ref_id,
        ativa: false,
    }
}

impl Mesa {
    fn resumo(
        self,
        chave: String,
        documento: Option<DocumentoDaMesa>,
        refs_conversas: &HashMap<String, String>,
    ) -> MesaResumoWire {
        let titulo = self
            .nome
            .or_else(|| {
                self.foto
                    .as_ref()
                    .map(|f| f.titulo.trim().to_owned())
                    .filter(|t| !t.is_empty() && *t != chave)
            })
            .or_else(|| documento.as_ref().map(|d| d.titulo.clone()))
            .unwrap_or_else(|| {
                if chave == "geral" {
                    "Geral".into()
                } else {
                    chave.clone()
                }
            });
        let aberta = self.foto.is_some();
        let ativa = self.foto.as_ref().is_some_and(|f| f.ativa);
        let documento_codigo = documento
            .as_ref()
            .and_then(|d| d.codigo.clone())
            .or_else(|| self.foto.as_ref().and_then(|f| f.doc_codigo.clone()));
        let mut abas = self.foto.map(|f| f.abas).unwrap_or_default();
        for a in &mut abas {
            match a.tipo {
                TipoAbaTela::Conversa => {
                    if let Some(uuid) = refs_conversas.get(&a.ref_id) {
                        a.ref_id.clone_from(uuid);
                    }
                }
                TipoAbaTela::Documento if a.ref_id == chave => {
                    if let Some(codigo) = &documento_codigo {
                        a.ref_id.clone_from(codigo);
                    }
                }
                _ => {}
            }
        }
        let mut sinteticas = Vec::new();
        let documento_tipo = documento.and_then(|d| {
            sinteticas.push(aba(
                TipoAbaTela::Documento,
                d.titulo,
                documento_codigo.clone().unwrap_or_else(|| chave.clone()),
            ));
            d.tipo
        });
        let total_conversas = self.conversas.len() as u32;
        let terminais_ativos = self.terminais.len() as u32;
        sinteticas.extend(
            self.conversas
                .into_iter()
                .map(|(uuid, titulo)| aba(TipoAbaTela::Conversa, titulo, uuid)),
        );
        sinteticas.extend(
            self.terminais
                .into_iter()
                .map(|t| aba(TipoAbaTela::Terminal, t.titulo, t.terminal_id)),
        );
        let presentes: std::collections::HashSet<_> = abas
            .iter()
            .map(|a| (a.tipo, a.ref_id.clone()))
            .collect();
        abas.extend(
            sinteticas
                .into_iter()
                .filter(|a| !presentes.contains(&(a.tipo, a.ref_id.clone()))),
        );
        if abas.is_empty() {
            abas.push(aba(TipoAbaTela::Outro, titulo.clone(), chave.clone()));
        }
        MesaResumoWire {
            chave,
            titulo,
            documento_codigo,
            documento_tipo,
            aberta,
            ativa,
            conversas_ativas: self.conversas_ativas,
            total_conversas,
            pendencias: self.pendencias,
            terminais_ativos,
            abas,
        }
    }
}

fn listar_mesas(
    conn: &Connection,
    caminho: &str,
    ajudas: &HashMap<String, u32>,
) -> Result<Vec<MesaResumoWire>, ErroCompanion> {
    let mut mesas: HashMap<String, Mesa> = HashMap::from([("geral".into(), Mesa::default())]);
    for b in crate::db::listar_bancadas(conn).map_err(erro_interno)? {
        let mesa = mesas.entry(b.chave).or_default();
        mesa.nome = b.nome;
        mesa.usado_em = b.usado_em;
    }
    for foto in crate::api::mesas_abertas_na_tela(caminho) {
        if terminal::chave_mesa_valida(&foto.chave) {
            let chave = foto.chave.clone();
            mesas.entry(chave).or_default().foto = Some(foto);
        }
    }

    let vivas = crate::conversa::estado_vivas_do_workspace(caminho);
    let mut refs_conversas = HashMap::new();
    let mut st = conn
        .prepare(
            "SELECT c.id, c.uuid, c.titulo, i.id
         FROM conversas c LEFT JOIN itens i ON i.id = c.item_id AND i.apagado_em IS NULL
         WHERE c.pai_id IS NULL AND c.arquivada = 0 AND c.uuid IS NOT NULL AND c.uuid <> ''
         ORDER BY c.atualizada_em DESC, c.id",
        )
        .map_err(erro_interno)?;
    let conversas = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        })
        .map_err(erro_interno)?;
    for c in conversas {
        let (id, uuid, titulo, item) = c.map_err(erro_interno)?;
        refs_conversas.insert(id.to_string(), uuid.clone());
        let mesa = mesas.entry(chave_da_mesa(item)).or_default();
        if let Some(viva) = vivas.get(&id).filter(|v| v.sessao_ligada || v.trabalhando) {
            mesa.conversas_ativas += 1;
            mesa.pendencias = mesa.pendencias.saturating_add(viva.pendencias);
        }
        mesa.pendencias = mesa
            .pendencias
            .saturating_add(ajudas.get(&uuid).copied().unwrap_or(0));
        mesa.conversas.push((uuid, titulo));
    }
    for t in terminal::listar_por_workspace(caminho, None) {
        mesas
            .entry(t.mesa_chave.clone())
            .or_default()
            .terminais
            .push(t.into());
    }
    let mut docs = conn
        .prepare(
            "SELECT i.codigo, i.titulo, t.nome FROM itens i LEFT JOIN tipos t ON t.id = i.tipo_id
         WHERE i.id = ?1 AND i.apagado_em IS NULL",
        )
        .map_err(erro_interno)?;
    let mut lista = Vec::new();
    for (chave, mesa) in mesas {
        let usado = mesa.usado_em;
        let doc = if let Some(id) = terminal::item_da_mesa(&chave) {
            docs.query_row([id], |r| {
                Ok(DocumentoDaMesa {
                    codigo: r.get(0)?,
                    titulo: r.get(1)?,
                    tipo: r.get(2)?,
                })
            })
            .optional()
            .map_err(erro_interno)?
        } else {
            None
        };
        lista.push((mesa.resumo(chave, doc, &refs_conversas), usado));
    }
    lista.sort_by(|(a, uso_a), (b, uso_b)| {
        b.ativa
            .cmp(&a.ativa)
            .then(b.aberta.cmp(&a.aberta))
            .then(
                (b.conversas_ativas > 0 || b.pendencias > 0)
                    .cmp(&(a.conversas_ativas > 0 || a.pendencias > 0)),
            )
            .then(uso_b.cmp(uso_a))
            .then(a.chave.cmp(&b.chave))
    });
    Ok(lista.into_iter().map(|(mesa, _)| mesa).collect())
}

fn cwd_do_item(ctx: &CtxCompanion, raiz: &Path, id: i64) -> Option<PathBuf> {
    let conn = RedeGerente::abrir_banco_leitura(ctx).ok()?;
    let pasta: String = conn
        .query_row(
            "SELECT pasta FROM itens WHERE id = ?1 AND apagado_em IS NULL",
            [id],
            |r| r.get(0),
        )
        .ok()?;
    let relativo = Path::new(&pasta)
        .strip_prefix(&ctx.caminho)
        .or_else(|_| Path::new(&pasta).strip_prefix(raiz))
        .ok()?;
    let partes = relativo
        .components()
        .map(|c| match c {
            std::path::Component::Normal(s) => s.to_str().map(str::to_owned),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if partes.len() < 2 || partes[0] != "itens" {
        return None;
    }
    let (pasta, meta) = resolver_confinado(raiz, &partes).ok()?;
    meta.is_dir().then_some(pasta)
}

impl RedeGerente {
    fn terminal_mutante<T>(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        operar: impl FnOnce(&CtxCompanion) -> Result<T, String>,
    ) -> Result<T, ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        // Mantém a decisão de escrita válida até enfileirar o comando ou abrir o PTY.
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        if cfg.preferencias.rede.controle_remoto_bloqueado {
            return Err(ErroCompanion::novo(
                "controle_remoto_bloqueado",
                "controle remoto bloqueado localmente",
            ));
        }
        if !ctx.companion_permitido
            || cfg
                .local
                .companions_somente_leitura
                .contains(&ctx.par_device_id)
        {
            return Err(ErroCompanion::novo(
                "somente_leitura",
                "Companion está em modo somente leitura",
            ));
        }
        operar(&ctx).map_err(|e| ErroCompanion::novo("terminal_indisponivel", e))
    }

    pub(in crate::rede) fn preparar_assinatura_terminal(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        terminal_id: &str,
    ) -> Result<(Vec<u8>, tokio::sync::broadcast::Receiver<Vec<u8>>), ErroCompanion> {
        let ctx = self.ctx_companion(par_pub, workspace_id)?;
        terminal::assinar(terminal_id, &ctx.caminho)
            .map_err(|e| ErroCompanion::novo("terminal_indisponivel", e))
    }

    pub(super) fn responder_mesas_sync(
        &self,
        par_pub: [u8; 32],
        msg: MensagemRpc,
    ) -> Option<MensagemRpc> {
        use MensagemRpc::*;
        Some(match msg {
            CompanionMesasListarReq {
                request_uuid,
                workspace_id,
            } => {
                let resultado = (|| {
                    let ctx = self.ctx_companion(par_pub, &workspace_id)?;
                    let conn = Self::abrir_banco_leitura(&ctx)?;
                    let ajudas = self.ajudas_abertas_por_conversa(
                        &self.workspaces_visiveis(&ctx.workspaces_autorizados),
                    );
                    listar_mesas(&conn, &ctx.caminho, &ajudas)
                })();
                let (mesas, erro) = partes_da_resposta(resultado);
                CompanionMesasListarResp {
                    request_uuid,
                    ok: erro.is_none(),
                    mesas,
                    erro,
                }
            }
            CompanionDocumentoLerReq {
                request_uuid,
                workspace_id,
                codigo,
            } => {
                let resultado = (|| {
                    let ctx = self.ctx_companion(par_pub, &workspace_id)?;
                    let conn = Self::abrir_banco_leitura(&ctx)?;
                    ler_documento(&conn, &codigo)
                })();
                match resultado {
                    Ok(doc) => CompanionDocumentoLerResp {
                        request_uuid,
                        ok: true,
                        codigo: doc.codigo,
                        titulo: doc.titulo,
                        tipo_doc: doc.tipo,
                        propriedades: doc.propriedades,
                        corpo: doc.corpo,
                        atualizado_em: doc.atualizado_em,
                        notas: doc.notas,
                        erro: None,
                    },
                    Err(e) => CompanionDocumentoLerResp {
                        request_uuid,
                        ok: false,
                        codigo: String::new(),
                        titulo: String::new(),
                        tipo_doc: None,
                        propriedades: Vec::new(),
                        corpo: String::new(),
                        atualizado_em: String::new(),
                        notas: Vec::new(),
                        erro: Some(e.texto()),
                    },
                }
            }
            CompanionTerminalListarReq {
                request_uuid,
                workspace_id,
                mesa_chave,
            } => {
                let resultado = self.ctx_companion(par_pub, &workspace_id).map(|ctx| {
                    terminal::listar_por_workspace(&ctx.caminho, mesa_chave.as_deref())
                        .into_iter()
                        .map(Into::into)
                        .collect()
                });
                let (terminais, erro) = partes_da_resposta(resultado);
                CompanionTerminalListarResp {
                    request_uuid,
                    ok: erro.is_none(),
                    terminais,
                    erro,
                }
            }
            CompanionTerminalAbrirReq {
                request_uuid,
                workspace_id,
                mesa_chave,
                cols,
                rows,
            } => {
                let resultado = self.terminal_mutante(par_pub, &workspace_id, |ctx| {
                    if !terminal::chave_mesa_valida(&mesa_chave) {
                        return Err("chave de bancada inválida".into());
                    }
                    let raiz = Path::new(&ctx.caminho)
                        .canonicalize()
                        .map_err(|_| "workspace indisponível")?;
                    let cwd = terminal::item_da_mesa(&mesa_chave)
                        .and_then(|id| cwd_do_item(ctx, &raiz, id))
                        .unwrap_or(raiz);
                    terminal::abrir_para_companion(
                        &ctx.caminho,
                        &mesa_chave,
                        cwd,
                        String::new(),
                        cols,
                        rows,
                    )
                    .map(|t| Some(t.into()))
                });
                let (terminal, erro) = partes_da_resposta(resultado);
                CompanionTerminalAbrirResp {
                    request_uuid,
                    ok: erro.is_none(),
                    terminal,
                    erro,
                }
            }
            CompanionTerminalEscreverReq {
                request_uuid,
                workspace_id,
                terminal_id,
                dados_b64,
            } => {
                let resultado = self.terminal_mutante(par_pub, &workspace_id, |ctx| {
                    if dados_b64.len() > terminal::MAX_ESCRITA_TERMINAL.div_ceil(3) * 4 {
                        return Err("a escrita excede 8 KiB".into());
                    }
                    let dados = BASE64_STD
                        .decode(dados_b64)
                        .map_err(|_| "dados base64 inválidos")?;
                    terminal::escrever(&terminal_id, &ctx.caminho, &dados)
                });
                let ((), erro) = partes_da_resposta(resultado);
                CompanionTerminalEscreverResp {
                    request_uuid,
                    ok: erro.is_none(),
                    erro,
                }
            }
            CompanionTerminalRedimensionar {
                workspace_id,
                terminal_id,
                cols,
                rows,
            } => {
                let _ = self.terminal_mutante(par_pub, &workspace_id, |ctx| {
                    terminal::redimensionar(&terminal_id, &ctx.caminho, cols, rows)
                });
                return None;
            }
            CompanionTerminalFecharReq {
                request_uuid,
                workspace_id,
                terminal_id,
            } => {
                let resultado = self.terminal_mutante(par_pub, &workspace_id, |ctx| {
                    terminal::fechar(&terminal_id, &ctx.caminho)
                });
                let ((), erro) = partes_da_resposta(resultado);
                CompanionTerminalFecharResp {
                    request_uuid,
                    ok: erro.is_none(),
                    erro,
                }
            }
            _ => return None,
        })
    }
}

fn partes_da_resposta<T: Default>(r: Result<T, ErroCompanion>) -> (T, Option<String>) {
    match r {
        Ok(valor) => (valor, None),
        Err(e) => (T::default(), Some(e.texto())),
    }
}
