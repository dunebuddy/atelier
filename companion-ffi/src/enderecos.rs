use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use atelier_rede_protocolo::rede::transporte::classificar_ip_privado;

use crate::{ErroCompanionFfi, RotaConexaoFfi};

const MAX_ENDERECOS: usize = 32;
const TIMEOUT_DNS: Duration = Duration::from_secs(2);

#[derive(PartialEq, Eq)]
pub(crate) struct Endereco {
    host: String,
    porta: u16,
}

impl Endereco {
    pub(crate) fn interpretar(texto: &str) -> Result<Self, ErroCompanionFfi> {
        let texto = texto.trim();
        if let Ok(addr) = texto.parse::<SocketAddr>()
            && addr.port() != 0
        {
            // Preserva o identificador de zona de um IPv6 fornecido pelo sistema.
            let (host, _) = texto
                .rsplit_once(':')
                .ok_or(ErroCompanionFfi::EnderecoInvalido)?;
            return Ok(Self {
                host: host.trim_matches(['[', ']']).to_lowercase(),
                porta: addr.port(),
            });
        }
        let (host, porta) = texto
            .rsplit_once(':')
            .ok_or(ErroCompanionFfi::EnderecoInvalido)?;
        let porta = porta
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or(ErroCompanionFfi::EnderecoInvalido)?;
        if host.len() > 253
            || (host.contains('.') && host.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
            || !host.split('.').all(|parte| {
                !parte.is_empty()
                    && parte.len() <= 63
                    && !parte.starts_with('-')
                    && !parte.ends_with('-')
                    && parte
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err(ErroCompanionFfi::EnderecoInvalido);
        }
        Ok(Self {
            host: host.to_ascii_lowercase(),
            porta,
        })
    }

    pub(crate) fn texto(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.porta)
        } else {
            format!("{}:{}", self.host, self.porta)
        }
    }

    fn preferencia(&self) -> RotaConexaoFfi {
        match self.host.parse::<IpAddr>() {
            Ok(ip) => rota(ip),
            Err(_) if self.host.ends_with(".local") => RotaConexaoFfi::Lan,
            Err(_) if self.host.ends_with(".ts.net") => RotaConexaoFfi::Tailscale,
            Err(_) => RotaConexaoFfi::Outra,
        }
    }

    pub(crate) async fn resolver(&self) -> Vec<SocketAddr> {
        if let Ok(addr) = self.texto().parse() {
            return vec![addr];
        }
        let Ok(Ok(ips)) = tokio::time::timeout(
            TIMEOUT_DNS,
            tokio::net::lookup_host((self.host.as_str(), self.porta)),
        )
        .await
        else {
            return Vec::new();
        };
        let mut ips: Vec<_> = ips.take(MAX_ENDERECOS).collect();
        ips.sort_by_key(|addr| rota(addr.ip()));
        ips
    }
}

pub(crate) fn ordenar(textos: &[String]) -> Result<Vec<Endereco>, ErroCompanionFfi> {
    if textos.is_empty() || textos.len() > MAX_ENDERECOS {
        return Err(ErroCompanionFfi::EnderecoInvalido);
    }
    let mut lista = Vec::new();
    for texto in textos {
        let endereco = Endereco::interpretar(texto)?;
        if !lista.contains(&endereco) {
            lista.push(endereco);
        }
    }
    lista.sort_by_key(Endereco::preferencia);
    Ok(lista)
}

pub(crate) fn rota(ip: IpAddr) -> RotaConexaoFfi {
    match classificar_ip_privado(ip) {
        Some("lan") => RotaConexaoFfi::Lan,
        Some("tailscale" | "cgnat") => RotaConexaoFfi::Tailscale,
        _ if ip.is_loopback()
            || matches!(ip, IpAddr::V4(v4) if v4.is_link_local())
            || matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()) =>
        {
            RotaConexaoFfi::Lan
        }
        _ => RotaConexaoFfi::Outra,
    }
}
