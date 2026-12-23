use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use atelier_rede_protocolo::rede::transporte::classificar_ip_privado;

use crate::{ErroCompanionFfi, RotaConexaoFfi};

const MAX_ENDERECOS: usize = 32;
const PORTA_PADRAO: u16 = atelier_rede_protocolo::rede::PORTA_PADRAO;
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

    /// Aceita o que o Paulo digita: `host` (porta padrão 7478), `host:porta`, IPv4, IPv6 (`::1`, `[::1]`,
    /// `[::1]:7478`) e nomes DNS/mDNS/Tailscale.
    pub(crate) fn interpretar_host(texto: &str) -> Result<Self, ErroCompanionFfi> {
        let texto = texto.trim();
        if texto.is_empty() || texto.len() > 300 || texto.chars().any(char::is_whitespace) {
            return Err(ErroCompanionFfi::EnderecoInvalido);
        }
        if let Ok(addr) = texto.parse::<SocketAddr>() {
            return Self::interpretar(&addr_texto(addr));
        }
        if let Ok(ip) = texto.parse::<IpAddr>() {
            return Self::interpretar(&addr_texto(SocketAddr::new(ip, PORTA_PADRAO)));
        }
        if let Some(interno) = texto.strip_prefix('[').and_then(|t| t.strip_suffix(']'))
            && let Ok(ip) = interno.parse::<IpAddr>()
        {
            return Self::interpretar(&addr_texto(SocketAddr::new(ip, PORTA_PADRAO)));
        }
        if texto.matches(':').count() == 1 {
            return Self::interpretar(texto);
        }
        if texto.contains(':') || texto.contains('/') || texto.contains('@') {
            return Err(ErroCompanionFfi::EnderecoInvalido);
        }
        Self::interpretar(&format!("{texto}:{PORTA_PADRAO}"))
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

fn addr_texto(addr: SocketAddr) -> String {
    addr.to_string()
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

#[cfg(test)]
mod testes_host {
    use super::*;

    fn texto(entrada: &str) -> String {
        Endereco::interpretar_host(entrada).unwrap().texto()
    }

    #[test]
    fn interpreta_host_com_e_sem_porta_ipv4_ipv6_e_dns() {
        assert_eq!(texto("192.168.0.10"), "192.168.0.10:7478");
        assert_eq!(texto("192.168.0.10:9000"), "192.168.0.10:9000");
        assert_eq!(texto("::1"), "[::1]:7478");
        assert_eq!(texto("[::1]"), "[::1]:7478");
        assert_eq!(texto("[::1]:7478"), "[::1]:7478");
        assert_eq!(texto("[fe80::1]:8000"), "[fe80::1]:8000");
        assert_eq!(texto("pc-do-paulo"), "pc-do-paulo:7478");
        assert_eq!(texto("PC-Do-Paulo.local"), "pc-do-paulo.local:7478");
        assert_eq!(texto("pc.tailnet-1234.ts.net:7480"), "pc.tailnet-1234.ts.net:7480");
        assert_eq!(texto("  localhost:1234  "), "localhost:1234");
    }

    #[test]
    fn recusa_entradas_malformadas() {
        for ruim in ["", "   ", "a b", "http://pc", "user@pc", "pc:0", "pc:99999", "-pc", "pc..local", "a:b:c"] {
            assert_eq!(
                Endereco::interpretar_host(ruim).err(),
                Some(ErroCompanionFfi::EnderecoInvalido),
                "{ruim:?} deveria ser recusado"
            );
        }
    }
}
