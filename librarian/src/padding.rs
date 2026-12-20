//! Padding em faixas (*bucketed padding*, §3.4): reduz o vazamento de tamanho em repouso.
//!
//! O Librarian guarda cada blob cifrado dentro de uma "faixa" de tamanho crescente
//! (256 B, 512 B, 1 KiB … 64 KiB e, acima disso, múltiplos de 64 KiB). Quem olha o disco
//! só enxerga a faixa, nunca o tamanho exato do objeto.
//!
//! Formato do blob com padding: `comprimento_real (u64 LE) || dados || zeros`, com o total
//! exatamente igual ao tamanho da faixa.

use atelier_core::rede::{ErroRede, ResRede};

/// Bytes do prefixo que guarda o comprimento real.
const PREFIXO: usize = 8;

/// Faixas fixas de tamanho (em bytes); acima da última, múltiplos de [`PASSO_FAIXA_GRANDE`].
pub const FAIXAS: [usize; 9] = [
    256,
    512,
    1024,
    2 * 1024,
    4 * 1024,
    8 * 1024,
    16 * 1024,
    32 * 1024,
    64 * 1024,
];

/// Passo das faixas acima de 64 KiB.
pub const PASSO_FAIXA_GRANDE: usize = 64 * 1024;

/// Teto de segurança para um blob com padding (evita alocação absurda ao remover o padding).
pub const LIMITE_BLOB_PADDING: usize = 1024 * 1024 * 1024;

/// Tamanho total (com o prefixo de 8 bytes) da faixa que comporta `tamanho_real` bytes de dados.
pub fn tamanho_da_faixa(tamanho_real: usize) -> usize {
    let precisa = tamanho_real.saturating_add(PREFIXO);
    for faixa in FAIXAS {
        if precisa <= faixa {
            return faixa;
        }
    }
    precisa.div_ceil(PASSO_FAIXA_GRANDE).saturating_mul(PASSO_FAIXA_GRANDE)
}

/// Variante `u64` de [`tamanho_da_faixa`] (segura para arquivos grandes como `aposentados/*.zip`
/// mesmo em arquiteturas de 32 bits).
pub fn tamanho_da_faixa_u64(tamanho_real: u64) -> u64 {
    let precisa = tamanho_real.saturating_add(PREFIXO as u64);
    for faixa in FAIXAS {
        let f = faixa as u64;
        if precisa <= f {
            return f;
        }
    }
    let passo = PASSO_FAIXA_GRANDE as u64;
    precisa.div_ceil(passo).saturating_mul(passo)
}

/// Aplica o padding determinístico: o resultado tem sempre o tamanho de uma faixa.
pub fn aplicar_padding_faixa(dados: &[u8]) -> Vec<u8> {
    let total = tamanho_da_faixa(dados.len());
    let mut saida = Vec::with_capacity(total);
    saida.extend_from_slice(&(dados.len() as u64).to_le_bytes());
    saida.extend_from_slice(dados);
    saida.resize(total, 0);
    saida
}

/// Remove o padding aplicado por [`aplicar_padding_faixa`], validando faixa, comprimento e zeros.
pub fn remover_padding_faixa(blob: &[u8]) -> ResRede<Vec<u8>> {
    if blob.len() < PREFIXO || blob.len() > LIMITE_BLOB_PADDING {
        return Err(ErroRede::FormatoInvalido(format!(
            "blob com padding de tamanho inválido: {} bytes",
            blob.len()
        )));
    }
    let cab = blob
        .get(..PREFIXO)
        .ok_or_else(|| ErroRede::FormatoInvalido("blob com padding menor que o prefixo".into()))?;
    let mut prefixo = [0u8; PREFIXO];
    prefixo.copy_from_slice(cab);
    let real = usize::try_from(u64::from_le_bytes(prefixo))
        .map_err(|_| ErroRede::FormatoInvalido("comprimento real do blob não cabe em usize".into()))?;
    let disponivel = blob
        .len()
        .checked_sub(PREFIXO)
        .ok_or_else(|| ErroRede::FormatoInvalido("blob com padding inválido".into()))?;
    if real > disponivel {
        return Err(ErroRede::FormatoInvalido(
            "comprimento real maior que o blob com padding".into(),
        ));
    }
    if tamanho_da_faixa(real) != blob.len() {
        return Err(ErroRede::FormatoInvalido(
            "tamanho do blob não corresponde a uma faixa válida".into(),
        ));
    }
    let fim = PREFIXO
        .checked_add(real)
        .ok_or_else(|| ErroRede::FormatoInvalido("overflow no comprimento do blob com padding".into()))?;
    let cauda = blob
        .get(fim..)
        .ok_or_else(|| ErroRede::FormatoInvalido("faixa de padding fora dos limites".into()))?;
    if cauda.iter().any(|&b| b != 0) {
        return Err(ErroRede::FormatoInvalido(
            "bytes de padding não são zero (blob adulterado)".into(),
        ));
    }
    let conteudo = blob
        .get(PREFIXO..fim)
        .ok_or_else(|| ErroRede::FormatoInvalido("conteúdo fora dos limites".into()))?;
    Ok(conteudo.to_vec())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn faixas_crescem_e_sao_deterministicas() {
        assert_eq!(tamanho_da_faixa(0), 256);
        assert_eq!(tamanho_da_faixa(248), 256);
        assert_eq!(tamanho_da_faixa(249), 512);
        assert_eq!(tamanho_da_faixa(1016), 1024);
        assert_eq!(tamanho_da_faixa(1017), 2048);
        assert_eq!(tamanho_da_faixa(64 * 1024 - 8), 64 * 1024);
        assert_eq!(tamanho_da_faixa(64 * 1024 - 7), 128 * 1024);
        assert_eq!(tamanho_da_faixa(300 * 1024), 320 * 1024);
    }

    #[test]
    fn ida_e_volta_preserva_os_bytes() {
        for n in [0usize, 1, 100, 248, 249, 5000, 70_000, 200_000] {
            let dados: Vec<u8> = (0..n).map(|i| (i % 251) as u8 | 1).collect();
            let padded = aplicar_padding_faixa(&dados);
            assert_eq!(padded.len(), tamanho_da_faixa(n));
            assert_eq!(remover_padding_faixa(&padded).unwrap(), dados);
        }
    }

    #[test]
    fn tamanhos_proximos_caem_na_mesma_faixa() {
        assert_eq!(aplicar_padding_faixa(&[1u8; 300]).len(), aplicar_padding_faixa(&[1u8; 500]).len());
    }

    #[test]
    fn rejeita_blob_adulterado() {
        let mut padded = aplicar_padding_faixa(&[7u8; 40]);
        let ultimo = padded.len() - 1;
        padded[ultimo] = 9;
        assert!(remover_padding_faixa(&padded).is_err());

        let mut faixa_errada = aplicar_padding_faixa(&[7u8; 40]);
        faixa_errada.truncate(200);
        assert!(remover_padding_faixa(&faixa_errada).is_err());

        let mut comprimento_mentiroso = aplicar_padding_faixa(&[7u8; 40]);
        comprimento_mentiroso[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(remover_padding_faixa(&comprimento_mentiroso).is_err());
        assert!(remover_padding_faixa(&[1, 2, 3]).is_err());
    }
}
