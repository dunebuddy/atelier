//! `atelier-librarian`: daemon headless do Librarian.
//!
//! Subcomandos: `servir` (padrão), `parear`, `identidade`, `saude`, `versao`, `ajuda`.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use atelier_core::rede::pareamento::{
    ConfirmacaoSas, PayloadQrPareamento, parear_cliente_por_codigo_com_confirmacao,
    parear_cliente_por_qr_com_confirmacao,
};
use atelier_core::rede::{ErroRede, ResRede};
use atelier_librarian::armazenamento::ArmazenamentoLibrarian;
use atelier_librarian::config::ConfigLibrarian;
use atelier_librarian::daemon;
use atelier_librarian::identidade::{IdentidadeLibrarian, Membro};
use atelier_librarian::registrar;

const AJUDA: &str = "atelier-librarian — peer headless Zero-Knowledge do atelier

USO:
  atelier-librarian [servir]                      sobe o daemon (padrão)
  atelier-librarian parear --endereco IP:PORTA --codigo XXX-XXX-XXX
  atelier-librarian parear --endereco IP:PORTA --qr '<json do QR>'
  atelier-librarian identidade                    mostra a identidade pública do dispositivo
  atelier-librarian saude                         healthcheck (exit 0 = saudável)
  atelier-librarian versao

VARIÁVEIS: ATELIER_LIBRARIAN_DADOS, _PORTA, _BIND, _CONFIG, _SLOTS, _NOME, _DONOS, _COTA_BYTES
";

fn valor_de<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let comando = args.first().map(String::as_str).unwrap_or("servir");
    let resultado = match comando {
        "servir" => servir(),
        "parear" => parear(args.get(1..).unwrap_or(&[])),
        "identidade" => identidade(),
        "saude" => saude(),
        "versao" | "--version" | "-V" => {
            println!("atelier-librarian {}", atelier_librarian::VERSAO);
            Ok(())
        }
        "ajuda" | "--help" | "-h" => {
            print!("{AJUDA}");
            Ok(())
        }
        outro => Err(ErroRede::Invalido(format!("subcomando desconhecido: '{outro}'\n\n{AJUDA}"))),
    };
    match resultado {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            registrar("erro", &e.to_string());
            ExitCode::FAILURE
        }
    }
}

fn runtime() -> ResRede<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| ErroRede::Io(format!("runtime: {e}")))
}

fn servir() -> ResRede<()> {
    let config = ConfigLibrarian::carregar()?;
    runtime()?.block_on(daemon::executar(config))
}

fn saude() -> ResRede<()> {
    let config = ConfigLibrarian::carregar()?;
    daemon::saude(&config.dados)
}

fn identidade() -> ResRede<()> {
    let config = ConfigLibrarian::carregar()?;
    config.preparar_dados()?;
    let id = IdentidadeLibrarian::carregar_ou_criar(&config.dados, &config.nome)?;
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    println!("device_id:   {}", id.device_id());
    println!("device_pub:  {}", hex(&id.device_pub()));
    println!("x25519_pub:  {}", hex(&id.x25519_pub()));
    println!("papel:       librarian (sem capacidade admin)");
    Ok(())
}

fn parear(args: &[String]) -> ResRede<()> {
    let config = ConfigLibrarian::carregar()?;
    config.preparar_dados()?;
    let endereco: SocketAddr = valor_de(args, "--endereco")
        .ok_or_else(|| ErroRede::Invalido("faltou --endereco IP:PORTA".into()))?
        .parse()
        .map_err(|_| ErroRede::Invalido("--endereco inválido (use IP:PORTA)".into()))?;
    let identidade = IdentidadeLibrarian::carregar_ou_criar(&config.dados, &config.nome)?;
    let solicitacao = identidade.solicitacao_delegacao();
    println!("Pareando como Librarian '{}' ({})…", identidade.nome(), identidade.device_id());

    let dados = config.dados.clone();
    let cfg_validacao = config.clone();
    let existentes = Membro::listar(&dados);
    let validar_e_salvar = move |pacote| {
        let identidade = IdentidadeLibrarian::carregar_ou_criar(&dados, &cfg_validacao.nome);
        let cfg = cfg_validacao;
        let existentes = existentes;
        async move {
            let identidade = identidade?;
            if !cfg.dono_permitido(&pacote_dono(&pacote)) {
                return Err(ErroRede::NaoAutorizado("dono fora da lista de donos permitidos".into()));
            }
            if !cfg.multiusuario && existentes.iter().any(|d| *d != pacote_dono(&pacote)) {
                return Err(ErroRede::NaoAutorizado(
                    "este Librarian já serve outro dono (ative ATELIER_LIBRARIAN_DONOS para multiusuário)".into(),
                ));
            }
            let permitidos = cfg
                .multiusuario
                .then(|| cfg.donos.iter().map(|d| d.id.clone()).collect());
            let armazenamento =
                ArmazenamentoLibrarian::abrir_com_cota(&cfg.dados, permitidos, cfg.cota_bytes_por_dono)?;
            let membro = identidade.aceitar_boas_vindas(&pacote, Some(&armazenamento))?;
            membro.salvar(&cfg.dados)?;
            armazenamento.fechar();
            Ok(membro)
        }
    };

    let rt = runtime()?;
    let membro = rt.block_on(async {
        let timeout = Duration::from_secs(10);
        if let Some(codigo) = valor_de(args, "--codigo") {
            let (tx_sas, rx_sas) = tokio::sync::oneshot::channel::<String>();
            let (tx_ok, rx_ok) = tokio::sync::oneshot::channel::<bool>();
            tokio::spawn(async move {
                if let Ok(sas) = rx_sas.await {
                    println!("\nCódigo de conferência (SAS): {sas}");
                    println!("Confira que é o MESMO na tela do computador confiável. Confirmar? [s/N]");
                    let resposta = tokio::task::spawn_blocking(|| {
                        let mut linha = String::new();
                        let _ = std::io::stdin().read_line(&mut linha);
                        linha
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx_ok.send(matches!(resposta.trim().to_lowercase().as_str(), "s" | "sim" | "y" | "yes"));
                }
            });
            let (membro, _sas) = parear_cliente_por_codigo_com_confirmacao(
                endereco,
                codigo,
                solicitacao,
                ConfirmacaoSas { tx_sas, rx_confirmacao: rx_ok },
                timeout,
                validar_e_salvar,
            )
            .await?;
            Ok::<Membro, ErroRede>(membro)
        } else if let Some(json) = valor_de(args, "--qr") {
            let payload = PayloadQrPareamento::from_json(json)?;
            let (membro, _) =
                parear_cliente_por_qr_com_confirmacao(endereco, &payload, solicitacao, timeout, validar_e_salvar).await?;
            Ok(membro)
        } else {
            Err(ErroRede::Invalido("informe --codigo ou --qr".into()))
        }
    })?;
    println!("\nPareado com a rede do dono {}.", membro.dono_id);
    println!("O daemon detecta o pareamento sozinho em alguns segundos (ou reinicie o container).");
    Ok(())
}

fn pacote_dono(p: &atelier_core::rede::pareamento::PacoteBoasVindas) -> String {
    p.dono_id.clone()
}
