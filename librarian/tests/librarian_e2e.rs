//! Testes de ponta a ponta do Librarian: compactação Zero-Knowledge, isolamento multiusuário,
//! escalonamento Ingestão > Servir, testemunha de vigência e restore do zero por mTLS reais.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use atelier_core::rede::cripto::{
    ChaveSimetrica, calcular_objeto_tag, cifrar_objeto, criar_envelope_chave, decifrar_objeto,
    derivar_chave_dedup,
};
use atelier_core::rede::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PayloadDelegar, PayloadRevogar, PayloadRotacionar, TipoEventoLog,
    reconstruir_estado,
};
use atelier_core::rede::pareamento::PacoteBoasVindas;
use atelier_core::rede::semente::{MaterialRaiz, SementeOffline};
use atelier_core::rede::transporte::{IdentidadeTransporte, LIMITE_FRAME_CONTROLE};
use atelier_core::rede::vigencia::{
    assinar_atestado, criar_atestado_inicial, criar_atestado_renovacao, verificar_atestado_com_testemunhas,
};
use atelier_core::rede::{
    AadObjeto, AssinaturaAtestado, AtestadoVigencia, CabecaLog, CabecalhoObjeto, Compressao, EnvelopeChave, ErroRede,
    EstadoWorker, PapelDispositivo, TipoChave, VERSAO_FORMATO_PADDED,
};
use atelier_librarian::armazenamento::{ArmazenamentoLibrarian, ResultadoIngestao};
use atelier_librarian::cliente::{ValidadorPorEstado, conectar_rede, conectar_restore};
use atelier_librarian::escalonador::EscalonadorIo;
use atelier_librarian::identidade::{IdentidadeLibrarian, Membro};
use atelier_librarian::padding::{FAIXAS, eh_tamanho_faixa_aead, tamanho_da_faixa};
use atelier_librarian::protocolo::{CabecalhoIngestao, Mensagem, ObjetoIngestao};
use atelier_librarian::servidor::{
    ListenerAtivo, MAX_PRE_AUTH_POR_IP, MAX_SESSOES_POR_DISPOSITIVO, ServidorLibrarian,
};
use atelier_librarian::testemunha::testemunhar_renovacao;
use ed25519_dalek::{Signer, SigningKey};
use tokio::sync::watch;
use x25519_dalek::{PublicKey, StaticSecret};

// ------------------------------------------------------------------------------------------
// Cenário: uma rede pessoal completa (raiz, Par A admin, Librarian, chaves operacionais)
// ------------------------------------------------------------------------------------------

const SEGREDO_DO_COFRE: &str = "senha-do-banco-de-producao-#42";
const TEXTO_DA_BANCADA: &str = "Reunião com a diretoria: orçamento aprovado em 12 de dezembro";
const TEXTO_DO_CANAL: &str = "chat do swarm: agente-7 terminou a migração";

fn agora_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn agora_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn chave(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn x25519_pub(n: u8) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from([n; 32])).to_bytes()
}

fn payload_delegar(device_id: &str, nome: &str, papel: PapelDispositivo, caps: &[&str], x_pub: [u8; 32]) -> PayloadDelegar {
    PayloadDelegar {
        device_id: device_id.into(),
        x25519_pub: x_pub,
        nome: nome.into(),
        papel,
        capacidades: caps.iter().map(|c| c.to_string()).collect(),
        os: "linux".into(),
        agentes_disponiveis: vec![],
        aceita_worker: false,
        max_slots: 0,
        estado_worker: EstadoWorker::Desligado,
        envelopes_hashes: vec![],
        chaves_versao: BTreeMap::new(),
    }
}

/// Evento assinado pela raiz (a `MaterialRaiz` só expõe `assinar_com_raiz`).
fn evento_da_raiz(
    raiz: &MaterialRaiz,
    seq: i64,
    hash_anterior: [u8; 32],
    tipo: TipoEventoLog,
    alvo: Option<[u8; 32]>,
    payload_json: String,
) -> EventoLogDispositivos {
    let mut ev = EventoLogDispositivos {
        seq,
        hash_anterior,
        hash: [0; 32],
        tipo,
        ator_pub: raiz.dono_pub(),
        alvo_pub: alvo,
        payload_json,
        assinatura: vec![],
        criado_em: atelier_core::db::agora(),
    };
    ev.hash = ev.calcular_hash();
    ev.assinatura = raiz.assinar_com_raiz(&ev.hash).to_vec();
    ev
}

struct Rede {
    codigo: String,
    raiz: MaterialRaiz,
    dono_id: String,
    par_a: SigningKey,
    lib: Arc<IdentidadeLibrarian>,
    k_rede: ChaveSimetrica,
    k_catalogo: ChaveSimetrica,
    k_bancada: ChaveSimetrica,
    k_cofre: ChaveSimetrica,
    k_canal: ChaveSimetrica,
    bancada_id: String,
    canal_id: String,
    envelopes_r_pub: Vec<EnvelopeChave>,
    eventos: Vec<EventoLogDispositivos>,
    atestado_a: AtestadoVigencia,
    atestado_lib: AtestadoVigencia,
}

fn montar_rede() -> Rede {
    montar_rede_com(Arc::new(IdentidadeLibrarian::efemera("nas-sala").unwrap()))
}

fn montar_rede_com(lib: Arc<IdentidadeLibrarian>) -> Rede {
    let semente = SementeOffline::gerar().unwrap();
    let codigo = semente.formatar_codigo().as_str().to_string();
    let raiz = semente.derivar_raiz();
    let dono_id = raiz.dono_id();
    let r_pub = raiz.r_pub();
    let par_a = chave(0xA1);
    let bancada_id = "banc-0001".to_string();
    let canal_id = "canal-0001".to_string();

    let k_rede = ChaveSimetrica::gerar_aleatoria().unwrap();
    let k_catalogo = ChaveSimetrica::gerar_aleatoria().unwrap();
    let k_bancada = ChaveSimetrica::gerar_aleatoria().unwrap();
    let k_cofre = ChaveSimetrica::gerar_aleatoria().unwrap();
    let k_canal = ChaveSimetrica::gerar_aleatoria().unwrap();

    // Envelopes para R_pub (restore do zero) — o Librarian os guarda sem abrir.
    let por_dest = |dest: &[u8; 32]| -> Vec<EnvelopeChave> {
        vec![
            criar_envelope_chave("rede", 1, TipoChave::Rede, dest, k_rede.as_bytes()).unwrap(),
            criar_envelope_chave("catalogo_dono", 1, TipoChave::Catalogo, dest, k_catalogo.as_bytes()).unwrap(),
            criar_envelope_chave(&format!("bancada:{bancada_id}"), 1, TipoChave::Workspace, dest, k_bancada.as_bytes())
                .unwrap(),
            criar_envelope_chave(&format!("cofre:{bancada_id}"), 1, TipoChave::CofreSync, dest, k_cofre.as_bytes())
                .unwrap(),
            criar_envelope_chave(&format!("canal:{canal_id}"), 1, TipoChave::Canal, dest, k_canal.as_bytes()).unwrap(),
        ]
    };
    let envelopes_r_pub = por_dest(&r_pub);

    // Log: gênese (raiz delega A admin) + A delega o Librarian.
    let mut p_a = payload_delegar("par-a", "Notebook A", PapelDispositivo::Par, &["admin"], x25519_pub(0xA2));
    p_a.envelopes_hashes = envelopes_r_pub.iter().map(|e| e.hash_blake3).collect();
    let ev1 = evento_da_raiz(
        &raiz,
        1,
        [0; 32],
        TipoEventoLog::Delegar,
        Some(par_a.verifying_key().to_bytes()),
        serde_json::to_string(&p_a).unwrap(),
    );
    let p_lib = payload_delegar(
        &lib.device_id(),
        "NAS",
        PapelDispositivo::Librarian,
        &["sync"],
        lib.x25519_pub(),
    );
    let ev2 = EventoLogDispositivos::criar_delegar(
        2,
        ev1.hash,
        lib.device_pub(),
        &p_lib,
        atelier_core::db::agora(),
        &par_a,
    )
    .unwrap();

    let agora = agora_secs();
    let cabeca = CabecaLog { seq: 2, hash: ev2.hash };
    // Atestado do Par A: própria assinatura + testemunha = a raiz (há Librarian ativo: sem modo solo).
    let mut atestado_a = criar_atestado_renovacao(&dono_id, PapelDispositivo::Par, vec!["admin".into()], cabeca, agora, &par_a)
        .unwrap();
    atestado_a.assinaturas.push(AssinaturaAtestado {
        assinante_pub: raiz.dono_pub(),
        assinatura: raiz.assinar_com_raiz(&atestado_a.bytes_para_assinar()).to_vec(),
    });
    let atestado_lib = criar_atestado_inicial(
        &dono_id,
        PapelDispositivo::Librarian,
        vec!["sync".into()],
        cabeca,
        agora,
        lib.chave_assinatura(),
        &par_a,
    )
    .unwrap();

    Rede {
        codigo,
        raiz,
        dono_id,
        par_a,
        lib,
        k_rede,
        k_catalogo,
        k_bancada,
        k_cofre,
        k_canal,
        bancada_id,
        canal_id,
        envelopes_r_pub,
        eventos: vec![ev1, ev2],
        atestado_a,
        atestado_lib,
    }
}

impl Rede {
    fn estado(&self) -> EstadoConfianca {
        reconstruir_estado(&self.raiz.dono_pub(), &self.eventos).unwrap()
    }

    /// `K_rede` é a única chave que o Librarian recebe (envelope selado para o X25519 dele).
    fn membro_do_librarian(&self) -> Membro {
        let env = criar_envelope_chave("rede", 1, TipoChave::Rede, &self.lib.x25519_pub(), self.k_rede.as_bytes())
            .unwrap();
        self.lib
            .aceitar_boas_vindas(
                &PacoteBoasVindas {
                    dono_id: self.dono_id.clone(),
                    atestado: Some(self.atestado_lib.clone()),
                    envelopes: vec![env],
                    enderecos_pares: vec![],
                    payload_extra: vec![],
                },
                None,
            )
            .unwrap()
    }

    fn identidade_a(&self) -> IdentidadeTransporte {
        IdentidadeTransporte {
            k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*self.k_rede.as_bytes()))],
            chave_privada: self.par_a.clone(),
            atestado: self.atestado_a.clone(),
        }
    }

    fn validador_cliente(&self) -> ValidadorPorEstado {
        ValidadorPorEstado {
            estado: Arc::new(self.estado()),
            dono_id: self.dono_id.clone(),
        }
    }

    fn escopo_bancada(&self) -> String {
        format!("bancada:{}", self.bancada_id)
    }

    fn escopo_cofre(&self) -> String {
        format!("cofre:{}", self.bancada_id)
    }

    fn escopo_canal(&self) -> String {
        format!("canal:{}", self.canal_id)
    }
}

/// Cifra um objeto sob `chave` e monta o cabeçalho de ingestão assinado pelo remetente.
#[allow(clippy::too_many_arguments)]
fn selar_objeto(
    remetente: &SigningKey,
    chave: &ChaveSimetrica,
    chave_versao: u32,
    escopo: &str,
    tabela: &str,
    uuid: &str,
    versao: u32,
    wall_ms: u64,
    tombstone: bool,
    plaintext: &[u8],
    compressao: Compressao,
) -> ObjetoIngestao {
    let objeto_tag = calcular_objeto_tag(chave.as_bytes(), tabela, uuid);
    let id_opaco = hex(&blake3::keyed_hash(chave.as_bytes(), format!("{uuid}/{versao}").as_bytes()).as_bytes()[..12]);
    let op_id = format!("op-{id_opaco}");
    let cab = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao,
        key_id: chave.key_id(),
        compressao,
        sinal_atencao: false,
        objeto_tag,
    };
    let aad = AadObjeto {
        escopo_id: escopo.to_string(),
        chave_versao,
        tipo_objeto: if escopo.starts_with("cofre:") { "cofre_op".into() } else { "sync_op".into() },
        id_objeto: op_id.clone(),
    };
    let envelope = cifrar_objeto(chave.as_bytes(), &cab, &aad, plaintext).unwrap();
    let hash_envelope = *blake3::hash(&envelope).as_bytes();
    let device_pub = remetente.verifying_key().to_bytes();
    let cabecalho = CabecalhoIngestao {
        escopo_id: escopo.to_string(),
        objeto_tag,
        op_id,
        seq: i64::from(versao),
        hlc: format!("{wall_ms:016x}-{:04x}-par-a", 0),
        eh_tombstone: tombstone,
        chave_versao,
        key_id: chave.key_id(),
        compressao,
        hash_envelope,
        assinatura_ed25519: remetente.sign(&hash_envelope).to_bytes().to_vec(),
    };
    let mut obj = ObjetoIngestao {
        cabecalho,
        device_pub,
        remetente_pub: device_pub,
        assinatura_cabecalho: vec![],
        envelope_cifrado: envelope,
    };
    obj.assinatura_cabecalho = remetente.sign(&obj.bytes_para_assinar()).to_bytes().to_vec();
    obj
}

fn aad_de(escopo: &str, chave_versao: u32, op_id: &str) -> AadObjeto {
    AadObjeto {
        escopo_id: escopo.to_string(),
        chave_versao,
        tipo_objeto: if escopo.starts_with("cofre:") { "cofre_op".into() } else { "sync_op".into() },
        id_objeto: op_id.to_string(),
    }
}

/// Todos os arquivos (recursivo) de um diretório.
fn arquivos_de(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(arquivos_de(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn contem(haystack: &[u8], agulha: &[u8]) -> bool {
    !agulha.is_empty() && haystack.windows(agulha.len()).any(|w| w == agulha)
}

/// Nada de plaintext nem de chave simétrica pode existir em disco no namespace do dono.
fn exigir_zero_knowledge(dir_dono: &Path, plaintexts: &[&[u8]], chaves: &[&ChaveSimetrica]) {
    for arquivo in arquivos_de(dir_dono) {
        if arquivo.file_name().is_some_and(|n| n == "membro.json") {
            continue; // guarda K_rede (admissão na rede), verificado à parte
        }
        let bytes = std::fs::read(&arquivo).unwrap();
        for p in plaintexts {
            assert!(!contem(&bytes, p), "plaintext vazou em {}", arquivo.display());
        }
        for k in chaves {
            assert!(!contem(&bytes, k.as_bytes()), "chave bruta em {}", arquivo.display());
            assert!(!contem(&bytes, hex(k.as_bytes()).as_bytes()), "chave em hex em {}", arquivo.display());
        }
    }
}

// ------------------------------------------------------------------------------------------
// 1. Compactação Zero-Knowledge por objeto_tag
// ------------------------------------------------------------------------------------------

#[test]
fn compactacao_zero_knowledge_por_objeto_tag_com_padding_em_faixas() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&rede.dono_id).unwrap();
    dono.anexar_eventos_log(&rede.eventos).unwrap();

    let base = agora_ms() - 60_000;
    let casos: [(String, &ChaveSimetrica, &str, &str); 3] = [
        (rede.escopo_bancada(), &rede.k_bancada, "itens", "uuid-item-1"),
        (rede.escopo_cofre(), &rede.k_cofre, "cofre_segredos", "uuid-segredo-1"),
        (rede.escopo_canal(), &rede.k_canal, "conversa_eventos", "uuid-evento-1"),
    ];
    for (escopo, k, tabela, uuid) in &casos {
        let compressao = if escopo.starts_with("cofre:") { Compressao::Nenhuma } else { Compressao::Deflate };
        let texto = |v: u32| format!("{SEGREDO_DO_COFRE} :: {TEXTO_DA_BANCADA} :: {TEXTO_DO_CANAL} :: {escopo} versão {v}");
        let sel = |v: u32, tomb: bool| {
            selar_objeto(
                &rede.par_a, k, 1, escopo, tabela, uuid, v, base + u64::from(v) * 1000, tomb,
                texto(v).as_bytes(), compressao,
            )
        };
        // 5 versões do MESMO (escopo, objeto_tag), entregues fora de ordem.
        let mut resultados = Vec::new();
        for v in [3u32, 1, 5, 2, 4] {
            resultados.push((v, dono.ingerir_objeto(&sel(v, false)).unwrap()));
        }
        assert_eq!(resultados[0].1, ResultadoIngestao::Gravado, "{escopo}: primeira versão");
        assert_eq!(resultados[1].1, ResultadoIngestao::Obsoleto, "{escopo}: v1 chega depois da v3");
        assert_eq!(resultados[2].1, ResultadoIngestao::GravadoCompactando, "{escopo}: v5 substitui a v3");
        assert_eq!(resultados[3].1, ResultadoIngestao::Obsoleto);
        assert_eq!(resultados[4].1, ResultadoIngestao::Obsoleto);
        // Reentregar a vencedora é idempotente.
        assert_eq!(dono.ingerir_objeto(&sel(5, false)).unwrap(), ResultadoIngestao::Duplicado);

        let (guardados, _, mais) = dono.ler_objetos_pagina(escopo, 0, 50).unwrap();
        assert!(!mais);
        assert_eq!(guardados.len(), 1, "{escopo}: só a versão mais recente permanece");
        let unico = &guardados[0];
        assert_eq!(unico.cabecalho.seq, 5);
        // O ciphertext guardado ainda decifra, com a chave dos pares, para a versão 5.
        let (_, claro) = decifrar_objeto(
            k.as_bytes(),
            &aad_de(escopo, 1, &unico.cabecalho.op_id),
            &unico.envelope_cifrado,
            1 << 20,
        )
        .unwrap();
        assert_eq!(String::from_utf8(claro).unwrap(), texto(5));
    }

    // Tombstone mais novo vence; uma atualização atrasada não ressuscita o objeto.
    let (escopo, k, tabela, uuid) = (&casos[0].0, casos[0].1, casos[0].2, casos[0].3);
    let tomb = selar_objeto(&rede.par_a, k, 1, escopo, tabela, uuid, 9, base + 9_000, true, b"{}", Compressao::Deflate);
    assert_eq!(dono.ingerir_objeto(&tomb).unwrap(), ResultadoIngestao::GravadoCompactando);
    let atrasada = selar_objeto(&rede.par_a, k, 1, escopo, tabela, uuid, 6, base + 6_000, false, b"{\"x\":1}", Compressao::Deflate);
    assert_eq!(dono.ingerir_objeto(&atrasada).unwrap(), ResultadoIngestao::Obsoleto);
    let (guardados, _, _) = dono.ler_objetos_pagina(escopo, 0, 50).unwrap();
    assert!(guardados[0].cabecalho.eh_tombstone);

    let est = dono.estatisticas().unwrap();
    assert_eq!(est.objetos, 3);
    assert_eq!(est.escopos, 3);
    assert!(est.versoes_compactadas >= 4, "compactações registradas: {est:?}");

    // Padding em faixas (M1): o ciphertext já veio padded dentro do AEAD pelo cliente;
    // o SQLite guarda apenas o ciphertext arredondado à faixa, sem prefixo de tamanho em claro.
    dono.fechar();
    let conn = rusqlite::Connection::open(dono.diretorio().join("indice.db")).unwrap();
    let mut st = conn.prepare("SELECT length(envelope_cifrado), hash_envelope FROM objetos_compactados").unwrap();
    let linhas: Vec<(i64, Vec<u8>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(linhas.len(), 3);
    for (tamanho, _) in &linhas {
        let t = *tamanho as usize;
        assert!(eh_tamanho_faixa_aead(t), "tamanho {t} não é uma faixa AEAD M1 ({FAIXAS:?})");
    }
    drop(st);
    drop(conn);

    // Zero-Knowledge: nenhum plaintext nem chave bruta em nenhum arquivo do namespace.
    exigir_zero_knowledge(
        dono.diretorio(),
        &[SEGREDO_DO_COFRE.as_bytes(), TEXTO_DA_BANCADA.as_bytes(), TEXTO_DO_CANAL.as_bytes()],
        &[&rede.k_bancada, &rede.k_cofre, &rede.k_canal, &rede.k_catalogo],
    );
}

#[test]
fn ingestao_recusa_objetos_invalidos() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&rede.dono_id).unwrap();
    let base = agora_ms() - 10_000;
    let sel = |remetente: &SigningKey, compressao| {
        selar_objeto(remetente, &rede.k_bancada, 1, &rede.escopo_bancada(), "itens", "u1", 1, base, false, b"{\"a\":1}", compressao)
    };

    // Log ainda vazio: ninguém pode ingerir.
    assert!(matches!(dono.ingerir_objeto(&sel(&rede.par_a, Compressao::Deflate)), Err(ErroRede::NaoAutorizado(_))));
    dono.anexar_eventos_log(&rede.eventos).unwrap();
    dono.ingerir_objeto(&sel(&rede.par_a, Compressao::Deflate)).unwrap();

    // Remetente desconhecido.
    assert!(matches!(dono.ingerir_objeto(&sel(&chave(0x77), Compressao::Deflate)), Err(ErroRede::NaoAutorizado(_))));
    // Assinatura do cabeçalho adulterada.
    let mut ruim = sel(&rede.par_a, Compressao::Deflate);
    ruim.cabecalho.seq += 1;
    assert!(matches!(dono.ingerir_objeto(&ruim), Err(ErroRede::AssinaturaInvalida(_))));
    // Envelope adulterado (hash não confere).
    let mut ruim = sel(&rede.par_a, Compressao::Deflate);
    let n = ruim.envelope_cifrado.len();
    ruim.envelope_cifrado[n - 1] ^= 1;
    assert!(matches!(dono.ingerir_objeto(&ruim), Err(ErroRede::Cripto(_))));
    // Cabeçalho externo diverge do autenticado (objeto_tag trocado).
    let mut ruim = sel(&rede.par_a, Compressao::Deflate);
    ruim.cabecalho.objeto_tag[0] ^= 1;
    ruim.assinatura_cabecalho = rede.par_a.sign(&ruim.bytes_para_assinar()).to_bytes().to_vec();
    assert!(matches!(dono.ingerir_objeto(&ruim), Err(ErroRede::FormatoInvalido(_))));
    // Escopo inválido e HLC no futuro.
    let mut ruim = sel(&rede.par_a, Compressao::Deflate);
    ruim.cabecalho.escopo_id = "../etc".into();
    assert!(matches!(dono.ingerir_objeto(&ruim), Err(ErroRede::FormatoInvalido(_))));
    let futuro = selar_objeto(&rede.par_a, &rede.k_bancada, 1, &rede.escopo_bancada(), "itens", "u2", 1, agora_ms() + 3_600_000, false, b"x", Compressao::Nenhuma);
    assert!(matches!(dono.ingerir_objeto(&futuro), Err(ErroRede::FormatoInvalido(_))));
    // O cofre nunca é comprimido (o próprio cifrar_objeto já recusa; aqui forjamos o cabeçalho).
    let mut cofre = selar_objeto(&rede.par_a, &rede.k_cofre, 1, &rede.escopo_cofre(), "cofre_segredos", "u3", 1, base, false, b"s", Compressao::Nenhuma);
    cofre.cabecalho.compressao = Compressao::Deflate;
    cofre.envelope_cifrado[13] = 1; // byte `compressao` do cabeçalho autenticado
    cofre.cabecalho.hash_envelope = *blake3::hash(&cofre.envelope_cifrado).as_bytes();
    cofre.assinatura_cabecalho = rede.par_a.sign(&cofre.bytes_para_assinar()).to_bytes().to_vec();
    assert!(matches!(dono.ingerir_objeto(&cofre), Err(ErroRede::Cripto(_))));
}

#[test]
fn log_de_dispositivos_exige_cadeia_valida_e_recusa_fork() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&rede.dono_id).unwrap();

    // Fora de ordem / sem a gênese: recusado.
    assert!(dono.anexar_eventos_log(&rede.eventos[1..]).is_err());
    assert_eq!(dono.cabeca_log().unwrap().seq, 0);
    assert_eq!(dono.anexar_eventos_log(&rede.eventos).unwrap(), (2, 0));
    assert_eq!(dono.anexar_eventos_log(&rede.eventos).unwrap(), (0, 2), "idempotente");

    // Evento forjado por quem não é admin nem raiz.
    let intruso = chave(0x66);
    let forjado = EventoLogDispositivos::criar_delegar(
        3,
        rede.eventos[1].hash,
        intruso.verifying_key().to_bytes(),
        &payload_delegar("x", "x", PapelDispositivo::Par, &["admin"], x25519_pub(1)),
        atelier_core::db::agora(),
        &intruso,
    )
    .unwrap();
    assert!(dono.anexar_eventos_log(&[forjado]).is_err());

    // Fork: outro evento com seq já existente.
    let fork = EventoLogDispositivos::criar_delegar(
        2,
        rede.eventos[0].hash,
        chave(0x31).verifying_key().to_bytes(),
        &payload_delegar("y", "y", PapelDispositivo::Companion, &["assinar"], x25519_pub(2)),
        atelier_core::db::agora(),
        &rede.par_a,
    )
    .unwrap();
    assert!(matches!(dono.anexar_eventos_log(&[fork]), Err(ErroRede::ConflitoLog(_))));
    assert_eq!(dono.cabeca_log().unwrap().seq, 2);
}

// ------------------------------------------------------------------------------------------
// 2. Isolamento multiusuário
// ------------------------------------------------------------------------------------------

#[test]
fn isolamento_multiusuario_sem_dedup_entre_donos() {
    let rede1 = montar_rede();
    let rede2 = montar_rede();
    assert_ne!(rede1.dono_id, rede2.dono_id);
    let dir = tempfile::tempdir().unwrap();
    let permitidos: BTreeSet<String> = [rede1.dono_id.clone(), rede2.dono_id.clone()].into();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), Some(permitidos)).unwrap();

    let d1 = arm.dono(&rede1.dono_id).unwrap();
    let d2 = arm.dono(&rede2.dono_id).unwrap();
    d1.anexar_eventos_log(&rede1.eventos).unwrap();
    d2.anexar_eventos_log(&rede2.eventos).unwrap();

    // Mesmo chunk cifrado e mesmo hash nos dois namespaces: cada dono o grava como NOVO.
    let k_dedup = derivar_chave_dedup(rede1.k_bancada.as_bytes());
    let plano = vec![0x5Au8; 40_000];
    let chunk_hash = *blake3::keyed_hash(&k_dedup, &plano).as_bytes();
    let cab = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao: 1,
        key_id: rede1.k_bancada.key_id(),
        compressao: Compressao::Nenhuma,
        sinal_atencao: false,
        objeto_tag: chunk_hash,
    };
    let blob = cifrar_objeto(
        rede1.k_bancada.as_bytes(),
        &cab,
        &AadObjeto { escopo_id: rede1.escopo_bancada(), chave_versao: 1, tipo_objeto: "chunk".into(), id_objeto: hex(&chunk_hash) },
        &plano,
    )
    .unwrap();
    assert!(d1.ler_chunk(&chunk_hash).unwrap().is_none());
    assert!(d1.guardar_chunk(&chunk_hash, &blob).unwrap(), "novo no dono 1");
    assert!(!d1.guardar_chunk(&chunk_hash, &blob).unwrap(), "dedup dentro do próprio namespace");
    assert!(d2.ler_chunk(&chunk_hash).unwrap().is_none(), "dono 2 não enxerga o chunk do dono 1");
    assert!(d2.guardar_chunk(&chunk_hash, &blob).unwrap(), "o dono 2 também grava como NOVO (zero dedup cruzado)");
    assert_eq!((d1.contar_chunks().unwrap(), d2.contar_chunks().unwrap()), (1, 1));

    // Mesmo objeto cifrado (mesma assinatura) nos dois namespaces, com remetente delegado nos dois logs.
    let obj = selar_objeto(&rede1.par_a, &rede1.k_bancada, 1, &rede1.escopo_bancada(), "itens", "u1", 1, agora_ms() - 5_000, false, b"{}", Compressao::Nenhuma);
    // rede2 usa outro Par A?  Não: ambas usam `chave(0xA1)`, então o remetente existe nos dois logs.
    assert_eq!(d1.ingerir_objeto(&obj).unwrap(), ResultadoIngestao::Gravado);
    assert_eq!(d2.ingerir_objeto(&obj).unwrap(), ResultadoIngestao::Gravado);
    assert_eq!(d1.estatisticas().unwrap().objetos, 1);

    // Namespaces fisicamente separados, cada um com o próprio SQLite e o próprio diretório de chunks.
    assert_ne!(d1.diretorio(), d2.diretorio());
    assert!(d1.diretorio().join("indice.db").exists() && d2.diretorio().join("indice.db").exists());
    assert!(d1.diretorio().starts_with(dir.path().join("donos").join(&rede1.dono_id)));
    assert_eq!(arm.donos_existentes().len(), 2);

    // ACL: dono fora da lista e ids com tentativa de path traversal são recusados.
    assert!(matches!(arm.dono(&"c".repeat(64)), Err(ErroRede::NaoAutorizado(_))));
    assert!(arm.dono("../../etc").is_err());
    assert!(arm.dono(&format!("{}/..", "a".repeat(60))).is_err());
}

// ------------------------------------------------------------------------------------------
// 3. Escalonamento Ingestão > Servir com piso de 20%
// ------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn escalonamento_ingestao_maior_que_servir_com_piso_anti_starvation() {
    let esc = EscalonadorIo::novo(10);
    assert_eq!(esc.slots_reservados_servir(), 2, "piso de 20% de 10 slots");
    assert_eq!(esc.slots_compartilhados(), 8);

    // 20 ingestões simultâneas segurando o slot até a liberação.
    let liberar = Arc::new(tokio::sync::Semaphore::new(0));
    let mut ingestoes = Vec::new();
    for _ in 0..20 {
        let (e, l) = (Arc::clone(&esc), Arc::clone(&liberar));
        ingestoes.push(tokio::spawn(async move {
            let _p = e.adquirir_ingestao().await;
            let _ = l.acquire().await.unwrap().forget();
        }));
    }
    let t0 = Instant::now();
    while esc.metricas().ingestoes_ativas < 8 || esc.metricas().ingestoes_esperando < 12 {
        assert!(t0.elapsed() < Duration::from_secs(5), "saturação não atingida: {:?}", esc.metricas());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let m = esc.metricas();
    assert_eq!((m.ingestoes_ativas, m.ingestoes_esperando), (8, 12), "ingestão nunca passa dos 80% compartilhados");

    // Sob saturação total da ingestão, o Servir adquire IMEDIATAMENTE o piso (2 slots = 20%).
    for i in 0..2 {
        let t = Instant::now();
        let p = tokio::time::timeout(Duration::from_millis(100), esc.adquirir_servir())
            .await
            .unwrap_or_else(|_| panic!("servir #{i} sofreu starvation"));
        assert!(p.eh_slot_reservado());
        assert!(t.elapsed() < Duration::from_millis(100));
        std::mem::forget(p);
    }
    assert_eq!(esc.metricas().servicos_ativos, 2);
    // Um 3º Servir não cabe no piso: espera na fila (não rouba slot de ingestão em andamento).
    let e3 = Arc::clone(&esc);
    let terceiro = tokio::spawn(async move { e3.adquirir_servir().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!terceiro.is_finished());
    assert_eq!(esc.metricas().servicos_esperando, 1);

    // Um slot compartilhado libera: a ingestão que espera fura a fila e fica com ele (o Servir segue esperando).
    liberar.add_permits(1);
    let t0 = Instant::now();
    loop {
        let m = esc.metricas();
        if m.ingestoes_total >= 9 {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "ingestão não assumiu o slot: {m:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let m = esc.metricas();
    assert_eq!(m.ingestoes_ativas, 8);
    assert_eq!(m.ingestoes_esperando, 11);
    assert_eq!(m.servicos_esperando, 1, "Servir continua atrás da fila de ingestão nos slots compartilhados");
    assert!(!terceiro.is_finished());

    // Termina tudo: a fila de ingestão drena e o Servir enfileirado acaba servido (sem deadlock).
    liberar.add_permits(100);
    for t in ingestoes {
        tokio::time::timeout(Duration::from_secs(5), t).await.unwrap().unwrap();
    }
    let p3 = tokio::time::timeout(Duration::from_secs(5), terceiro).await.unwrap().unwrap();
    drop(p3);
    let m = esc.metricas();
    assert_eq!(m.ingestoes_total, 20);
    assert_eq!(m.ingestoes_ativas, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn servir_continua_rapido_durante_rajada_continua_de_escrita() {
    let esc = EscalonadorIo::novo(10);
    let parar = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut escritores = Vec::new();
    for _ in 0..20 {
        let (e, p) = (Arc::clone(&esc), Arc::clone(&parar));
        escritores.push(tokio::spawn(async move {
            while !p.load(std::sync::atomic::Ordering::SeqCst) {
                let _permissao = e.adquirir_ingestao().await;
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut maior = Duration::ZERO;
    for _ in 0..50 {
        let t = Instant::now();
        let p = tokio::time::timeout(Duration::from_millis(250), esc.adquirir_servir())
            .await
            .expect("servir sofreu starvation sob rajada de ingestão");
        maior = maior.max(t.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
        drop(p);
    }
    assert!(maior < Duration::from_millis(100), "latência de aquisição do Servir: {maior:?}");
    parar.store(true, std::sync::atomic::Ordering::SeqCst);
    for e in escritores {
        e.await.unwrap();
    }
    let m = esc.metricas();
    assert!(m.ingestoes_total > 100 && m.servicos_total == 50, "{m:?}");
}

// ------------------------------------------------------------------------------------------
// 4. Testemunha de vigência
// ------------------------------------------------------------------------------------------

struct RedeComDispositivos {
    rede: Rede,
    eventos: Vec<EventoLogDispositivos>,
    companion: SigningKey,
    par_b: SigningKey,
    lib2: SigningKey,
    revogado: SigningKey,
}

/// A (admin), Librarian, Companion, Par B (revogado c/ rotação), Companion revogado e um 2º Librarian.
fn rede_com_dispositivos() -> RedeComDispositivos {
    let rede = montar_rede();
    let mut eventos = rede.eventos.clone();
    let (companion, par_b, lib2, revogado) = (chave(0xC1), chave(0xB1), chave(0xD1), chave(0xE1));
    let mut delegar = |dev: &SigningKey, id: &str, papel, caps: &[&str], xn: u8| {
        let ev = EventoLogDispositivos::criar_delegar(
            eventos.len() as i64 + 1,
            eventos.last().unwrap().hash,
            dev.verifying_key().to_bytes(),
            &payload_delegar(id, id, papel, caps, x25519_pub(xn)),
            atelier_core::db::agora(),
            &rede.par_a,
        )
        .unwrap();
        eventos.push(ev);
    };
    delegar(&companion, "celular", PapelDispositivo::Companion, &["assinar", "responder"], 3);
    delegar(&par_b, "par-b", PapelDispositivo::Par, &["admin"], 4);
    delegar(&lib2, "nas-2", PapelDispositivo::Librarian, &["sync"], 5);
    delegar(&revogado, "celular-perdido", PapelDispositivo::Companion, &["assinar"], 6);
    // Revoga o companion perdido.
    let rev = EventoLogDispositivos::criar_revogar(
        eventos.len() as i64 + 1,
        eventos.last().unwrap().hash,
        revogado.verifying_key().to_bytes(),
        &PayloadRevogar::default(),
        atelier_core::db::agora(),
        &rede.par_a,
    )
    .unwrap();
    eventos.push(rev);
    RedeComDispositivos { rede, eventos, companion, par_b, lib2, revogado }
}

#[test]
fn testemunha_renova_par_e_companion_e_recusa_si_mesmo_librarian_e_revogado() {
    let r = rede_com_dispositivos();
    let estado = reconstruir_estado(&r.rede.raiz.dono_pub(), &r.eventos).unwrap();
    let dono = &r.rede.dono_id;
    let cabeca = estado.cabeca_log;
    let agora = agora_secs();
    // O Librarian precisa de vigência cobrindo a cabeça atual do log.
    let atestado_lib = criar_atestado_inicial(
        dono, PapelDispositivo::Librarian, vec!["sync".into()], cabeca, agora, r.rede.lib.chave_assinatura(), &r.rede.par_a,
    )
    .unwrap();
    let lib_pub = r.rede.lib.device_pub();
    let mut ativos = std::collections::HashMap::new();
    ativos.insert(lib_pub, atestado_lib.clone());
    let testemunhar = |pedido: &AtestadoVigencia, agora_t: i64| {
        testemunhar_renovacao(
            &estado,
            dono,
            &atestado_lib,
            r.rede.lib.chave_assinatura(),
            &pedido.device_pub,
            pedido,
            agora_t,
        )
    };

    // (a) Par válido (A) — renovação após 8 dias.
    let depois = agora + 8 * 86_400;
    let pedido_a = criar_atestado_renovacao(dono, PapelDispositivo::Par, vec!["admin".into()], cabeca, depois, &r.rede.par_a).unwrap();
    let renovado_a = testemunhar(&pedido_a, depois).expect("Librarian testemunha Par válido");
    assert_eq!(renovado_a.assinaturas.len(), 2);
    assert!(renovado_a.assinaturas.iter().any(|s| s.assinante_pub == lib_pub));
    verificar_atestado_com_testemunhas(&renovado_a, &estado, &ativos, depois).expect("aceito pela verificação completa do core");

    // (b) Companion válido.
    let pedido_c = criar_atestado_renovacao(dono, PapelDispositivo::Companion, vec!["assinar".into()], cabeca, depois, &r.companion).unwrap();
    let renovado_c = testemunhar(&pedido_c, depois).expect("Librarian testemunha Companion");
    verificar_atestado_com_testemunhas(&renovado_c, &estado, &ativos, depois).unwrap();

    // (c) Nunca a si mesmo.
    let pedido_lib = criar_atestado_renovacao(dono, PapelDispositivo::Librarian, vec!["sync".into()], cabeca, depois, r.rede.lib.chave_assinatura()).unwrap();
    assert!(matches!(testemunhar(&pedido_lib, depois), Err(ErroRede::NaoAutorizado(_))));
    // (d) Nem outro Librarian.
    let pedido_lib2 = criar_atestado_renovacao(dono, PapelDispositivo::Librarian, vec!["sync".into()], cabeca, depois, &r.lib2).unwrap();
    assert!(matches!(testemunhar(&pedido_lib2, depois), Err(ErroRede::NaoAutorizado(_))));
    // (e) Dispositivo revogado.
    let pedido_rev = criar_atestado_renovacao(dono, PapelDispositivo::Companion, vec!["assinar".into()], cabeca, depois, &r.revogado).unwrap();
    assert!(matches!(testemunhar(&pedido_rev, depois), Err(ErroRede::DispositivoRevogado(_))), "revogado");
    // (f) Dispositivo desconhecido no log.
    let pedido_x = criar_atestado_renovacao(dono, PapelDispositivo::Par, vec![], cabeca, depois, &chave(0x99)).unwrap();
    assert!(matches!(testemunhar(&pedido_x, depois), Err(ErroRede::NaoAutorizado(_))));
    // (g) Pedido sem a assinatura do próprio alvo (renovar à revelia).
    let mut sem_propria = pedido_a.clone();
    sem_propria.assinaturas.clear();
    assert!(testemunhar(&sem_propria, depois).is_err());
    let mut adulterado = pedido_a.clone();
    adulterado.expira_em += 1;
    assert!(testemunhar(&adulterado, depois).is_err(), "campos alterados invalidam a assinatura do alvo");
    // (h) Librarian com a própria vigência vencida não testemunha ninguém.
    let muito_depois = agora + 200 * 86_400;
    let pedido_tarde = criar_atestado_renovacao(dono, PapelDispositivo::Par, vec!["admin".into()], cabeca, muito_depois, &r.rede.par_a).unwrap();
    assert!(matches!(testemunhar(&pedido_tarde, muito_depois), Err(ErroRede::VigenciaInvalida(_))));
    // (i) Outro dono.
    let outro = criar_atestado_renovacao("f".repeat(64), PapelDispositivo::Par, vec!["admin".into()], cabeca, depois, &r.rede.par_a).unwrap();
    assert!(testemunhar(&outro, depois).is_err());
    let _ = r.par_b;
}

// ------------------------------------------------------------------------------------------
// Servidor real (mTLS) para os testes ponta a ponta
// ------------------------------------------------------------------------------------------

struct ServidorTeste {
    addr: SocketAddr,
    desligar: watch::Sender<bool>,
    listener: ListenerAtivo,
    armazenamento: Arc<ArmazenamentoLibrarian>,
}

async fn subir_servidor(rede: &Rede, dir: &Path) -> ServidorTeste {
    let armazenamento = Arc::new(ArmazenamentoLibrarian::abrir(dir, None).unwrap());
    let servidor = ServidorLibrarian::novo(Arc::clone(&armazenamento), EscalonadorIo::novo(10), Arc::clone(&rede.lib));
    let (tx, rx) = watch::channel(false);
    let membro = rede.membro_do_librarian();
    membro.salvar(dir).unwrap();
    let listener = servidor
        .iniciar_locatario(membro, "127.0.0.1:0".parse().unwrap(), rx)
        .await
        .unwrap();
    ServidorTeste { addr: listener.endereco, desligar: tx, listener, armazenamento }
}

impl ServidorTeste {
    /// Desliga como o daemon: sinal, espera as sessões, fecha o WAL.
    async fn encerrar(self) {
        let _ = self.desligar.send(true);
        tokio::time::timeout(Duration::from_secs(15), self.listener.aguardar()).await.unwrap();
        self.armazenamento.fechar();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn testemunha_pela_rede_e_ingestao_so_para_par() {
    let r = rede_com_dispositivos();
    let dir = tempfile::tempdir().unwrap();
    let srv = subir_servidor(&r.rede, dir.path()).await;

    // O Librarian atualiza a vigência cobrindo a cabeça do log completo (cria uma nova delegação própria).
    // Aqui basta o que o servidor já tem: o atestado inicial cobre seq=2.
    let estado_cliente = Arc::new(reconstruir_estado(&r.rede.raiz.dono_pub(), &r.rede.eventos).unwrap());
    let validador = ValidadorPorEstado { estado: Arc::clone(&estado_cliente), dono_id: r.rede.dono_id.clone() };
    let mut sessao_a = conectar_rede(srv.addr, &r.rede.identidade_a(), &validador).await.expect("Par A conecta");

    // Bootstrap: com o log vazio só `LogAnexar` é aceito.
    let recusa = sessao_a.requisitar_bruto(&Mensagem::EscoposLista).await.unwrap();
    assert!(matches!(recusa, Mensagem::Erro { ref codigo, .. } if codigo == "nao_autorizado"), "{recusa:?}");
    // Log forjado/sem gênese é recusado; o legítimo (gênese da raiz) entra.
    assert!(sessao_a.anexar_log(vec![r.rede.eventos[1].clone()]).await.is_err());
    let (novos, _, cabeca) = sessao_a.anexar_log(r.rede.eventos.clone()).await.unwrap();
    assert_eq!((novos, cabeca.seq), (2, 2));
    sessao_a.ping().await.unwrap();

    // O Librarian testemunha a renovação do próprio Par A, pela rede.
    let cab = CabecaLog { seq: 2, hash: r.rede.eventos[1].hash };
    let pedido = criar_atestado_renovacao(&r.rede.dono_id, PapelDispositivo::Par, vec!["admin".into()], cab, agora_secs(), &r.rede.par_a).unwrap();
    let renovado = sessao_a.pedir_testemunha(pedido).await.expect("testemunha pela rede");
    assert!(renovado.assinaturas.iter().any(|s| s.assinante_pub == r.rede.lib.device_pub()));
    // Pedir para renovar o próprio Librarian pela rede: recusado.
    let pedido_lib = criar_atestado_renovacao(&r.rede.dono_id, PapelDispositivo::Librarian, vec!["sync".into()], cab, agora_secs(), r.rede.lib.chave_assinatura()).unwrap();
    assert!(matches!(sessao_a.pedir_testemunha(pedido_lib).await, Err(ErroRede::NaoAutorizado(_))));

    // Companion: conecta (vigência válida no log), pode pedir testemunha, mas não escreve nem lê dados.
    let mut ev_todos = r.rede.eventos.clone();
    for ev in &r.eventos[2..] {
        ev_todos.push(ev.clone());
    }
    let (n, _, _) = sessao_a.anexar_log(r.eventos[2..].to_vec()).await.unwrap();
    assert_eq!(n as usize, r.eventos.len() - 2);
    let estado_full = Arc::new(reconstruir_estado(&r.rede.raiz.dono_pub(), &ev_todos).unwrap());
    let cabeca_full = estado_full.cabeca_log;
    let _ = cabeca_full;
    let atestado_c = criar_atestado_inicial(
        &r.rede.dono_id, PapelDispositivo::Companion, vec!["assinar".into(), "responder".into()],
        CabecaLog { seq: 2, hash: r.rede.eventos[1].hash }, agora_secs(), &r.companion, &r.rede.par_a,
    )
    .unwrap();
    let id_c = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*r.rede.k_rede.as_bytes()))],
        chave_privada: r.companion.clone(),
        atestado: atestado_c.clone(),
    };
    let val_c = ValidadorPorEstado { estado: Arc::clone(&estado_cliente), dono_id: r.rede.dono_id.clone() };
    let mut sessao_c = conectar_rede(srv.addr, &id_c, &val_c).await.expect("Companion conecta");
    let pedido_c = criar_atestado_renovacao(&r.rede.dono_id, PapelDispositivo::Companion, vec!["assinar".into()], cab, agora_secs(), &r.companion).unwrap();
    sessao_c.pedir_testemunha(pedido_c).await.expect("Companion pede testemunha ao Librarian");
    assert!(matches!(sessao_c.requisitar(&Mensagem::EscoposLista).await, Err(ErroRede::NaoAutorizado(_))));
    let obj = selar_objeto(&r.companion, &r.rede.k_bancada, 1, &r.rede.escopo_bancada(), "itens", "u", 1, agora_ms() - 1000, false, b"x", Compressao::Nenhuma);
    assert!(matches!(sessao_c.enviar_objetos(vec![obj]).await, Err(ErroRede::NaoAutorizado(_))));

    // Companion revogado nem consegue abrir a conexão (o log do Librarian o conhece como revogado).
    let atestado_rev = criar_atestado_inicial(
        &r.rede.dono_id, PapelDispositivo::Companion, vec!["assinar".into()],
        CabecaLog { seq: 2, hash: r.rede.eventos[1].hash }, agora_secs(), &r.revogado, &r.rede.par_a,
    )
    .unwrap();
    let id_rev = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*r.rede.k_rede.as_bytes()))],
        chave_privada: r.revogado.clone(),
        atestado: atestado_rev,
    };
    assert!(conectar_rede(srv.addr, &id_rev, &val_c).await.is_err(), "revogado não conecta");

    // Quem não tem K_rede é cortado no handshake.
    let id_sem_k = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::gerar_aleatoria().unwrap())],
        chave_privada: r.rede.par_a.clone(),
        atestado: r.rede.atestado_a.clone(),
    };
    assert!(conectar_rede(srv.addr, &id_sem_k, &val_c).await.is_err());
    srv.encerrar().await;
}

// ------------------------------------------------------------------------------------------
// 5. Restore do zero ponta a ponta
// ------------------------------------------------------------------------------------------

fn pseudo_aleatorio(n: usize, semente: u64) -> Vec<u8> {
    let mut x = semente | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn criar_zip(arquivos: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    for (nome, dados) in arquivos {
        zip.start_file(*nome, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(dados).unwrap();
    }
    zip.finish().unwrap();
    buf.into_inner()
}

fn ler_zip(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        let mut dados = Vec::new();
        f.read_to_end(&mut dados).unwrap();
        out.insert(f.name().to_string(), dados);
    }
    out
}

/// O Par B virgem: só conhece o endereço do Librarian e a Chave de Recuperação.
async fn restaurar_como_par_b(addr: SocketAddr, chave_de_recuperacao: &str) -> RestauradoPorB {
    let semente = SementeOffline::de_codigo(chave_de_recuperacao).unwrap();
    let raiz = semente.derivar_raiz(); // R_priv e a raiz vivem só em RAM
    let mut sessao = conectar_restore(addr, &raiz).await.expect("autenticação pela raiz");
    let pacote = sessao.sessao.baixar_tudo(raiz.r_pub()).await.unwrap();

    // 1. Valida a cadeia do log a partir da raiz e só então confia no servidor.
    let estado = reconstruir_estado(&raiz.dono_pub(), &pacote.eventos_log).expect("log assinado válido");
    assert_eq!(estado.cabeca_log, pacote.cabeca_log, "cabeça do manifesto = cabeça da cadeia");
    sessao.verificar_servidor(&estado, &raiz.dono_id(), agora_secs()).expect("Librarian autêntico");

    // 2. Abre os envelopes de R_pub com R_priv (em RAM) e confere os hashes publicados no log.
    let mut chaves: BTreeMap<(String, u32), ChaveSimetrica> = BTreeMap::new();
    for env in &pacote.envelopes {
        assert!(estado.hashes_envelopes_vigentes.contains(&env.hash_blake3), "envelope fora do log (rollback?)");
        let k = raiz.abrir_envelope_recuperacao(env).unwrap();
        chaves.insert((env.escopo_id.clone(), env.chave_versao), k);
    }

    // 3. Decifra objetos compactados.
    let mut objetos = BTreeMap::new();
    for (escopo, lista) in &pacote.objetos {
        for obj in lista {
            let k = &chaves[&(escopo.clone(), obj.cabecalho.chave_versao)];
            let (_, claro) = decifrar_objeto(
                k.as_bytes(),
                &aad_de(escopo, obj.cabecalho.chave_versao, &obj.cabecalho.op_id),
                &obj.envelope_cifrado,
                1 << 20,
            )
            .unwrap();
            objetos.insert(escopo.clone(), String::from_utf8(claro).unwrap());
        }
    }

    // 4. Chunks (hash derivado por K_dedup) e aposentados.
    let (k_banc, k_cofre) = (
        chaves.iter().find(|((e, _), _)| e.starts_with("bancada:")).map(|(_, k)| k).unwrap(),
        chaves.iter().find(|((e, _), _)| e.starts_with("cofre:")).map(|(_, k)| k).unwrap(),
    );
    let k_dedup = derivar_chave_dedup(k_banc.as_bytes());
    let mut chunks = Vec::new();
    for (hash, blob) in &pacote.chunks {
        let escopo = chaves.keys().find(|(e, _)| e.starts_with("bancada:")).unwrap().0.clone();
        let (_, claro) = decifrar_objeto(
            k_banc.as_bytes(),
            &AadObjeto { escopo_id: escopo, chave_versao: 1, tipo_objeto: "chunk".into(), id_objeto: hex(hash) },
            blob,
            1 << 20,
        )
        .unwrap();
        assert_eq!(blake3::keyed_hash(&k_dedup, &claro).as_bytes(), hash, "chunk_hash derivado por K_dedup");
        chunks.push(claro);
    }
    let mut aposentados = BTreeMap::new();
    for (info, cifrado) in &pacote.aposentados {
        let escopo = chaves.keys().find(|(e, _)| e.starts_with("bancada:")).unwrap().0.clone();
        let (_, zip_claro) = decifrar_objeto(
            k_banc.as_bytes(),
            &AadObjeto { escopo_id: escopo, chave_versao: 1, tipo_objeto: "aposentado".into(), id_objeto: info.id.clone() },
            cifrado,
            64 << 20,
        )
        .unwrap();
        aposentados.insert(info.id.clone(), ler_zip(&zip_claro));
    }

    // 5. Emite o novo certificado `admin` do Par B no log, assinado pela raiz (Chave de Recuperação).
    let par_b = chave(0xB7);
    let mut p_b = payload_delegar("par-b", "Notebook B", PapelDispositivo::Par, &["admin"], x25519_pub(0xB8));
    p_b.envelopes_hashes = vec![];
    let ev = evento_da_raiz(
        &raiz,
        estado.cabeca_log.seq + 1,
        estado.cabeca_log.hash,
        TipoEventoLog::Delegar,
        Some(par_b.verifying_key().to_bytes()),
        serde_json::to_string(&p_b).unwrap(),
    );
    let (novos, _, cabeca) = sessao.sessao.anexar_log(vec![ev]).await.unwrap();
    assert_eq!((novos, cabeca.seq), (1, estado.cabeca_log.seq + 1));
    let log_final = sessao.sessao.baixar_log().await.unwrap();
    let estado_final = reconstruir_estado(&raiz.dono_pub(), &log_final).unwrap();
    assert!(estado_final.eh_admin_ativo(&par_b.verifying_key().to_bytes()), "Par B virou admin ativo");

    // O restore não dá permissão de escrita de dados nem de testemunha.
    let recusa = sessao
        .sessao
        .requisitar(&Mensagem::ChunkPut { chunk_hash: [1; 32], blob: vec![0; 100] })
        .await;
    assert!(matches!(recusa, Err(ErroRede::NaoAutorizado(_))));
    let _ = k_cofre;

    RestauradoPorB { objetos, chunks, aposentados, estado_final }
}

struct RestauradoPorB {
    objetos: BTreeMap<String, String>,
    chunks: Vec<Vec<u8>>,
    aposentados: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    #[allow(dead_code)]
    estado_final: EstadoConfianca,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_do_zero_ponta_a_ponta_com_chave_de_recuperacao() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let srv = subir_servidor(&rede, dir.path()).await;
    let dir_dono = dir.path().join("donos").join(&rede.dono_id);

    // ---------------- Par A ingere tudo, cifrado ----------------
    let validador = rede.validador_cliente();
    let mut a = conectar_rede(srv.addr, &rede.identidade_a(), &validador).await.unwrap();
    a.anexar_log(rede.eventos.clone()).await.unwrap();

    // Envelopes opacos: para R_pub (restore), para o Par A e para o Librarian (só K_rede).
    let par_a_x = x25519_pub(0xA2);
    let a_env = |escopo: &str, tipo, k: &ChaveSimetrica| criar_envelope_chave(escopo, 1, tipo, &par_a_x, k.as_bytes()).unwrap();
    let mut envs = rede.envelopes_r_pub.clone();
    envs.push(a_env("rede", TipoChave::Rede, &rede.k_rede));
    envs.push(a_env(&rede.escopo_cofre(), TipoChave::CofreSync, &rede.k_cofre));
    envs.push(criar_envelope_chave("rede", 1, TipoChave::Rede, &rede.lib.x25519_pub(), rede.k_rede.as_bytes()).unwrap());
    let (novos, dup) = a.enviar_envelopes(envs.clone()).await.unwrap();
    assert_eq!((novos as usize, dup), (envs.len(), 0));
    assert_eq!(a.enviar_envelopes(envs.clone()).await.unwrap().0, 0, "reenvio idempotente");
    let mut envelope_corrompido = envs[0].clone();
    envelope_corrompido.ciphertext[40] ^= 1;
    assert!(a.enviar_envelopes(vec![envelope_corrompido]).await.is_err());

    // Objetos: bancada + cofre (com o segredo) + canal, várias versões cada.
    let base = agora_ms() - 30_000;
    let texto_banc = format!("{{\"corpo\":\"{TEXTO_DA_BANCADA}\"}}");
    let texto_cofre = format!("{{\"segredo\":\"{SEGREDO_DO_COFRE}\"}}");
    let texto_canal = format!("{{\"msg\":\"{TEXTO_DO_CANAL}\"}}");
    let mut lote = Vec::new();
    for v in 1..=3u32 {
        let t = |s: &str| if v == 3 { s.to_string() } else { format!("{s} (rascunho {v})") };
        lote.push(selar_objeto(&rede.par_a, &rede.k_bancada, 1, &rede.escopo_bancada(), "itens", "doc-1", v, base + u64::from(v), false, t(&texto_banc).as_bytes(), Compressao::Deflate));
        lote.push(selar_objeto(&rede.par_a, &rede.k_cofre, 1, &rede.escopo_cofre(), "cofre_segredos", "seg-1", v, base + u64::from(v), false, t(&texto_cofre).as_bytes(), Compressao::Nenhuma));
        lote.push(selar_objeto(&rede.par_a, &rede.k_canal, 1, &rede.escopo_canal(), "conversa_eventos", "ev-1", v, base + u64::from(v), false, t(&texto_canal).as_bytes(), Compressao::Deflate));
    }
    let (gravados, dup, obsoletos, compactados) = a.enviar_objetos(lote).await.unwrap();
    assert_eq!((gravados, dup, obsoletos), (9, 0, 0));
    assert_eq!(compactados, 6, "2 versões antigas de cada um dos 3 objetos foram compactadas");

    // Chunks cifrados (hash derivado por K_dedup) e o aposentado.zip cifrado (>1 MiB: várias fatias).
    let k_dedup = derivar_chave_dedup(rede.k_bancada.as_bytes());
    let mut chunks_claros = Vec::new();
    for i in 0..3u64 {
        let claro = pseudo_aleatorio(60_000 + (i as usize) * 7_000, 0xC0FFEE + i);
        let hash = *blake3::keyed_hash(&k_dedup, &claro).as_bytes();
        let cab = CabecalhoObjeto { versao_formato: VERSAO_FORMATO_PADDED, chave_versao: 1, key_id: rede.k_bancada.key_id(), compressao: Compressao::Nenhuma, sinal_atencao: false, objeto_tag: hash };
        let blob = cifrar_objeto(
            rede.k_bancada.as_bytes(),
            &cab,
            &AadObjeto { escopo_id: rede.escopo_bancada(), chave_versao: 1, tipo_objeto: "chunk".into(), id_objeto: hex(&hash) },
            &claro,
        )
        .unwrap();
        assert!(a.enviar_chunk(hash, blob.clone()).await.unwrap());
        assert!(!a.enviar_chunk(hash, blob).await.unwrap(), "dedup dentro do namespace");
        chunks_claros.push(claro);
    }
    let zip_claro = criar_zip(&[
        ("workspace-antigo/notas.md", b"# notas aposentadas\nconteudo importante".as_slice()),
        ("workspace-antigo/dump.bin", &pseudo_aleatorio(2_500_000, 7)),
    ]);
    let id_aposentado = "ap-2026-11-workspace-antigo";
    let cab = CabecalhoObjeto { versao_formato: VERSAO_FORMATO_PADDED, chave_versao: 1, key_id: rede.k_bancada.key_id(), compressao: Compressao::Nenhuma, sinal_atencao: false, objeto_tag: *blake3::hash(id_aposentado.as_bytes()).as_bytes() };
    let zip_cifrado = cifrar_objeto(
        rede.k_bancada.as_bytes(),
        &cab,
        &AadObjeto { escopo_id: rede.escopo_bancada(), chave_versao: 1, tipo_objeto: "aposentado".into(), id_objeto: id_aposentado.into() },
        &zip_claro,
    )
    .unwrap();
    assert!(zip_cifrado.len() > 2 * 1_048_576, "arquivo de várias fatias");
    assert_eq!(zip_cifrado.len(), tamanho_da_faixa(zip_claro.len()));
    a.enviar_aposentado(id_aposentado, &zip_cifrado).await.unwrap();
    a.enviar_aposentado(id_aposentado, &zip_cifrado).await.unwrap(); // reenvio idempotente
    // M1: o servidor guardou diretamente o ciphertext já padded pelo cliente (sem prefixo em claro!).
    let guardado = std::fs::read(dir_dono.join("aposentados").join(format!("{id_aposentado}.cifrado"))).unwrap();
    assert_eq!(guardado.len(), zip_cifrado.len());
    assert!(eh_tamanho_faixa_aead(guardado.len()));
    assert_eq!(guardado, zip_cifrado);

    // ---------------- Par A é destruído ----------------
    drop(a);
    let Rede { codigo, dono_id, k_bancada, k_cofre, k_canal, k_catalogo, k_rede, .. } = rede;

    // ---------------- Par B virgem: só endereço + Chave de Recuperação ----------------
    // Uma Chave de Recuperação errada é cortada sem resposta.
    let outra = SementeOffline::gerar().unwrap();
    let outra_raiz = outra.derivar_raiz();
    assert!(conectar_restore(srv.addr, &outra_raiz).await.is_err(), "raiz de outro dono não entra");

    let b = restaurar_como_par_b(srv.addr, &codigo).await;
    assert_eq!(b.objetos[&format!("bancada:banc-0001")], texto_banc);
    assert_eq!(b.objetos[&format!("canal:canal-0001")], texto_canal);
    assert_eq!(b.objetos[&format!("cofre:banc-0001")], texto_cofre, "segredo do cofre recuperado");
    assert!(b.objetos[&format!("cofre:banc-0001")].contains(SEGREDO_DO_COFRE));
    assert_eq!(b.chunks, chunks_claros, "100% dos chunks");
    let zips = &b.aposentados[id_aposentado];
    assert_eq!(zips.len(), 2);
    assert_eq!(zips["workspace-antigo/notas.md"], b"# notas aposentadas\nconteudo importante");
    assert_eq!(zips["workspace-antigo/dump.bin"], pseudo_aleatorio(2_500_000, 7));

    // ---------------- Zero-Knowledge: o Librarian jamais teve a chave de leitura ----------------
    srv.encerrar().await;
    let sombra = [
        SEGREDO_DO_COFRE.as_bytes(), TEXTO_DA_BANCADA.as_bytes(), TEXTO_DO_CANAL.as_bytes(),
        b"# notas aposentadas".as_slice(), b"workspace-antigo/dump.bin".as_slice(),
    ];
    exigir_zero_knowledge(&dir_dono, &sombra, &[&k_bancada, &k_cofre, &k_canal, &k_catalogo]);
    // As identidades guardam só as chaves do próprio dispositivo; `membro.json` guarda SÓ a K_rede.
    let membro = std::fs::read_to_string(dir_dono.join("membro.json")).unwrap();
    assert!(membro.contains(&hex(k_rede.as_bytes())), "K_rede (admissão na rede) é a única chave simétrica");
    for k in [&k_bancada, &k_cofre, &k_canal, &k_catalogo] {
        assert!(!membro.contains(&hex(k.as_bytes())));
    }
    for f in arquivos_de(dir.path()) {
        let bytes = std::fs::read(&f).unwrap();
        for k in [&k_bancada, &k_cofre, &k_canal, &k_catalogo] {
            assert!(!contem(&bytes, k.as_bytes()) && !contem(&bytes, hex(k.as_bytes()).as_bytes()), "{}", f.display());
        }
    }
    // O tamanho de cada objeto guardado é o de uma faixa (padding em repouso).
    let conn = rusqlite::Connection::open(dir_dono.join("indice.db")).unwrap();
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM objetos_compactados", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 3, "3 objetos compactados (uma versão por objeto_tag)");
    // Desligamento limpo: sem arquivos -wal/-shm sobrando.
    drop(conn);
    assert!(!dir_dono.join("indice.db-wal").exists(), "WAL fechado");
    assert!(!dir_dono.join("indice.db-shm").exists());
    let _ = dono_id;
}

// ------------------------------------------------------------------------------------------
// Daemon: processo real, healthcheck e desligamento limpo por SIGTERM
// ------------------------------------------------------------------------------------------

fn porta_livre() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn comando_librarian(dados: &Path, porta: u16, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_atelier-librarian"));
    c.args(args)
        .env_clear()
        .env("ATELIER_LIBRARIAN_DADOS", dados)
        .env("ATELIER_LIBRARIAN_PORTA", porta.to_string())
        .env("ATELIER_LIBRARIAN_BIND", "127.0.0.1")
        .env("ATELIER_LIBRARIAN_NOME", "nas-teste")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_real_sobe_responde_saude_e_encerra_limpo_com_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let dados = dir.path().join("volume");
    let porta = porta_livre();

    // Primeira execução cria a identidade (0600) e o volume (0700).
    assert!(comando_librarian(&dados, porta, &["identidade"]).status().unwrap().success());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&dados).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(dados.join("identidade/device.ed25519")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // Sem pulso (daemon parado) o healthcheck falha.
    assert!(!comando_librarian(&dados, porta, &["saude"]).status().unwrap().success());

    // Um Par admin pareou este Librarian (simulado: pacote de boas-vindas com só K_rede).
    let lib = Arc::new(IdentidadeLibrarian::carregar_ou_criar(&dados, "nas-teste").unwrap());
    let rede = montar_rede_com(lib);
    rede.membro_do_librarian().salvar(&dados).unwrap();

    let mut filho = comando_librarian(&dados, porta, &["servir"]).spawn().unwrap();
    let t0 = Instant::now();
    while comando_librarian(&dados, porta, &["saude"]).status().unwrap().code() != Some(0) {
        assert!(t0.elapsed() < Duration::from_secs(15), "daemon não ficou saudável");
        assert!(filho.try_wait().unwrap().is_none(), "daemon morreu ao subir");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Atende o Par A de verdade.
    let addr: SocketAddr = format!("127.0.0.1:{porta}").parse().unwrap();
    let validador = rede.validador_cliente();
    let mut a = conectar_rede(addr, &rede.identidade_a(), &validador).await.unwrap();
    a.anexar_log(rede.eventos.clone()).await.unwrap();
    a.ping().await.unwrap();
    assert!(dados.join("donos").join(&rede.dono_id).join("indice.db-wal").exists() || dados.join("donos").join(&rede.dono_id).join("indice.db").exists());

    // SIGTERM: encerramento limpo (exit 0, pulso removido, WAL fechado) mesmo com sessão aberta.
    let kill = std::process::Command::new("kill").args(["-TERM", &filho.id().to_string()]).status().unwrap();
    assert!(kill.success());
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = filho.try_wait().unwrap() {
            break s;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "daemon não encerrou após SIGTERM");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(status.success(), "saída: {status:?}");
    assert!(!dados.join(".pulso").exists());
    let dir_dono = dados.join("donos").join(&rede.dono_id);
    assert!(dir_dono.join("indice.db").exists());
    assert!(!dir_dono.join("indice.db-wal").exists(), "WAL fechado no desligamento");
    assert!(!dir_dono.join("indice.db-shm").exists());
    assert!(a.ping().await.is_err(), "sessão foi encerrada");
}

#[test]
fn varredura_de_zero_knowledge_detecta_vazamento_de_verdade() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x.bin"), b"....senha-do-banco-de-producao-#42....").unwrap();
    let r = std::panic::catch_unwind(|| {
        exigir_zero_knowledge(dir.path(), &[SEGREDO_DO_COFRE.as_bytes()], &[]);
    });
    assert!(r.is_err(), "a varredura precisa acusar plaintext no disco");
}

// ------------------------------------------------------------------------------------------
// Hardening de Segurança (Auditoria Opus 5.5): G1, M2/M3, M4, M5, Menor 1 & Menor 2
// ------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn g1_log_anexar_com_seq_invalido_nao_entra_em_panic() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&rede.dono_id).unwrap();

    let mut casos = Vec::new();
    for seq_ruim in [0i64, -1, i64::MIN] {
        let mut ev = rede.eventos[0].clone();
        ev.seq = seq_ruim;
        casos.push((seq_ruim, ev));
    }

    // 1. Com log vazio (direto no armazenamento): erro limpo, zero panic.
    for (seq_ruim, ev) in &casos {
        let err = dono.anexar_eventos_log(std::slice::from_ref(ev)).unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "log vazio seq={seq_ruim}: erro inesperado {err:?}"
        );
    }

    // 2. Com log preenchido (direto no armazenamento): erro limpo, zero panic.
    dono.anexar_eventos_log(&rede.eventos).unwrap();
    for (seq_ruim, ev) in &casos {
        let err = dono.anexar_eventos_log(std::slice::from_ref(ev)).unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "log preenchido seq={seq_ruim}: erro inesperado {err:?}"
        );
    }

    // 3. Pela rede (mTLS + LogAnexar): servidor continua vivo e respondendo normalmente.
    let dir_srv = tempfile::tempdir().unwrap();
    let srv = subir_servidor(&rede, dir_srv.path()).await;
    let validador = rede.validador_cliente();
    let mut sessao = conectar_rede(srv.addr, &rede.identidade_a(), &validador).await.unwrap();
    for (seq_ruim, ev) in &casos {
        let err = sessao.anexar_log(vec![ev.clone()]).await.unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "rede log vazio seq={seq_ruim}: {err:?}"
        );
    }
    sessao.anexar_log(rede.eventos.clone()).await.unwrap();
    for (seq_ruim, ev) in &casos {
        let err = sessao.anexar_log(vec![ev.clone()]).await.unwrap_err();
        assert!(
            matches!(err, ErroRede::FormatoInvalido(_)),
            "rede log preenchido seq={seq_ruim}: {err:?}"
        );
    }
    sessao.ping().await.unwrap();
    srv.encerrar().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m2_m3_companion_barrado_antes_do_escalonador_frame_64k_e_limite_pre_auth_por_ip() {
    let r = rede_com_dispositivos();
    let dir = tempfile::tempdir().unwrap();
    let armazenamento = Arc::new(ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap());
    let escalonador = EscalonadorIo::novo(10);
    let servidor = ServidorLibrarian::novo(
        Arc::clone(&armazenamento),
        Arc::clone(&escalonador),
        Arc::clone(&r.rede.lib),
    );
    let (tx, rx) = watch::channel(false);
    let membro = r.rede.membro_do_librarian();
    membro.salvar(dir.path()).unwrap();
    let listener = servidor
        .iniciar_locatario(membro, "127.0.0.1:0".parse().unwrap(), rx)
        .await
        .unwrap();
    let addr = listener.endereco;

    // Semeia o log completo (com Companion).
    let dono = armazenamento.dono(&r.rede.dono_id).unwrap();
    dono.anexar_eventos_log(&r.eventos).unwrap();

    // Conecta Companion.
    let atestado_c = criar_atestado_inicial(
        &r.rede.dono_id,
        PapelDispositivo::Companion,
        vec!["assinar".into(), "responder".into()],
        CabecaLog { seq: 2, hash: r.rede.eventos[1].hash },
        agora_secs(),
        &r.companion,
        &r.rede.par_a,
    )
    .unwrap();
    let id_c = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*r.rede.k_rede.as_bytes()))],
        chave_privada: r.companion.clone(),
        atestado: atestado_c,
    };
    let val_c = ValidadorPorEstado {
        estado: Arc::new(reconstruir_estado(&r.rede.raiz.dono_pub(), &r.eventos).unwrap()),
        dono_id: r.rede.dono_id.clone(),
    };
    let mut sessao_c = conectar_rede(addr, &id_c, &val_c).await.unwrap();

    // 1. Companion tentando enviar ObjetoPut é barrado ANTES do EscalonadorIo (ingestoes_total permanece 0).
    let antes_ing = escalonador.metricas().ingestoes_total;
    let antes_srv = escalonador.metricas().servicos_total;
    let obj_pequeno = selar_objeto(
        &r.companion,
        &r.rede.k_bancada,
        1,
        &r.rede.escopo_bancada(),
        "itens",
        "u-comp",
        1,
        agora_ms() - 1000,
        false,
        b"x",
        Compressao::Nenhuma,
    );
    let err = sessao_c.enviar_objetos(vec![obj_pequeno]).await.unwrap_err();
    assert!(matches!(err, ErroRede::NaoAutorizado(_)), "esperado NaoAutorizado: {err:?}");
    assert_eq!(
        escalonador.metricas().ingestoes_total,
        antes_ing,
        "Companion não pode ocupar nem contabilizar slot de Ingestão no EscalonadorIo"
    );
    assert_eq!(
        escalonador.metricas().servicos_total,
        antes_srv,
        "Companion não pode ocupar slot de Servir em operação proibida"
    );

    // 2. Frame acima de 64 KiB (LIMITE_FRAME_CONTROLE) vindo de Companion é recusado (sessão cortada).
    let obj_grande = selar_objeto(
        &r.companion,
        &r.rede.k_bancada,
        1,
        &r.rede.escopo_bancada(),
        "itens",
        "u-comp-grande",
        1,
        agora_ms() - 1000,
        false,
        &vec![0x42u8; LIMITE_FRAME_CONTROLE + 4096],
        Compressao::Nenhuma,
    );
    let err_frame = sessao_c.enviar_objetos(vec![obj_grande]).await.unwrap_err();
    assert!(
        matches!(err_frame, ErroRede::Transporte(_)),
        "servidor deve cortar conexão de Companion com frame > 64 KiB sem alocar: {err_frame:?}"
    );

    // 3. Limite de sessões simultâneas por device_pub (máx. 4) e sessão autenticada imune à saturação pré-auth.
    let val_a = ValidadorPorEstado {
        estado: Arc::new(reconstruir_estado(&r.rede.raiz.dono_pub(), &r.eventos).unwrap()),
        dono_id: r.rede.dono_id.clone(),
    };
    let mut sessoes_a = Vec::new();
    for _ in 0..MAX_SESSOES_POR_DISPOSITIVO {
        let mut s = conectar_rede(addr, &r.rede.identidade_a(), &val_a).await.unwrap();
        s.ping().await.unwrap();
        sessoes_a.push(s);
    }
    // A 5ª sessão simultânea do mesmo device_pub é recusada (fecha após autenticar).
    if let Ok(mut extra) = conectar_rede(addr, &r.rede.identidade_a(), &val_a).await {
        assert!(
            extra.ping().await.is_err(),
            "5ª sessão simultânea do mesmo device_pub deve ser encerrada"
        );
    }

    // 4. Limite pré-auth por IP (8): 8 conexões TCP paradas em pré-auth do mesmo IP (127.0.0.1)
    // saturam a cota pré-auth desse IP -> a 9ª conexão em pré-auth é descartada imediatamente,
    // enquanto a sessão já autenticada continua funcionando perfeitamente!
    let mut pre_auth_lentas = Vec::new();
    for _ in 0..MAX_PRE_AUTH_POR_IP {
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        pre_auth_lentas.push(tcp);
    }
    // Aguarda o accept loop registrar as 8 conexões em pré-auth.
    tokio::time::sleep(Duration::from_millis(80)).await;
    // A 9ª conexão do mesmo IP (enquanto as 8 estão em pré-auth) deve falhar rápido no handshake!
    let tentativa_9 = tokio::time::timeout(
        Duration::from_millis(500),
        conectar_rede(addr, &id_c, &val_c),
    )
    .await;
    assert!(
        matches!(tentativa_9, Ok(Err(_))),
        "9ª conexão em pré-auth do mesmo IP deve ser recusada imediatamente (ok={})",
        matches!(tentativa_9, Ok(Ok(_)))
    );
    // Sessão já autenticada continua viva e respondendo sem sofrer impacto da rajada pré-auth!
    sessoes_a[0].ping().await.unwrap();

    drop(pre_auth_lentas);
    drop(sessoes_a);
    let _ = tx.send(true);
    tokio::time::timeout(Duration::from_secs(15), listener.aguardar()).await.unwrap();
    armazenamento.fechar();
}

#[test]
fn m4_device_pub_invalido_recusado_e_chunk_conflitante_recusado() {
    let r = rede_com_dispositivos();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&r.rede.dono_id).unwrap();
    dono.anexar_eventos_log(&r.eventos).unwrap();

    let base = agora_ms() - 10_000;
    let montar_com_device_pub = |dev_pub: [u8; 32], uuid: &str| {
        let mut obj = selar_objeto(
            &r.rede.par_a,
            &r.rede.k_bancada,
            1,
            &r.rede.escopo_bancada(),
            "itens",
            uuid,
            1,
            base,
            false,
            b"{\"dado\":1}",
            Compressao::Nenhuma,
        );
        // Par A (remetente ativo) tenta retransmitir alegando outro `device_pub`, e assina o cabeçalho.
        obj.device_pub = dev_pub;
        obj.assinatura_cabecalho = r.rede.par_a.sign(&obj.bytes_para_assinar()).to_bytes().to_vec();
        obj
    };

    // 1. device_pub desconhecido -> recusado.
    let desconhecido = montar_com_device_pub(chave(0x7F).verifying_key().to_bytes(), "u-desc");
    assert!(matches!(dono.ingerir_objeto(&desconhecido), Err(ErroRede::NaoAutorizado(_))));

    // 2. device_pub revogado -> recusado.
    let revogado = montar_com_device_pub(r.revogado.verifying_key().to_bytes(), "u-rev");
    assert!(matches!(dono.ingerir_objeto(&revogado), Err(ErroRede::NaoAutorizado(_))));

    // 3. device_pub não-Par (Companion ativo) -> recusado.
    let companion = montar_com_device_pub(r.companion.verifying_key().to_bytes(), "u-comp");
    assert!(matches!(dono.ingerir_objeto(&companion), Err(ErroRede::NaoAutorizado(_))));

    // 4. device_pub Par ativo (par_b) retransmitido por Par A -> aceito!
    let par_b_ok = montar_com_device_pub(r.par_b.verifying_key().to_bytes(), "u-par-b");
    assert_eq!(dono.ingerir_objeto(&par_b_ok).unwrap(), ResultadoIngestao::Gravado);

    // 5. ChunkPut com bytes diferentes para o mesmo chunk_hash -> recusado com ErroRede::Cripto!
    let k_dedup = derivar_chave_dedup(r.rede.k_bancada.as_bytes());
    let plano1 = vec![0x11u8; 4096];
    let plano2 = vec![0x22u8; 4096];
    let chunk_hash = *blake3::keyed_hash(&k_dedup, &plano1).as_bytes();
    let cab = CabecalhoObjeto {
        versao_formato: VERSAO_FORMATO_PADDED,
        chave_versao: 1,
        key_id: r.rede.k_bancada.key_id(),
        compressao: Compressao::Nenhuma,
        sinal_atencao: false,
        objeto_tag: chunk_hash,
    };
    let aad = AadObjeto {
        escopo_id: r.rede.escopo_bancada(),
        chave_versao: 1,
        tipo_objeto: "chunk".into(),
        id_objeto: hex(&chunk_hash),
    };
    let blob1 = cifrar_objeto(r.rede.k_bancada.as_bytes(), &cab, &aad, &plano1).unwrap();
    let blob2 = cifrar_objeto(r.rede.k_bancada.as_bytes(), &cab, &aad, &plano2).unwrap();
    assert_ne!(blob1, blob2);

    assert!(dono.guardar_chunk(&chunk_hash, &blob1).unwrap(), "primeiro chunk é novo");
    assert!(!dono.guardar_chunk(&chunk_hash, &blob1).unwrap(), "mesmo ciphertext é dedup legítimo");
    let err_conflito = dono.guardar_chunk(&chunk_hash, &blob2).unwrap_err();
    assert!(
        matches!(err_conflito, ErroRede::Cripto(_)),
        "chunk_hash com ciphertext diferente deve falhar: {err_conflito:?}"
    );
    // Conteúdo original permanece intacto.
    assert_eq!(dono.ler_chunk(&chunk_hash).unwrap().unwrap(), blob1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m5_seed_do_log_no_pareamento_piso_rollback_e_rotacao_k_rede() {
    let rede = montar_rede();

    // 1. Pareamento com `log_eventos` em `payload_extra` semeia o log imediatamente!
    let dir_seed = tempfile::tempdir().unwrap();
    let arm_seed = ArmazenamentoLibrarian::abrir(dir_seed.path(), None).unwrap();
    let env_k1 = criar_envelope_chave("rede", 1, TipoChave::Rede, &rede.lib.x25519_pub(), rede.k_rede.as_bytes())
        .unwrap();
    let payload_extra = serde_json::to_vec(&serde_json::json!({
        "log_eventos": rede.eventos,
    }))
    .unwrap();
    let membro_semeado = rede
        .lib
        .aceitar_boas_vindas(
            &PacoteBoasVindas {
                dono_id: rede.dono_id.clone(),
                atestado: Some(rede.atestado_lib.clone()),
                envelopes: vec![env_k1],
                enderecos_pares: vec![],
                payload_extra,
            },
            Some(&arm_seed),
        )
        .unwrap();
    membro_semeado.salvar(dir_seed.path()).unwrap();
    let dono_semeado = arm_seed.dono(&rede.dono_id).unwrap();
    assert_eq!(
        dono_semeado.cabeca_log().unwrap().seq,
        2,
        "log precisa estar semeado imediatamente após aceitar_boas_vindas"
    );
    assert_eq!(dono_semeado.piso_seq_log().unwrap(), 2);

    // 2. Piso anti-rollback: com log vazio mas piso_seq_log=2, plantar log truncado (seq=1) é recusado!
    let dir_piso = tempfile::tempdir().unwrap();
    let arm_piso = ArmazenamentoLibrarian::abrir(dir_piso.path(), None).unwrap();
    let dono_piso = arm_piso.dono(&rede.dono_id).unwrap();
    dono_piso.definir_piso_seq_log(2).unwrap();
    let err_rollback = dono_piso.anexar_eventos_log(&rede.eventos[..1]).unwrap_err();
    assert!(
        matches!(err_rollback, ErroRede::ConflitoLog(_)),
        "rollback abaixo do piso deve ser recusado: {err_rollback:?}"
    );
    assert_eq!(dono_piso.cabeca_log().unwrap().seq, 0);
    // Log completo alcançando o piso (>= 2) é aceito.
    dono_piso.anexar_eventos_log(&rede.eventos).unwrap();
    assert_eq!(dono_piso.cabeca_log().unwrap().seq, 2);

    // 3. Rotação de K_rede via EnvelopePut (TipoChave::Rede endereçado ao Librarian, com hash no log assinado):
    //    atualiza membro.json em disco e passa a aceitar novas conexões mTLS com K_rede v2!
    let srv_esc = EscalonadorIo::novo(10);
    let servidor = ServidorLibrarian::novo(Arc::clone(&Arc::new(arm_seed)), srv_esc, Arc::clone(&rede.lib));
    let (tx, rx) = watch::channel(false);
    let listener = servidor
        .iniciar_locatario(membro_semeado, "127.0.0.1:0".parse().unwrap(), rx)
        .await
        .unwrap();
    let addr = listener.endereco;

    let mut sessao_a = conectar_rede(addr, &rede.identidade_a(), &rede.validador_cliente())
        .await
        .unwrap();
    // Par A gera K_rede v2 e publica evento Rotacionar no log assinado com hash do envelope do Librarian.
    let k_rede_v2 = ChaveSimetrica::gerar_aleatoria().unwrap();
    let env_v2 = criar_envelope_chave(
        "rede",
        2,
        TipoChave::Rede,
        &rede.lib.x25519_pub(),
        k_rede_v2.as_bytes(),
    )
    .unwrap();
    let mut nova_versao = BTreeMap::new();
    nova_versao.insert("rede".to_string(), 2u32);
    let ev_rot = EventoLogDispositivos::criar_rotacionar(
        3,
        rede.eventos[1].hash,
        &PayloadRotacionar {
            motivo: Some("rotação periódica de K_rede".into()),
            nova_chave_versao: nova_versao,
            envelopes_hashes: vec![env_v2.hash_blake3],
            envelopes_removidos: vec![],
            substituir_envelopes: false,
        },
        atelier_core::db::agora(),
        &rede.par_a,
    )
    .unwrap();
    let (novos_log, _, cabeca3) = sessao_a.anexar_log(vec![ev_rot.clone()]).await.unwrap();
    assert_eq!((novos_log, cabeca3.seq), (1, 3));

    // Entrega o envelope v2 de K_rede ao Librarian.
    let (novos_env, _) = sessao_a.enviar_envelopes(vec![env_v2]).await.unwrap();
    assert_eq!(novos_env, 1);

    // Verifica que `membro.json` em disco foi atualizado com a versão 2 e contém a nova K_rede.
    let membro_disco = Membro::carregar(dir_seed.path(), &rede.dono_id).unwrap().unwrap();
    assert_eq!(membro_disco.versao_k_rede_atual(), 2);
    let membro_json = std::fs::read_to_string(Membro::caminho(dir_seed.path(), &rede.dono_id)).unwrap();
    assert!(membro_json.contains(&hex(k_rede_v2.as_bytes())));

    // Nova conexão mTLS usando SOMENTE K_rede v2 funciona imediatamente (sem reiniciar o servidor!).
    let mut eventos3 = rede.eventos.clone();
    eventos3.push(ev_rot);
    let val3 = ValidadorPorEstado {
        estado: Arc::new(reconstruir_estado(&rede.raiz.dono_pub(), &eventos3).unwrap()),
        dono_id: rede.dono_id.clone(),
    };
    let id_a_v2 = IdentidadeTransporte {
        k_rede_vigentes: vec![(2, ChaveSimetrica::de_bytes(*k_rede_v2.as_bytes()))],
        chave_privada: rede.par_a.clone(),
        atestado: rede.atestado_a.clone(),
    };
    let mut sessao_v2 = conectar_rede(addr, &id_a_v2, &val3)
        .await
        .expect("Librarian deve aceitar K_rede v2 imediatamente após rotação");
    sessao_v2.ping().await.unwrap();

    drop(sessao_v2);
    drop(sessao_a);
    let _ = tx.send(true);
    tokio::time::timeout(Duration::from_secs(15), listener.aguardar()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn menor_1_e_2_testemunha_outro_device_recusada_e_sessao_expirada_recusada() {
    let r = rede_com_dispositivos();
    let dir = tempfile::tempdir().unwrap();
    let srv = subir_servidor(&r.rede, dir.path()).await;
    let dono = srv.armazenamento.dono(&r.rede.dono_id).unwrap();
    dono.anexar_eventos_log(&r.eventos).unwrap();

    let estado_full = Arc::new(reconstruir_estado(&r.rede.raiz.dono_pub(), &r.eventos).unwrap());
    let validador = ValidadorPorEstado {
        estado: Arc::clone(&estado_full),
        dono_id: r.rede.dono_id.clone(),
    };

    // 1. Menor 2: Par A tenta pedir TestemunhaPedido em nome do Companion (`device_pub != par_pub`).
    //    Mesmo o pedido estando validamente autoassinado pelo Companion, o servidor DEVE recusar!
    let mut sessao_a = conectar_rede(srv.addr, &r.rede.identidade_a(), &validador).await.unwrap();
    let cab = CabecaLog { seq: 2, hash: r.rede.eventos[1].hash };
    let pedido_do_companion = criar_atestado_renovacao(
        &r.rede.dono_id,
        PapelDispositivo::Companion,
        vec!["assinar".into()],
        cab,
        agora_secs(),
        &r.companion,
    )
    .unwrap();
    let err_outro = sessao_a.pedir_testemunha(pedido_do_companion).await.unwrap_err();
    assert!(
        matches!(err_outro, ErroRede::NaoAutorizado(_)),
        "Par A não pode pedir testemunha para device_pub de outro dispositivo: {err_outro:?}"
    );

    // 2. Menor 1: Sessão viva cujo atestado expira durante a conexão passa a ser recusada!
    let agora = agora_secs();
    let mut atestado_curto = AtestadoVigencia {
        device_pub: r.rede.par_a.verifying_key().to_bytes(),
        dono_id: r.rede.dono_id.clone(),
        papel: PapelDispositivo::Par,
        capacidades: vec!["admin".into()],
        emitido_em: agora - 5,
        expira_em: agora + 2,
        cabeca_log: cab,
        assinaturas: vec![],
    };
    assinar_atestado(&mut atestado_curto, &r.rede.par_a);
    atestado_curto.assinaturas.push(AssinaturaAtestado {
        assinante_pub: r.rede.raiz.dono_pub(),
        assinatura: r.rede.raiz.assinar_com_raiz(&atestado_curto.bytes_para_assinar()).to_vec(),
    });
    let id_curto = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, ChaveSimetrica::de_bytes(*r.rede.k_rede.as_bytes()))],
        chave_privada: r.rede.par_a.clone(),
        atestado: atestado_curto,
    };
    let mut sessao_curta = conectar_rede(srv.addr, &id_curto, &validador)
        .await
        .expect("conecta enquanto atestado curto ainda é válido");
    sessao_curta.ping().await.expect("funciona antes de expirar");

    // Espera o atestado expirar mantendo a mesma sessão TCP/TLS viva.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let err_expirada = sessao_curta.requisitar(&Mensagem::EscoposLista).await.unwrap_err();
    assert!(
        matches!(err_expirada, ErroRede::VigenciaInvalida(_)),
        "sessão viva expirada deve retornar VigenciaInvalida: {err_expirada:?}"
    );
    let err_ping_exp = sessao_curta.ping().await.unwrap_err();
    assert!(
        matches!(err_ping_exp, ErroRede::VigenciaInvalida(_)),
        "até Ping deve ser recusado em sessão expirada: {err_ping_exp:?}"
    );

    drop(sessao_curta);
    drop(sessao_a);
    srv.encerrar().await;
}

#[test]
fn m1_padding_aead_oculta_tamanho_real_em_disco_e_sqlite() {
    let rede = montar_rede();
    let dir = tempfile::tempdir().unwrap();
    let arm = ArmazenamentoLibrarian::abrir(dir.path(), None).unwrap();
    let dono = arm.dono(&rede.dono_id).unwrap();
    dono.anexar_eventos_log(&rede.eventos).unwrap();

    // Dois chunks de tamanhos bem distintos na mesma faixa (100 B vs 9.000 B → faixa 16 KiB).
    let k_dedup = derivar_chave_dedup(rede.k_bancada.as_bytes());
    let payload_pequeno = vec![0x31u8; 100];
    let payload_medio = vec![0x32u8; 9_000];
    let hash_pequeno = *blake3::keyed_hash(&k_dedup, &payload_pequeno).as_bytes();
    let hash_medio = *blake3::keyed_hash(&k_dedup, &payload_medio).as_bytes();

    let selar_chunk = |hash: [u8; 32], dados: &[u8]| {
        let cab = CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO_PADDED,
            chave_versao: 1,
            key_id: rede.k_bancada.key_id(),
            compressao: Compressao::Nenhuma,
            sinal_atencao: false,
            objeto_tag: hash,
        };
        cifrar_objeto(
            rede.k_bancada.as_bytes(),
            &cab,
            &AadObjeto {
                escopo_id: rede.escopo_bancada(),
                chave_versao: 1,
                tipo_objeto: "chunk".into(),
                id_objeto: hex(&hash),
            },
            dados,
        )
        .unwrap()
    };

    let ct_pequeno = selar_chunk(hash_pequeno, &payload_pequeno);
    let ct_medio = selar_chunk(hash_medio, &payload_medio);
    assert_eq!(ct_pequeno.len(), 16 * 1024);
    assert_eq!(ct_medio.len(), 16 * 1024);

    assert!(dono.guardar_chunk(&hash_pequeno, &ct_pequeno).unwrap());
    assert!(dono.guardar_chunk(&hash_medio, &ct_medio).unwrap());

    // Também testa dois objetos compactados na mesma faixa (100 B vs 9.000 B).
    let base = agora_ms() - 5_000;
    let obj_pequeno = selar_objeto(
        &rede.par_a,
        &rede.k_bancada,
        1,
        &rede.escopo_bancada(),
        "itens",
        "doc-pequeno",
        1,
        base,
        false,
        &payload_pequeno,
        Compressao::Nenhuma,
    );
    let obj_medio = selar_objeto(
        &rede.par_a,
        &rede.k_bancada,
        1,
        &rede.escopo_bancada(),
        "itens",
        "doc-medio",
        2,
        base + 1,
        false,
        &payload_medio,
        Compressao::Nenhuma,
    );
    assert_eq!(dono.ingerir_objeto(&obj_pequeno).unwrap(), ResultadoIngestao::Gravado);
    assert_eq!(dono.ingerir_objeto(&obj_medio).unwrap(), ResultadoIngestao::Gravado);

    // Verifica arquivos em disco: exatamente o mesmo tamanho (16 KiB) e ZERO prefixo de tamanho em claro.
    let h_p = hex(&hash_pequeno);
    let h_m = hex(&hash_medio);
    let arq_p = std::fs::read(dono.diretorio().join("chunks").join(&h_p[..2]).join(&h_p)).unwrap();
    let arq_m = std::fs::read(dono.diretorio().join("chunks").join(&h_m[..2]).join(&h_m)).unwrap();
    assert_eq!(arq_p.len(), 16 * 1024);
    assert_eq!(arq_m.len(), 16 * 1024);
    assert_ne!(&arq_p[..8], &(100u64).to_le_bytes());
    assert_ne!(&arq_m[..8], &(9_000u64).to_le_bytes());

    // Verifica no SQLite do Librarian: `chunks_cifrados.tamanho` e `length(envelope_cifrado)`
    // registram exclusivamente o tamanho da faixa (16 KiB), nunca 100 ou 9.000!
    dono.fechar();
    let conn = rusqlite::Connection::open(dono.diretorio().join("indice.db")).unwrap();
    let tamanhos_chunks: Vec<i64> = conn
        .prepare("SELECT tamanho FROM chunks_cifrados ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(tamanhos_chunks, vec![16 * 1024, 16 * 1024]);

    let tamanhos_objs: Vec<i64> = conn
        .prepare("SELECT length(envelope_cifrado) FROM objetos_compactados ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(tamanhos_objs, vec![16 * 1024, 16 * 1024]);

    // Servidor recusa chunk v1 (sem padding AEAD).
    drop(conn);
    let dono2 = arm.dono(&rede.dono_id).unwrap();
    let cab_v1 = CabecalhoObjeto {
        versao_formato: atelier_core::rede::VERSAO_FORMATO,
        chave_versao: 1,
        key_id: rede.k_bancada.key_id(),
        compressao: Compressao::Nenhuma,
        sinal_atencao: false,
        objeto_tag: hash_pequeno,
    };
    let ct_v1 = cifrar_objeto(
        rede.k_bancada.as_bytes(),
        &cab_v1,
        &AadObjeto {
            escopo_id: rede.escopo_bancada(),
            chave_versao: 1,
            tipo_objeto: "chunk".into(),
            id_objeto: "v1".into(),
        },
        &payload_pequeno,
    )
    .unwrap();
    let err = dono2.guardar_chunk(&[0xEE; 32], &ct_v1).unwrap_err();
    assert!(matches!(err, ErroRede::FormatoInvalido(_)), "v1 sem padding AEAD deve ser recusado: {err:?}");
}

#[tokio::test]
async fn librarian_recupera_k_rede_apos_multiplas_rotacoes_e_aplica_anti_downgrade() {
    let dir = tempfile::tempdir().unwrap();
    let mut rede = montar_rede();

    // Delega também um segundo Par B em K_rede v1 (vai ficar offline durante 4 rotações!).
    let par_b = chave(0xB2);
    let par_b_pub = par_b.verifying_key().to_bytes();
    let par_b_x = x25519_pub(0xB2);
    let ultimo_ev = rede.eventos.last().unwrap().clone();
    let ev_del_b = EventoLogDispositivos::criar_delegar(
        ultimo_ev.seq + 1,
        ultimo_ev.hash,
        par_b_pub,
        &payload_delegar("par-b", "PC B", PapelDispositivo::Par, &["admin"], par_b_x),
        atelier_core::db::agora(),
        &rede.par_a,
    )
    .unwrap();
    rede.eventos.push(ev_del_b);
    let est_inicial = reconstruir_estado(&rede.raiz.dono_pub(), &rede.eventos).unwrap();
    let atestado_b = criar_atestado_inicial(
        rede.dono_id.clone(),
        PapelDispositivo::Par,
        vec!["admin".into()],
        est_inicial.cabeca_log,
        agora_secs() - 60,
        &par_b,
        &rede.par_a,
    )
    .unwrap();

    let arm = Arc::new(
        ArmazenamentoLibrarian::abrir(dir.path(), Some(BTreeSet::from([rede.dono_id.clone()])))
            .unwrap(),
    );
    let membro = rede.membro_do_librarian();
    membro.salvar(dir.path()).unwrap();
    arm.dono(&rede.dono_id)
        .unwrap()
        .anexar_eventos_log(&rede.eventos)
        .unwrap();

    let esc = EscalonadorIo::novo(4);
    let srv = ServidorLibrarian::novo(Arc::clone(&arm), esc, Arc::clone(&rede.lib));
    let (tx_desligar, rx_desligar) = watch::channel(false);
    let listener = srv
        .iniciar_locatario(membro, "127.0.0.1:0".parse().unwrap(), rx_desligar)
        .await
        .unwrap();

    // Par A conecta em v1 e executa 4 rotações consecutivas de K_rede (v1 -> v5),
    // entregando log + envelopes ao Librarian.
    let mut chaves_rede = vec![(1u32, rede.k_rede.clone())];
    let mut k_atual = rede.k_rede.clone();
    for v_nova in 2u32..=5 {
        let nova_k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let env_lib = criar_envelope_chave(
            "rede",
            v_nova,
            TipoChave::Rede,
            &rede.lib.x25519_pub(),
            nova_k.as_bytes(),
        )
        .unwrap();
        let mut nv = BTreeMap::new();
        nv.insert("rede".into(), v_nova);
        let ult = rede.eventos.last().unwrap().clone();
        let ev_rot = EventoLogDispositivos::criar_rotacionar(
            ult.seq + 1,
            ult.hash,
            &PayloadRotacionar {
                motivo: Some(format!("rot-{v_nova}")),
                nova_chave_versao: nv,
                envelopes_hashes: vec![env_lib.hash_blake3],
                ..Default::default()
            },
            atelier_core::db::agora(),
            &rede.par_a,
        )
        .unwrap();
        rede.eventos.push(ev_rot.clone());

        let est_cur = reconstruir_estado(&rede.raiz.dono_pub(), &rede.eventos).unwrap();
        let id_a = IdentidadeTransporte {
            k_rede_vigentes: vec![(v_nova - 1, k_atual.clone())],
            chave_privada: rede.par_a.clone(),
            atestado: rede.atestado_a.clone(),
        };
        let val_a = ValidadorPorEstado {
            estado: Arc::new(est_cur),
            dono_id: rede.dono_id.clone(),
        };
        let mut sess_a = conectar_rede(listener.endereco, &id_a, &val_a).await.unwrap();
        let _ = sess_a.anexar_log(vec![ev_rot]).await.unwrap();
        let _ = sess_a.enviar_envelopes(vec![env_lib]).await.unwrap();
        drop(sess_a);

        k_atual = nova_k.clone();
        chaves_rede.push((v_nova, nova_k));
    }

    // Confirma que `membro.json` persistiu todas as 5 versões e não expira após 1 hora!
    let membro_salvo = Membro::carregar(dir.path(), &rede.dono_id).unwrap().unwrap();
    let transp_futuro = membro_salvo
        .para_transporte_em(&rede.lib, agora_secs() + 3600)
        .unwrap();
    assert_eq!(transp_futuro.k_rede_vigentes.len(), 5);
    assert_eq!(transp_futuro.k_rede_vigentes[0].0, 5);
    assert_eq!(transp_futuro.k_rede_vigentes[4].0, 1);

    // 1. Par B (que ficou offline desde v1) ainda autentica no Librarian usando K_rede v1!
    let est_final = reconstruir_estado(&rede.raiz.dono_pub(), &rede.eventos).unwrap();
    let val_b = ValidadorPorEstado {
        estado: Arc::new(est_final),
        dono_id: rede.dono_id.clone(),
    };
    let id_b_v1 = IdentidadeTransporte {
        k_rede_vigentes: vec![(1, chaves_rede[0].1.clone())],
        chave_privada: par_b.clone(),
        atestado: atestado_b.clone(),
    };
    let mut sess_b_v1 = conectar_rede(listener.endereco, &id_b_v1, &val_b)
        .await
        .unwrap();
    sess_b_v1.ping().await.unwrap();
    drop(sess_b_v1);

    // 2. Par B agora autentica em v5 -> Librarian eleva e persiste `min_k_rede_por_dispositivo[B] = 5`!
    let id_b_v5 = IdentidadeTransporte {
        k_rede_vigentes: vec![(5, chaves_rede[4].1.clone())],
        chave_privada: par_b.clone(),
        atestado: atestado_b.clone(),
    };
    let mut sess_b_v5 = conectar_rede(listener.endereco, &id_b_v5, &val_b)
        .await
        .unwrap();
    sess_b_v5.ping().await.unwrap();
    drop(sess_b_v5);

    let membro_pos_v5 = Membro::carregar(dir.path(), &rede.dono_id).unwrap().unwrap();
    assert_eq!(membro_pos_v5.obter_min_k_rede(&par_b_pub), 5);

    // 3. Anti-downgrade: B tentando voltar a usar v1..v4 é RECUSADO com 0 bytes (AutenticacaoRecusada)!
    for (v_ant, k_ant) in &chaves_rede[..4] {
        let id_b_down = IdentidadeTransporte {
            k_rede_vigentes: vec![(*v_ant, k_ant.clone())],
            chave_privada: par_b.clone(),
            atestado: atestado_b.clone(),
        };
        let err = conectar_rede(listener.endereco, &id_b_down, &val_b)
            .await
            .err()
            .expect("downgrade no Librarian deve ser recusado");
        assert!(
            matches!(err, ErroRede::AutenticacaoRecusada(_)),
            "esperado AutenticacaoRecusada no downgrade v{v_ant}, veio: {err:?}"
        );
    }

    // 4. B em v5 continua aceito normalmente!
    let mut sess_b_v5_ok = conectar_rede(listener.endereco, &id_b_v5, &val_b)
        .await
        .unwrap();
    sess_b_v5_ok.ping().await.unwrap();

    let _ = tx_desligar.send(true);
    listener.aguardar().await;
}
