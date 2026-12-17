/// O que se anota. Versão e máquina são do processo e entram na hora de gravar.
#[derive(Debug, Clone, PartialEq)]
pub struct Evento {
    /// quando começou, em milissegundos desde 1970 (UTC)
    pub quando: i64,
    pub etapa: String,
    /// quanto levou (vazio nas amostras)
    pub duracao_ms: Option<f64>,
    /// o número de uma amostra: MB, % ou contagem
    pub valor: Option<f64>,
    pub detalhe: Option<String>,
}

impl Evento {
    /// Uma etapa que terminou em `fim` e levou `ms`.
    pub fn duracao(fim: i64, etapa: &str, ms: f64, detalhe: Option<String>) -> Self {
        Evento { quando: fim - ms as i64, etapa: etapa.into(), duracao_ms: Some(ms), valor: None, detalhe }
    }

    pub fn valor(quando: i64, etapa: &str, valor: f64) -> Self {
        Evento { quando, etapa: etapa.into(), duracao_ms: None, valor: Some(valor), detalhe: None }
    }
}
