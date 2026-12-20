//! Validação de padding em faixas (*bucketed padding*, §3.4 / achado M1).
//!
//! O padding determinístico em faixas (`16 KiB`, `64 KiB`, `256 KiB`, `1 MiB`, `4 MiB` e
//! múltiplos de `4 MiB` acima disso) é aplicado **pelo cliente dentro do plaintext antes da
//! cifra AEAD** (`VERSAO_FORMATO_PADDED = 2`).
//!
//! O Librarian jamais grava prefixo de comprimento real em claro fora do AEAD e nunca
//! conhece o tamanho exato do conteúdo: o disco e as colunas `tamanho` do SQLite guardam
//! exclusivamente o tamanho do ciphertext já arredondado à faixa.

use atelier_core::rede::{ErroRede, ResRede};

pub use atelier_core::rede::cripto::{
    FAIXAS_PADDING_AEAD as FAIXAS, OVERHEAD_ENVELOPE_AEAD,
    PASSO_FAIXA_GRANDE_AEAD as PASSO_FAIXA_GRANDE, eh_tamanho_faixa_aead,
    eh_tamanho_faixa_aead_u64, tamanho_faixa_aead as tamanho_da_faixa,
    tamanho_faixa_aead_u64 as tamanho_da_faixa_u64,
};

/// Valida que um ciphertext recebido pelo Librarian já foi arredondado pelo cliente para uma
/// das faixas determinísticas de padding AEAD (M1).
pub fn validar_faixa_ciphertext(tamanho: usize) -> ResRede<()> {
    if eh_tamanho_faixa_aead(tamanho) {
        Ok(())
    } else {
        Err(ErroRede::FormatoInvalido(format!(
            "ciphertext de {tamanho} bytes não está em uma faixa válida de padding AEAD"
        )))
    }
}

/// Variante `u64` de [`validar_faixa_ciphertext`] (para arquivos grandes como `aposentados/*.zip`).
pub fn validar_faixa_ciphertext_u64(tamanho: u64) -> ResRede<()> {
    if eh_tamanho_faixa_aead_u64(tamanho) {
        Ok(())
    } else {
        Err(ErroRede::FormatoInvalido(format!(
            "ciphertext de {tamanho} bytes não está em uma faixa válida de padding AEAD"
        )))
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use atelier_core::rede::cripto::{
        ChaveSimetrica, calcular_objeto_tag, cifrar_objeto, decifrar_objeto,
    };
    use atelier_core::rede::{AadObjeto, CabecalhoObjeto, Compressao, VERSAO_FORMATO_PADDED};

    #[test]
    fn faixas_m1_crescem_e_sao_deterministicas() {
        assert_eq!(tamanho_da_faixa(0), 16 * 1024);
        assert_eq!(tamanho_da_faixa(100), 16 * 1024);
        assert_eq!(tamanho_da_faixa(9_000), 16 * 1024);
        assert_eq!(tamanho_da_faixa(20 * 1024), 64 * 1024);
        assert_eq!(tamanho_da_faixa(100 * 1024), 256 * 1024);
        assert_eq!(tamanho_da_faixa(512 * 1024), 1024 * 1024);
        assert_eq!(tamanho_da_faixa(2 * 1024 * 1024), 4 * 1024 * 1024);
        assert_eq!(tamanho_da_faixa(5 * 1024 * 1024), 8 * 1024 * 1024);
        assert_eq!(tamanho_da_faixa_u64(5 * 1024 * 1024), 8 * 1024 * 1024);
    }

    #[test]
    fn valida_faixa_e_rejeita_tamanhos_fora_de_faixa() {
        for f in FAIXAS {
            assert!(validar_faixa_ciphertext(f).is_ok());
            assert!(validar_faixa_ciphertext(f - 1).is_err());
            assert!(validar_faixa_ciphertext(f + 1).is_err());
        }
        assert!(validar_faixa_ciphertext(8 * 1024 * 1024).is_ok());
        assert!(validar_faixa_ciphertext(0).is_err());
        assert!(validar_faixa_ciphertext(500).is_err());
    }

    #[test]
    fn dois_payloads_na_mesma_faixa_produzem_mesmo_ciphertext_sem_prefixo_em_claro() {
        let k = ChaveSimetrica::gerar_aleatoria().unwrap();
        let cab = CabecalhoObjeto {
            versao_formato: VERSAO_FORMATO_PADDED,
            chave_versao: 1,
            key_id: k.key_id(),
            compressao: Compressao::Nenhuma,
            sinal_atencao: false,
            objeto_tag: calcular_objeto_tag(k.as_bytes(), "itens", "u1"),
        };
        let aad1 = AadObjeto {
            escopo_id: "bancada:b1".into(),
            chave_versao: 1,
            tipo_objeto: "chunk".into(),
            id_objeto: "c1".into(),
        };
        let aad2 = AadObjeto {
            id_objeto: "c2".into(),
            ..aad1.clone()
        };
        let p1 = vec![0x11u8; 100];
        let p2 = vec![0x22u8; 9_000];
        let ct1 = cifrar_objeto(k.as_bytes(), &cab, &aad1, &p1).unwrap();
        let ct2 = cifrar_objeto(k.as_bytes(), &cab, &aad2, &p2).unwrap();

        assert_eq!(ct1.len(), 16 * 1024);
        assert_eq!(ct2.len(), 16 * 1024);
        assert!(validar_faixa_ciphertext(ct1.len()).is_ok());
        assert!(validar_faixa_ciphertext(ct2.len()).is_ok());
        assert_ne!(&ct1[..8], &(100u64).to_le_bytes());
        assert_ne!(&ct2[..8], &(9_000u64).to_le_bytes());
        assert_eq!(decifrar_objeto(k.as_bytes(), &aad1, &ct1, 32 * 1024).unwrap().1, p1);
        assert_eq!(decifrar_objeto(k.as_bytes(), &aad2, &ct2, 32 * 1024).unwrap().1, p2);
    }
}
