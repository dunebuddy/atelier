//! Ditado de streaming no núcleo: o Nemotron 3.5 ASR Streaming (NVIDIA) rodando no onnxruntime nativo, com todas as
//! threads do processador. A tela do app no Linux (WebKitGTK) não tem placa de vídeo (WebGPU) nem threads, e lá o
//! modelo no WebView leva ~13 s por segundo de fala; aqui ele acompanha. É a mesma conta do `src/nemotron.ts` (mel do
//! NeMo, encoder com cache, RNNT guloso), que segue o onnxruntime-genai; os números vêm do `genai_config.json`.
//!
//! Os arquivos ficam em `<dados locais>/atelier/ditado/<repo>/`, baixados por aqui mesmo (curl, como os adaptadores
//! da conversa), e o onnxruntime oficial (a biblioteca, ~35 MB) em `<...>/ditado/onnxruntime/`, carregado na hora. A
//! tela manda o áudio aos pedaços pela API (`/api/ditado/...`) e recebe o texto até ali.
//!
//! Há dois motores: este (Nemotron, só processador) e o `voz.rs` (transcribe.cpp, na placa de vídeo), usado pelos
//! modelos do catálogo que dizem o `arquivo` (.gguf).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use ort::session::Session;
use ort::value::Tensor;
use serde::Deserialize;

use crate::voz;

pub const REPO_NEMOTRON: &str = "onnx-community/nemotron-3.5-asr-streaming-0.6b-onnx-int4";
pub const ARQUIVOS: [&str; 8] = [
    "genai_config.json", "vocab.txt",
    "encoder.onnx", "encoder.onnx.data", "decoder.onnx", "decoder.onnx.data", "joint.onnx", "joint.onnx.data",
];

/// Idioma → lang_id do prompt (a tabela do model-asr.py do onnxruntime-genai); "auto" detecta sozinho.
pub fn lang_id(idioma: &str) -> i64 {
    match idioma {
        "pt-BR" => 12, "pt-PT" => 13, "en-US" => 0, "en-GB" => 1, "es-ES" => 2, "es-US" => 3,
        "fr-FR" => 8, "de-DE" => 9, "it-IT" => 15, _ => 101,
    }
}

#[derive(Deserialize, Clone)]
pub struct Config {
    pub num_mels: usize,
    pub fft_size: usize,
    pub hop_length: usize,
    pub win_length: usize,
    pub preemph: f32,
    pub log_eps: f32,
    pub left_context: usize,
    pub conv_context: usize,
    pub pre_encode_cache_size: usize,
    pub sample_rate: usize,
    pub chunk_samples: usize,
    pub blank_id: usize,
    pub max_symbols_per_step: usize,
    pub encoder: Camadas,
    pub decoder: Camadas,
}

#[derive(Deserialize, Clone)]
pub struct Camadas {
    pub hidden_size: usize,
    pub num_hidden_layers: usize,
}

// ---------- mel (NeMo: Slaney, pré-ênfase, Hann simétrico, log) ----------

fn hz_para_mel(hz: f64) -> f64 {
    if hz < 1000.0 { hz / (200.0 / 3.0) } else { 15.0 + (hz / 1000.0).ln() / 0.068_751_777_420_949_12 }
}
fn mel_para_hz(mel: f64) -> f64 {
    if mel < 15.0 { mel * (200.0 / 3.0) } else { 1000.0 * ((mel - 15.0) * 0.068_751_777_420_949_12).exp() }
}

fn banco_mel(n_mels: usize, n_fft: usize, sr: usize) -> Vec<Vec<f32>> {
    let bins = n_fft / 2 + 1;
    let (baixo, alto) = (hz_para_mel(0.0), hz_para_mel(sr as f64 / 2.0));
    let f: Vec<f64> = (0..n_mels + 2).map(|i| mel_para_hz(baixo + (alto - baixo) * i as f64 / (n_mels + 1) as f64)).collect();
    let freqs: Vec<f64> = (0..bins).map(|k| k as f64 * sr as f64 / n_fft as f64).collect();
    (0..n_mels)
        .map(|m| {
            let enorm = 2.0 / (f[m + 2] - f[m] + 1e-10);
            (0..bins)
                .map(|k| {
                    let sobe = (freqs[k] - f[m]) / (f[m + 1] - f[m] + 1e-10);
                    let desce = (f[m + 2] - freqs[k]) / (f[m + 2] - f[m + 1] + 1e-10);
                    (sobe.min(desce).max(0.0) * enorm) as f32
                })
                .collect()
        })
        .collect()
}

/// FFT real de tamanho potência de 2 (radix-2, no lugar); devolve a potência |X|² dos bins 0..n/2.
fn potencia(re: &mut [f64], im: &mut [f64], saida: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut tam = 2;
    while tam <= n {
        let ang = -2.0 * std::f64::consts::PI / tam as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(tam) {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..tam / 2 {
                let (a, b) = (i + k, i + k + tam / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let nc = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nc;
            }
        }
        tam <<= 1;
    }
    for k in 0..=n / 2 {
        saida[k] = (re[k] * re[k] + im[k] * im[k]) as f32;
    }
}

/// O mel em streaming: guarda o fim do pedaço anterior (meia FFT) e a última amostra da pré-ênfase.
struct MelStreaming {
    c: Config,
    filtros: Vec<Vec<f32>>,
    janela: Vec<f64>,
    sobra: Vec<f32>,
    ultima: f32,
}

impl MelStreaming {
    fn new(c: &Config) -> Self {
        let janela = (0..c.win_length).map(|n| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (c.win_length - 1) as f64).cos()).collect();
        MelStreaming { filtros: banco_mel(c.num_mels, c.fft_size, c.sample_rate), janela, sobra: vec![0.0; c.fft_size / 2], ultima: 0.0, c: c.clone() }
    }

    /// Devolve [quadros][mels] (tempo primeiro).
    fn processar(&mut self, audio: &[f32]) -> Vec<Vec<f32>> {
        let c = &self.c;
        let mut pre = Vec::with_capacity(audio.len());
        for i in 0..audio.len() {
            let antes = if i > 0 { audio[i - 1] } else { self.ultima };
            pre.push(audio[i] - c.preemph * antes);
        }
        if let Some(&u) = audio.last() {
            self.ultima = u;
        }
        let meia = c.fft_size / 2;
        let desloc = (c.fft_size - c.win_length) / 2;
        let tam = (meia + pre.len() + desloc).max(desloc + c.win_length);
        let mut pad = vec![0f32; tam];
        pad[..meia].copy_from_slice(&self.sobra);
        pad[meia..meia + pre.len()].copy_from_slice(&pre);
        // a sobra para o próximo pedaço: as últimas meia-FFT amostras (pré-enfatizadas)
        let mut junto = self.sobra.clone();
        junto.extend_from_slice(&pre);
        self.sobra = junto[junto.len() - meia..].to_vec();

        let quadros = (pad.len() - desloc - c.win_length) / c.hop_length + 1;
        let (mut re, mut im) = (vec![0f64; c.fft_size], vec![0f64; c.fft_size]);
        let mut pot = vec![0f32; c.fft_size / 2 + 1];
        let mut saida = Vec::with_capacity(quadros);
        for t in 0..quadros {
            let ini = t * c.hop_length + desloc;
            re.fill(0.0);
            im.fill(0.0);
            for n in 0..c.win_length {
                re[n] = pad[ini + n] as f64 * self.janela[n];
            }
            potencia(&mut re, &mut im, &mut pot);
            let q = self.filtros.iter().map(|f| {
                let v: f32 = f.iter().zip(&pot).map(|(a, b)| a * b).sum();
                (v + c.log_eps).ln()
            }).collect();
            saida.push(q);
        }
        saida
    }
}

// ---------- o modelo ----------

fn erro(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct Nemotron {
    _env: ort::environment::Environment,
    c: Config,
    vocab: Vec<String>,
    enc: Session,
    dec: Session,
    joint: Session,
    entradas_enc: Vec<String>,
    pub lang_id: i64,
    mel: MelStreaming,
    cache_mel: Vec<Vec<f32>>,
    resto: Vec<f32>,
    cache_canal: Vec<f32>,
    cache_tempo: Vec<f32>,
    cache_len: i64,
    h: Vec<f32>,
    cel: Vec<f32>,
    ultimo_token: usize,
    /// a saída do decoder para (ultimo_token, h, cel): só muda quando sai uma letra nova
    dec_pronto: Option<(Vec<f32>, Vec<f32>, Vec<f32>)>,
    tokens: Vec<usize>,
}

/// Threads do onnxruntime: os núcleos físicos (as lógicas a mais quase não ajudam), deixando um para a tela.
pub(crate) fn threads() -> usize {
    if let Some(n) = std::env::var("ATELIER_DITADO_THREADS").ok().and_then(|v| v.parse().ok()) {
        return n;
    }
    let logicas = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    (logicas / 2).clamp(1, 8).max(if logicas > 1 { 2 } else { 1 })
}

impl Nemotron {
    pub fn abrir(pasta: &Path, idioma: &str) -> Result<Self, String> {
        let texto = |n: &str| std::fs::read_to_string(pasta.join(n)).map_err(|e| format!("{n}: {e}"));
        let cfg: serde_json::Value = serde_json::from_str(&texto("genai_config.json")?).map_err(erro)?;
        let c: Config = serde_json::from_value(cfg["model"].clone()).map_err(erro)?;
        let vocab = texto("vocab.txt")?.lines().map(String::from).collect();
        let env = ambiente()?;
        let sessao = |nome: &str, n: usize| -> Result<Session, String> {
            Session::builder(&env)
                .map_err(erro)?
                .with_intra_threads(n)
                .map_err(erro)?
                .commit_from_file(pasta.join(format!("{nome}.onnx")))
                .map_err(|e| format!("{nome}: {e}"))
        };
        // o encoder é o pesado (as threads todas); decoder e joint rodam um passo por letra, pequenos
        let enc = sessao("encoder", threads())?;
        let dec = sessao("decoder", 1)?;
        let joint = sessao("joint", 1)?;
        let entradas_enc = enc.inputs().iter().map(|o| o.name().to_string()).collect();
        let mut n = Nemotron {
            _env: env,
            mel: MelStreaming::new(&c),
            c,
            vocab,
            enc,
            dec,
            joint,
            entradas_enc,
            lang_id: lang_id(idioma),
            cache_mel: vec![],
            resto: vec![],
            cache_canal: vec![],
            cache_tempo: vec![],
            cache_len: 0,
            h: vec![],
            cel: vec![],
            ultimo_token: 0,
            dec_pronto: None,
            tokens: vec![],
        };
        n.recomecar();
        Ok(n)
    }

    /// Zera tudo para um ditado novo.
    pub fn recomecar(&mut self) {
        let c = &self.c;
        let (camadas, dim) = (c.encoder.num_hidden_layers, c.encoder.hidden_size);
        self.cache_canal = vec![0.0; camadas * c.left_context * dim];
        self.cache_tempo = vec![0.0; camadas * dim * c.conv_context];
        self.cache_len = 0;
        let (lc, ld) = (c.decoder.num_hidden_layers, c.decoder.hidden_size);
        self.h = vec![0.0; lc * ld];
        self.cel = vec![0.0; lc * ld];
        self.ultimo_token = c.blank_id;
        self.dec_pronto = None;
        self.tokens.clear();
        self.mel = MelStreaming::new(c);
        self.cache_mel = vec![vec![0.0; c.num_mels]; c.pre_encode_cache_size];
        self.resto.clear();
    }

    /// Recebe mais áudio (16 kHz, mono); processa os pedaços inteiros que fecharem. Devolve o texto novo.
    pub fn aceitar(&mut self, audio: &[f32]) -> Result<String, String> {
        self.resto.extend_from_slice(audio);
        let n = self.c.chunk_samples;
        let mut novo = String::new();
        let mut i = 0;
        while i + n <= self.resto.len() {
            let pedaco = self.resto[i..i + n].to_vec();
            novo += &self.pedaco(&pedaco)?;
            i += n;
        }
        self.resto.drain(..i);
        Ok(novo)
    }

    /// Fim do ditado: o que sobrou vira um último pedaço (completado com silêncio), mais um de silêncio (o encoder
    /// olha um pouco à frente, e a última palavra só sai com ele).
    pub fn fechar(&mut self) -> Result<String, String> {
        let n = self.c.chunk_samples;
        let mut novo = String::new();
        if !self.resto.is_empty() {
            let mut p = std::mem::take(&mut self.resto);
            p.resize(n, 0.0);
            novo += &self.pedaco(&p)?;
        }
        novo += &self.pedaco(&vec![0.0; n])?;
        Ok(novo)
    }

    /// O texto inteiro até agora.
    pub fn texto(&self) -> String {
        self.decodificar(&self.tokens).trim().to_string()
    }

    fn decodificar(&self, ids: &[usize]) -> String {
        let s: String = ids
            .iter()
            .filter_map(|&t| self.vocab.get(t))
            .filter(|p| !(p.starts_with('<') && p.ends_with('>')))
            .map(|p| p.as_str())
            .collect();
        let s = s.replace('▁', " ");
        let mut saida = String::with_capacity(s.len());
        for ch in s.chars() {
            if ch == ' ' && saida.ends_with(' ') {
                continue;
            }
            saida.push(ch);
        }
        saida
    }

    fn pedaco(&mut self, audio: &[f32]) -> Result<String, String> {
        let nm = self.c.num_mels;
        let quadros = self.mel.processar(audio);
        let mut todos = std::mem::take(&mut self.cache_mel);
        todos.extend(quadros);
        // o cache do pré-encoder: os últimos quadros de mel deste pedaço
        self.cache_mel = todos[todos.len() - self.c.pre_encode_cache_size..].to_vec();
        let t = todos.len();
        let mel: Vec<f32> = todos.into_iter().flatten().collect();

        let (camadas, dim) = (self.c.encoder.num_hidden_layers, self.c.encoder.hidden_size);
        let mut entradas: Vec<(std::borrow::Cow<str>, ort::session::SessionInputValue)> = vec![];
        let mut por = |nome: &'static str, v: ort::session::SessionInputValue<'static>| {
            if self.entradas_enc.iter().any(|x| x == nome) {
                entradas.push((nome.into(), v));
            }
        };
        por("audio_signal", Tensor::from_array(([1usize, t, nm], mel)).map_err(erro)?.into());
        por("length", Tensor::from_array(([1usize], vec![t as i64])).map_err(erro)?.into());
        por("cache_last_channel", Tensor::from_array(([1usize, camadas, self.c.left_context, dim], self.cache_canal.clone())).map_err(erro)?.into());
        por("cache_last_time", Tensor::from_array(([1usize, camadas, dim, self.c.conv_context], self.cache_tempo.clone())).map_err(erro)?.into());
        por("cache_last_channel_len", Tensor::from_array(([1usize], vec![self.cache_len])).map_err(erro)?.into());
        por("lang_id", Tensor::from_array(([1usize], vec![self.lang_id])).map_err(erro)?.into());

        let r = self.enc.run(entradas).map_err(erro)?;
        self.cache_canal = r["cache_last_channel_next"].try_extract_tensor::<f32>().map_err(erro)?.1.to_vec();
        self.cache_tempo = r["cache_last_time_next"].try_extract_tensor::<f32>().map_err(erro)?.1.to_vec();
        self.cache_len = r["cache_last_channel_len_next"].try_extract_tensor::<i64>().map_err(erro)?.1[0];
        let (forma, dados) = r["outputs"].try_extract_tensor::<f32>().map_err(erro)?;
        let (passos, d_enc) = (forma[1] as usize, forma[2] as usize);
        let validos = passos.min(r["encoded_lengths"].try_extract_tensor::<i64>().map_err(erro)?.1[0].max(0) as usize);
        let saida_enc = dados[..validos * d_enc].to_vec();
        drop(r);

        let mut novos = vec![];
        for q in 0..validos {
            let quadro = &saida_enc[q * d_enc..(q + 1) * d_enc];
            for _ in 0..self.c.max_symbols_per_step {
                if self.dec_pronto.is_none() {
                    let (lc, ld) = (self.c.decoder.num_hidden_layers, self.c.decoder.hidden_size);
                    let d = self.dec.run(ort::inputs! {
                        "targets" => Tensor::from_array(([1usize, 1], vec![self.ultimo_token as i64])).map_err(erro)?,
                        "h_in" => Tensor::from_array(([lc, 1, ld], self.h.clone())).map_err(erro)?,
                        "c_in" => Tensor::from_array(([lc, 1, ld], self.cel.clone())).map_err(erro)?,
                    }).map_err(erro)?;
                    let saida = d["decoder_output"].try_extract_tensor::<f32>().map_err(erro)?.1.to_vec();
                    let h = d["h_out"].try_extract_tensor::<f32>().map_err(erro)?.1.to_vec();
                    let cel = d["c_out"].try_extract_tensor::<f32>().map_err(erro)?.1.to_vec();
                    self.dec_pronto = Some((saida, h, cel));
                }
                let dec_saida = self.dec_pronto.as_ref().map(|x| x.0.clone()).unwrap_or_default();
                // a saída do decoder vem [1, dim, 1] (ou [1, dim]); o joint quer [1, 1, dim]
                let j = self.joint.run(ort::inputs! {
                    "encoder_output" => Tensor::from_array(([1usize, 1, d_enc], quadro.to_vec())).map_err(erro)?,
                    "decoder_output" => Tensor::from_array(([1usize, 1, dec_saida.len()], dec_saida)).map_err(erro)?,
                }).map_err(erro)?;
                let logits = j["joint_output"].try_extract_tensor::<f32>().map_err(erro)?.1;
                let mut melhor = 0;
                for k in 1..logits.len() {
                    if logits[k] > logits[melhor] {
                        melhor = k;
                    }
                }
                if melhor == self.c.blank_id {
                    break;
                }
                novos.push(melhor);
                self.ultimo_token = melhor;
                if let Some((_, h, cel)) = self.dec_pronto.take() {
                    self.h = h;
                    self.cel = cel;
                }
            }
        }
        let texto = self.decodificar(&novos);
        self.tokens.extend(novos);
        Ok(texto)
    }
}

// ---------- os arquivos e o modelo carregado ----------

fn pasta_base() -> PathBuf {
    std::env::var("ATELIER_DITADO").map(PathBuf::from).unwrap_or_else(|_| {
        dirs::data_local_dir().unwrap_or_else(crate::workspace::pasta_atelier).join("atelier").join("ditado")
    })
}

/// O onnxruntime oficial (Microsoft): a versão e, por sistema, o pacote e a biblioteca dentro dele.
const ORT_VERSAO: &str = "1.32.0";
fn ort_pacote() -> Option<(String, String)> {
    let v = ORT_VERSAO;
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((format!("onnxruntime-linux-x64-{v}.tgz"), format!("onnxruntime-linux-x64-{v}/lib/libonnxruntime.so.{v}")))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some((format!("onnxruntime-linux-aarch64-{v}.tgz"), format!("onnxruntime-linux-aarch64-{v}/lib/libonnxruntime.so.{v}")))
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some((format!("onnxruntime-win-x64-{v}.zip"), format!("onnxruntime-win-x64-{v}/lib/onnxruntime.dll")))
    } else {
        None
    }
}

/// Onde fica a biblioteca do onnxruntime.
fn biblioteca_ort() -> Option<PathBuf> {
    let (_, dentro) = ort_pacote()?;
    Some(pasta_base().join("onnxruntime").join(ORT_VERSAO).join(Path::new(&dentro).file_name()?))
}

/// O ambiente do onnxruntime: a biblioteca só pode ser carregada uma vez por processo.
static AMBIENTE: Mutex<Option<ort::environment::Environment>> = Mutex::new(None);

fn ambiente() -> Result<ort::environment::Environment, String> {
    let mut g = AMBIENTE.lock().unwrap();
    if let Some(e) = g.as_ref() {
        return Ok(e.clone());
    }
    let lib = biblioteca_ort().ok_or("o ditado no núcleo não roda neste sistema")?;
    if !lib.is_file() {
        return Err("falta o onnxruntime: baixe o modelo de novo (Configurações → Ditado)".into());
    }
    let e = ort::init_from(&lib).map_err(|e| format!("não carreguei o onnxruntime ({}): {e}", lib.display()))?
        .with_name("atelier-ditado")
        .build()
        .map_err(erro)?;
    *g = Some(e.clone());
    Ok(e)
}

fn tar() -> std::process::Command {
    // o tar do Windows 11 (bsdtar) também abre zip
    let mut tar = std::process::Command::new(if cfg!(windows) { "tar.exe" } else { "tar" });
    crate::sistema::ambiente_limpo(&mut tar);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        tar.creation_flags(0x0800_0000);
    }
    tar
}

/// Baixa um pacote para `temp` (pasta nova) e abre ali mesmo; `so` limita ao que interessa, `sha256` confere.
fn baixar_pacote(nome: &str, url: &str, temp: &Path, so: Option<&str>, sha256: Option<&str>) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(temp);
    std::fs::create_dir_all(temp).map_err(|e| format!("não criei {}: {e}", temp.display()))?;
    let arquivo = temp.join("pacote");
    let s = curl().args(["-fsSL", "--retry", "3", "-o"]).arg(&arquivo).arg(url).output().map_err(|e| format!("curl: {e}"))?;
    if !s.status.success() {
        return Err(format!("{nome}: {}", String::from_utf8_lossy(&s.stderr).trim()));
    }
    if let Some(certo) = sha256 {
        use sha2::Digest;
        let bytes = std::fs::read(&arquivo).map_err(|e| format!("{nome}: {e}"))?;
        let veio: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if veio != certo {
            let _ = std::fs::remove_dir_all(temp);
            return Err(format!("{nome}: o arquivo baixado não é o esperado (sha256 {veio})"));
        }
    }
    let s = tar().arg("-xf").arg(&arquivo).arg("-C").arg(temp).args(so).output().map_err(|e| format!("tar: {e}"))?;
    if !s.status.success() {
        return Err(format!("{nome}: {}", String::from_utf8_lossy(&s.stderr).trim()));
    }
    let _ = std::fs::remove_file(&arquivo);
    Ok(())
}

/// Baixa e tira do pacote a biblioteca do onnxruntime, se ainda não tem.
fn baixar_ort() -> Result<(), String> {
    let (pacote, dentro) = ort_pacote().ok_or("o ditado no núcleo não roda neste sistema")?;
    let lib = biblioteca_ort().ok_or("sem onnxruntime para este sistema")?;
    if lib.is_file() {
        return Ok(());
    }
    let temp = lib.parent().unwrap().join("baixando");
    let url = format!("https://github.com/microsoft/onnxruntime/releases/download/v{ORT_VERSAO}/{pacote}");
    baixar_pacote("onnxruntime", &url, &temp, Some(&dentro), None)?;
    std::fs::rename(temp.join(&dentro), &lib).map_err(|e| format!("onnxruntime: {e}"))?;
    let _ = std::fs::remove_dir_all(&temp);
    Ok(())
}

/// Onde fica o transcribe.cpp (a biblioteca e os módulos da placa e do processador).
fn pasta_voz() -> PathBuf {
    pasta_base().join("transcribe").join(voz::VERSAO)
}

fn baixar_voz() -> Result<(), String> {
    let pasta = pasta_voz();
    if voz::biblioteca(&pasta).is_file() {
        return Ok(());
    }
    let (pacote, sha) = voz::pacote().ok_or("o ditado na placa ainda não roda neste sistema")?;
    let temp = pasta.with_file_name("baixando");
    let url = format!("https://github.com/handy-computer/transcribe.cpp/releases/download/v{}/{pacote}", voz::VERSAO);
    baixar_pacote("transcribe.cpp", &url, &temp, None, Some(sha))?;
    // o pacote traz uma pasta só, com tudo dentro
    let dentro = std::fs::read_dir(&temp).ok().and_then(|d| d.flatten().map(|f| f.path()).find(|p| voz::biblioteca(p).is_file())).ok_or("transcribe.cpp: o pacote veio sem a biblioteca")?;
    let _ = std::fs::remove_dir_all(&pasta);
    std::fs::rename(dentro, &pasta).map_err(|e| format!("transcribe.cpp: {e}"))?;
    let _ = std::fs::remove_dir_all(&temp);
    Ok(())
}

/// Um modelo do catálogo: o repositório no Hugging Face e, nos do transcribe.cpp, o arquivo dentro dele.
#[derive(Clone, PartialEq, Debug)]
pub struct Modelo {
    pub repo: String,
    pub arquivo: Option<String>,
}

impl Modelo {
    fn arquivos(&self) -> Vec<&str> {
        match &self.arquivo {
            Some(a) => vec![a],
            None => ARQUIVOS.to_vec(),
        }
    }
}

/// Onde os arquivos do modelo ficam no disco.
pub fn pasta_modelo(repo: &str) -> PathBuf {
    pasta_base().join(repo.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_'), "--"))
}

pub fn baixado(m: &Modelo) -> bool {
    let motor = match m.arquivo {
        Some(_) => voz::biblioteca(&pasta_voz()).is_file(),
        None => biblioteca_ort().is_some_and(|l| l.is_file()),
    };
    let p = pasta_modelo(&m.repo);
    motor && m.arquivos().iter().all(|f| p.join(f).metadata().map(|m| m.len() > 0).unwrap_or(false))
}

enum Motor {
    Nemotron(Box<Nemotron>),
    Voz(Box<voz::AoVivo>),
    #[cfg(test)]
    #[allow(dead_code)]
    Simulado(TestMotor),
}

#[cfg(test)]
struct TestMotor(std::sync::Arc<AtomicBool>);

#[cfg(test)]
impl Drop for TestMotor {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub struct Carregado {
    modelo: Modelo,
    /// a tela pediu na placa
    na_placa: bool,
    motor: Motor,
}

/// O modelo na memória (um só).
static CARREGADO: Mutex<Option<Carregado>> = Mutex::new(None);

// ---------- download ----------

#[derive(Default, Clone, serde::Serialize)]
pub struct Progresso {
    pub baixando: bool,
    pub feito: u64,
    pub total: u64,
    pub erro: Option<String>,
}

static PROGRESSO: Mutex<Progresso> = Mutex::new(Progresso { baixando: false, feito: 0, total: 0, erro: None });

fn curl() -> std::process::Command {
    let mut c = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    crate::sistema::ambiente_limpo(&mut c);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// O tamanho de cada arquivo, pela API do Hugging Face (para a barra de progresso).
fn tamanhos(repo: &str) -> std::collections::HashMap<String, u64> {
    let mut m = std::collections::HashMap::new();
    let Ok(s) = curl().args(["-fsSL", "--max-time", "20"]).arg(format!("https://huggingface.co/api/models/{repo}/tree/main")).output() else { return m };
    if let Ok(serde_json::Value::Array(l)) = serde_json::from_slice::<serde_json::Value>(&s.stdout) {
        for f in l {
            let tam = f["lfs"]["size"].as_u64().or_else(|| f["size"].as_u64()).unwrap_or(0);
            if let Some(p) = f["path"].as_str() {
                m.insert(p.to_string(), tam);
            }
        }
    }
    m
}

/// Começa a baixar o que falta (numa thread); o andamento sai em `progresso()`. Cada arquivo vai para `.parcial` e só
/// ganha o nome certo quando termina.
pub fn baixar(modelo: &Modelo) {
    {
        let mut p = PROGRESSO.lock().unwrap();
        if p.baixando {
            return;
        }
        *p = Progresso { baixando: true, ..Default::default() };
    }
    let modelo = modelo.clone();
    std::thread::spawn(move || {
        let r = (|| -> Result<(), String> {
            let repo = &modelo.repo;
            let pasta = pasta_modelo(repo);
            std::fs::create_dir_all(&pasta).map_err(|e| format!("não criei a pasta do modelo: {e}"))?;
            if modelo.arquivo.is_some() { baixar_voz()? } else { baixar_ort()? }
            let tam = tamanhos(repo);
            let arquivos = modelo.arquivos();
            let total: u64 = arquivos.iter().map(|f| tam.get(*f).copied().unwrap_or(0)).sum();
            let mut prontos: u64 = 0;
            PROGRESSO.lock().unwrap().total = total;
            for f in arquivos {
                let destino = pasta.join(f);
                if destino.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                    prontos += destino.metadata().map(|m| m.len()).unwrap_or(0);
                    PROGRESSO.lock().unwrap().feito = prontos;
                    continue;
                }
                let parcial = pasta.join(format!("{f}.parcial"));
                let mut filho = curl()
                    .args(["-fsSL", "--retry", "3", "-o"])
                    .arg(&parcial)
                    .arg(format!("https://huggingface.co/{repo}/resolve/main/{f}"))
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("curl: {e}"))?;
                // o andamento é o tamanho do .parcial no disco
                let status = loop {
                    if let Some(s) = filho.try_wait().map_err(|e| e.to_string())? {
                        break s;
                    }
                    let agora = parcial.metadata().map(|m| m.len()).unwrap_or(0);
                    PROGRESSO.lock().unwrap().feito = prontos + agora;
                    std::thread::sleep(std::time::Duration::from_millis(300));
                };
                if !status.success() {
                    let mut err = String::new();
                    if let Some(mut e) = filho.stderr.take() {
                        use std::io::Read;
                        let _ = e.read_to_string(&mut err);
                    }
                    let _ = std::fs::remove_file(&parcial);
                    return Err(format!("{f}: {}", err.trim()));
                }
                std::fs::rename(&parcial, &destino).map_err(|e| format!("{f}: {e}"))?;
                prontos += destino.metadata().map(|m| m.len()).unwrap_or(0);
                PROGRESSO.lock().unwrap().feito = prontos;
            }
            Ok(())
        })();
        let mut p = PROGRESSO.lock().unwrap();
        p.baixando = false;
        p.erro = r.err();
    });
}

pub fn progresso() -> Progresso {
    PROGRESSO.lock().unwrap().clone()
}

pub fn apagar(repo: &str) -> Result<(), String> {
    *CARREGADO.lock().unwrap() = None;
    *ULTIMO_USO.lock().unwrap() = None;
    // sem modelo não há o que reter: uma sessão do Companion que ainda o segurasse fica sem efeito
    reter_modelo(false);
    let p = pasta_modelo(repo);
    if p.exists() {
        std::fs::remove_dir_all(&p).map_err(|e| format!("não apaguei {}: {e}", p.display()))?;
    }
    Ok(())
}

// ---------- o ditado (a tela manda o áudio aos pedaços) ----------

/// Quando chegou o último áudio de um ditado **da tela** que ainda não fechou. O modelo é um só para todas as janelas, e
/// cada uma tem o seu relógio de descarga: sem isto, uma janela parada tirava o modelo de outra que estava ditando.
/// Só o fluxo da tela (`comecar`/`aceitar`/`terminar`, chamados pela API) mexe aqui; o Companion tem o seu próprio
/// marcador (`SESSAO_EXTERNA`), e por isso uma sessão dele nunca parece "a tela ditando".
static ULTIMO_AUDIO_TELA: Mutex<Option<Instant>> = Mutex::new(None);
/// Última atividade no modelo carregado (início, áudio ou fim): alimenta o watchdog de ociosidade no backend.
static ULTIMO_USO: Mutex<Option<Instant>> = Mutex::new(None);
/// Quantas operações de ditado estão executando agora no backend: o watchdog nunca descarrega enquanto > 0.
static EM_TRANSCRICAO: AtomicUsize = AtomicUsize::new(0);
/// Garante no máximo uma thread de watchdog ativa por vez.
static VIGIA_ATIVO: AtomicBool = AtomicBool::new(false);
/// Sinal para acordar o watchdog imediatamente ao mudar o prazo ou descarregar o modelo.
static VIGIA_SINAL: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());
/// Prazo de ociosidade definido explicitamente (Some(ZERO) = nunca descarregar; None = env ou padrão de 10 min).
static PRAZO_CONFIGURADO: Mutex<Option<Duration>> = Mutex::new(None);

/// Sem áudio por este tempo, o ditado foi abandonado (a tela manda um pedaço a cada quarto de segundo).
const ABANDONADO: Duration = Duration::from_secs(10);
/// Padrão do app (espelha `ditado.descarregar_min = 10` em `src/ditado.ts`).
const OCIOSO_PADRAO: Duration = Duration::from_secs(10 * 60);
/// Frequência normal de verificação do watchdog em background.
const VERIFICACAO_VIGIA: Duration = Duration::from_secs(30);

/// Uma sessão de ditado de fora da tela (o Companion Android) está com o modelo: ele não sai da memória enquanto ela
/// existir, mesmo nas pausas de quem pensa entre uma frase e outra. Quem liga e desliga é a sessão (`reter_modelo`).
static SESSAO_EXTERNA: AtomicBool = AtomicBool::new(false);

const SEM_MODELO: &str = "o modelo de ditado não está na memória";
/// A tela pediu o motor enquanto uma sessão do Companion está com ele (a API responde 409).
pub const OCUPADO_COMPANION: &str = "o ditado do PC está em uso pelo celular (Companion)";
/// O Companion pediu o motor enquanto a tela do app está ditando.
pub const OCUPADO_TELA: &str = "o ditado do PC está em uso na tela do app";

/// Quem está usando o motor: a tela do app (pela API) ou uma sessão do Companion (`MotorNativo`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Origem {
    Tela,
    Companion,
}

/// Um não atropela o outro: a tela não mexe no motor de uma sessão do Companion (nem nas pausas de pensamento dele), e
/// o Companion não começa por cima de um ditado da tela. Chamado com `CARREGADO` preso.
fn conferir_dono(origem: Origem) -> Result<(), String> {
    match origem {
        Origem::Tela if SESSAO_EXTERNA.load(Ordering::Acquire) => Err(OCUPADO_COMPANION.into()),
        _ => Ok(()),
    }
}

struct EmTranscricao;

impl EmTranscricao {
    fn entrar() -> Self {
        EM_TRANSCRICAO.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for EmTranscricao {
    fn drop(&mut self) {
        EM_TRANSCRICAO.fetch_sub(1, Ordering::AcqRel);
    }
}

fn em_uso(ultimo: Option<Instant>) -> bool {
    ultimo.is_some_and(|t| t.elapsed() < ABANDONADO)
}

fn acordar_vigia() {
    let (mu, cv) = &VIGIA_SINAL;
    let mut g = mu.lock().unwrap_or_else(|e| e.into_inner());
    *g = g.wrapping_add(1);
    cv.notify_all();
}

/// Atualiza o prazo de ociosidade (em segundos) do watchdog no backend. `Some(0)` desliga a descarga automática
/// (como `ditado.descarregar_min == 0` na UI); `None` volta ao padrão (`ATELIER_DITADO_OCIOSO_SEG` ou 10 min).
pub fn definir_prazo_ocioso(segundos: Option<u64>) {
    *PRAZO_CONFIGURADO.lock().unwrap() = segundos.map(Duration::from_secs);
    acordar_vigia();
}

fn prazo_ocioso() -> Option<Duration> {
    if let Some(d) = *PRAZO_CONFIGURADO.lock().unwrap() {
        return (!d.is_zero()).then_some(d);
    }
    if let Some(s) = std::env::var("ATELIER_DITADO_OCIOSO_SEG").ok().and_then(|v| v.parse::<u64>().ok()) {
        return (s > 0).then(|| Duration::from_secs(s));
    }
    Some(OCIOSO_PADRAO)
}

fn deve_descarregar_ocioso(agora: Instant, ultimo_uso: Option<Instant>, prazo: Option<Duration>) -> bool {
    let (Some(uso), Some(limite)) = (ultimo_uso, prazo) else { return false };
    agora.saturating_duration_since(uso) >= limite
}

fn registrar_uso() {
    *ULTIMO_USO.lock().unwrap() = Some(Instant::now());
}

/// Sobe a thread única que descarrega o modelo (`atelier-mcp voz` / Nemotron) se a tela sumir ou suspender timers.
fn garantir_vigia() {
    if VIGIA_ATIVO.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        acordar_vigia();
        return;
    }
    let r = std::thread::Builder::new().name("atelier-ditado-vigia".into()).spawn(|| {
        let (mu, cv) = &VIGIA_SINAL;
        let mut geracao = *mu.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let intervalo = prazo_ocioso()
                .map(|p| p.min(VERIFICACAO_VIGIA).max(Duration::from_millis(20)))
                .unwrap_or(VERIFICACAO_VIGIA);
            {
                let g = mu.lock().unwrap_or_else(|e| e.into_inner());
                let (g_pos, _) = cv.wait_timeout_while(g, intervalo, |v| *v == geracao).unwrap_or_else(|e| e.into_inner());
                geracao = *g_pos;
            }
            let carregado = CARREGADO.try_lock().map(|g| g.is_some()).unwrap_or(true);
            if !carregado {
                VIGIA_ATIVO.store(false, Ordering::Release);
                // evita corrida com um carregamento iniciado logo antes de encerrar a thread
                let ainda = CARREGADO.try_lock().map(|g| g.is_some()).unwrap_or(true);
                if ainda && VIGIA_ATIVO.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    continue;
                }
                return;
            }
            let _ = descarregar_se_ocioso();
        }
    });
    if r.is_err() {
        VIGIA_ATIVO.store(false, Ordering::Release);
    }
}

/// Começa um ditado: carrega o modelo, se ainda não está na memória, e zera o que ele lembrava. `recarregar` joga fora
/// o que está na memória e carrega de novo (a tela pede quando o modelo falhou no meio). Devolve onde ele roda.
pub fn comecar(modelo: &Modelo, idioma: &str, na_placa: bool, recarregar: bool) -> Result<serde_json::Value, String> {
    comecar_de(Origem::Tela, modelo, idioma, na_placa, recarregar)
}

fn comecar_de(
    origem: Origem,
    modelo: &Modelo,
    idioma: &str,
    na_placa: bool,
    recarregar: bool,
) -> Result<serde_json::Value, String> {
    let _ativo = EmTranscricao::entrar();
    let mut g = CARREGADO.lock().unwrap();
    conferir_dono(origem)?;
    if origem == Origem::Companion && tela_ditando() {
        return Err(OCUPADO_TELA.into());
    }
    if recarregar || g.as_ref().is_some_and(|c| c.modelo != *modelo || c.na_placa != na_placa) {
        *g = None;
    }
    let ja_estava = g.is_some();
    if !ja_estava {
        if !baixado(modelo) {
            return Err("o modelo não está baixado (Configurações → Ditado)".into());
        }
        let pasta = pasta_modelo(&modelo.repo);
        let motor = match &modelo.arquivo {
            Some(a) => Motor::Voz(Box::new(voz::AoVivo::abrir(&pasta_voz(), &pasta.join(a), na_placa)?)),
            None => Motor::Nemotron(Box::new(Nemotron::abrir(&pasta, idioma)?)),
        };
        *g = Some(Carregado { modelo: modelo.clone(), na_placa, motor });
    }
    let info = match &mut g.as_mut().ok_or(SEM_MODELO)?.motor {
        Motor::Nemotron(n) => {
            n.lang_id = lang_id(idioma);
            n.recomecar();
            serde_json::json!({ "onde": "cpu" })
        }
        Motor::Voz(v) => {
            if ja_estava {
                v.recomecar()?;
            }
            v.info().clone()
        }
        #[cfg(test)]
        Motor::Simulado(_) => serde_json::json!({ "onde": "cpu" }),
    };
    match origem {
        Origem::Tela => *ULTIMO_AUDIO_TELA.lock().unwrap() = Some(Instant::now()),
        // retido ainda com `CARREGADO` preso: nenhuma chamada da tela passa entre o começo e a retenção
        Origem::Companion => SESSAO_EXTERNA.store(true, Ordering::Release),
    }
    registrar_uso();
    garantir_vigia();
    Ok(info)
}

/// Mais áudio. Devolve o texto inteiro até aqui (no transcribe.cpp o fim dele se corrige enquanto a pessoa fala) e onde
/// o modelo está rodando (pode ter saído da placa no meio).
pub fn aceitar(audio: &[f32]) -> Result<(String, serde_json::Value), String> {
    aceitar_de(Origem::Tela, audio)
}

fn aceitar_de(origem: Origem, audio: &[f32]) -> Result<(String, serde_json::Value), String> {
    let _ativo = EmTranscricao::entrar();
    let mut g = CARREGADO.lock().unwrap();
    conferir_dono(origem)?;
    let r = match &mut g.as_mut().ok_or(SEM_MODELO)?.motor {
        Motor::Nemotron(n) => n.aceitar(audio).map(|_| (n.texto(), serde_json::json!({ "onde": "cpu" }))),
        Motor::Voz(v) => v.aceitar(audio).map(|t| (t, v.info().clone())),
        #[cfg(test)]
        Motor::Simulado(_) => Ok((String::new(), serde_json::json!({ "onde": "cpu" }))),
    };
    // depois da conta: um pedaço demorado não pode parecer abandono
    if origem == Origem::Tela {
        *ULTIMO_AUDIO_TELA.lock().unwrap() = Some(Instant::now());
    }
    registrar_uso();
    r
}

pub fn terminar() -> Result<String, String> {
    terminar_de(Origem::Tela)
}

fn terminar_de(origem: Origem) -> Result<String, String> {
    let _ativo = EmTranscricao::entrar();
    let mut g = CARREGADO.lock().unwrap();
    conferir_dono(origem)?;
    let t = match &mut g.as_mut().ok_or(SEM_MODELO)?.motor {
        Motor::Nemotron(n) => {
            n.fechar()?;
            n.texto()
        }
        Motor::Voz(v) => v.fechar()?,
        #[cfg(test)]
        Motor::Simulado(_) => String::new(),
    };
    if origem == Origem::Tela {
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
    }
    registrar_uso();
    Ok(t)
}

/// Tira o modelo da memória. `false` se há um ditado em andamento: aí ele fica.
pub fn descarregar() -> bool {
    if EM_TRANSCRICAO.load(Ordering::Acquire) > 0 {
        return false;
    }
    let mut g = CARREGADO.lock().unwrap();
    if EM_TRANSCRICAO.load(Ordering::Acquire) > 0
        || SESSAO_EXTERNA.load(Ordering::Acquire)
        || em_uso(*ULTIMO_AUDIO_TELA.lock().unwrap())
    {
        return false;
    }
    *g = None;
    *ULTIMO_USO.lock().unwrap() = None;
    drop(g);
    acordar_vigia();
    crate::sistema::devolver_memoria();
    true
}

/// Descarrega o modelo somente se ele continuar ocioso sob o lock de `CARREGADO`,
/// fechando a janela TOCTOU entre a verificação do watchdog e a liberação do modelo.
fn descarregar_se_ocioso() -> bool {
    if EM_TRANSCRICAO.load(Ordering::Acquire) > 0 {
        return false;
    }
    let mut g = CARREGADO.lock().unwrap();
    if g.is_none()
        || EM_TRANSCRICAO.load(Ordering::Acquire) > 0
        || SESSAO_EXTERNA.load(Ordering::Acquire)
        || em_uso(*ULTIMO_AUDIO_TELA.lock().unwrap())
    {
        return false;
    }
    let prazo = prazo_ocioso();
    let ultimo = *ULTIMO_USO.lock().unwrap();
    if !deve_descarregar_ocioso(Instant::now(), ultimo, prazo) {
        return false;
    }
    *g = None;
    *ULTIMO_USO.lock().unwrap() = None;
    drop(g);
    acordar_vigia();
    crate::sistema::devolver_memoria();
    true
}

// ---------- o ditado do Companion (o celular manda o áudio; o motor é este mesmo, no PC) ----------

/// Repositório e arquivo do Cohere Transcribe 2.0 (o motor `transcribe` do catálogo `modelos-ditado.json`, na raiz do
/// repositório; um teste confere que os dois seguem iguais). O JSON não entra por `include_str!` porque o núcleo
/// também é compilado fora da árvore do repositório (a imagem do librarian).
const REPO_COHERE: &str = "handy-computer/cohere-transcribe-2.0-gguf";
const ARQUIVO_COHERE: &str = "cohere-transcribe-2.0-Q4_K_M.gguf";

/// O Cohere Transcribe 2.0 (gguf, transcribe.cpp): o que menos erra em português; roda onde há `voz::pacote()` (Linux).
pub fn modelo_cohere() -> Modelo {
    Modelo { repo: REPO_COHERE.to_string(), arquivo: Some(ARQUIVO_COHERE.to_string()) }
}

/// O Nemotron 3.5 ASR Streaming (onnx int4, onnxruntime só no processador): Linux e Windows.
pub fn modelo_nemotron() -> Modelo {
    Modelo { repo: REPO_NEMOTRON.to_string(), arquivo: None }
}

/// Escolhe o melhor modelo nativo entre os que o `baixado` diz que estão no disco: o Cohere (na placa de vídeo, com o
/// processador de reserva do próprio `voz.rs`), depois o Nemotron (processador). `None` se nenhum.
fn escolher_modelo_nativo(baixado: impl Fn(&Modelo) -> bool) -> Option<(Modelo, bool)> {
    let cohere = modelo_cohere();
    if baixado(&cohere) {
        return Some((cohere, true));
    }
    let nemotron = modelo_nemotron();
    baixado(&nemotron).then_some((nemotron, false))
}

/// O melhor modelo nativo **já baixado** neste PC e se ele roda na placa (`true`) ou no processador. `None` quando não
/// há nenhum: o Companion então recebe `ditado_indisponivel` e cai no reconhecedor do próprio celular. Nunca baixa nada.
pub fn melhor_modelo_nativo_baixado() -> Option<(Modelo, bool)> {
    escolher_modelo_nativo(baixado)
}

/// Segura (ou solta) o modelo na memória para uma sessão de fora da tela: ver `SESSAO_EXTERNA`.
pub fn reter_modelo(sim: bool) {
    SESSAO_EXTERNA.store(sim, Ordering::Release);
    if !sim {
        acordar_vigia();
    }
}

/// A tela do app está ditando agora (chegou áudio da tela nos últimos segundos)? Só o fluxo da tela conta: uma sessão
/// do Companion que acabou de cancelar ou reabrir nunca aparece aqui.
pub fn tela_ditando() -> bool {
    em_uso(*ULTIMO_AUDIO_TELA.lock().unwrap())
}

/// Joga fora o ditado do Companion em andamento sem ler o resto do áudio (cancelado ou sessão que caiu): o modelo fica
/// carregado, limpo, para o próximo, e deixa de ser retido. Não mexe no marcador da tela.
pub fn cancelar() {
    {
        let _ativo = EmTranscricao::entrar();
        let mut g = CARREGADO.lock().unwrap();
        match g.as_mut().map(|c| &mut c.motor) {
            Some(Motor::Nemotron(n)) => n.recomecar(),
            Some(Motor::Voz(v)) => {
                let _ = v.recomecar();
            }
            #[cfg(test)]
            Some(Motor::Simulado(_)) => {}
            None => {}
        }
    }
    registrar_uso();
    reter_modelo(false);
}

/// O que o ditado do Companion precisa do motor. A implementação de verdade é o `MotorNativo` (este módulo); os testes
/// de rede injetam um motor falso para exercitar todo o fluxo sem o modelo de 1,4 GB (`RedeGerente::com_motor_ditado_teste`).
pub trait MotorDitado: Send + Sync {
    /// O modelo nativo que será usado (e se roda na placa); `None` se nenhum está baixado.
    fn modelo_nativo(&self) -> Option<(Modelo, bool)>;
    /// Outra pessoa (a tela do app) está ditando com o mesmo motor?
    fn ocupado_pela_tela(&self) -> bool;
    /// Abre a sessão: carrega o modelo, se preciso, e zera o que ele lembrava. Devolve onde roda (`{"onde": ...}`).
    fn comecar(&self, modelo: &Modelo, idioma: &str, na_placa: bool) -> Result<serde_json::Value, String>;
    /// Mais áudio (f32, 16 kHz, mono): o texto inteiro até aqui e onde o modelo roda.
    fn aceitar(&self, audio: &[f32]) -> Result<(String, serde_json::Value), String>;
    /// Fecha a fala e devolve o texto final.
    fn terminar(&self) -> Result<String, String>;
    /// Descarta a sessão sem texto final.
    fn cancelar(&self);
    /// Solta a retenção do modelo sem esperar o motor (sem a tranca nem `CARREGADO`): o caminho de reserva quando a
    /// limpeza em segundo plano não consegue nem subir a sua thread.
    fn soltar_retencao(&self) {}
}

/// O motor de verdade: `comecar`/`aceitar`/`terminar` deste módulo, sobre o modelo único em memória.
pub struct MotorNativo;

impl MotorDitado for MotorNativo {
    fn modelo_nativo(&self) -> Option<(Modelo, bool)> {
        melhor_modelo_nativo_baixado()
    }
    fn ocupado_pela_tela(&self) -> bool {
        tela_ditando()
    }
    fn comecar(&self, modelo: &Modelo, idioma: &str, na_placa: bool) -> Result<serde_json::Value, String> {
        // a retenção (`SESSAO_EXTERNA`) é ligada lá dentro, com `CARREGADO` preso
        comecar_de(Origem::Companion, modelo, idioma, na_placa, false)
    }
    fn aceitar(&self, audio: &[f32]) -> Result<(String, serde_json::Value), String> {
        aceitar_de(Origem::Companion, audio)
    }
    fn terminar(&self) -> Result<String, String> {
        let r = terminar_de(Origem::Companion);
        reter_modelo(false);
        r
    }
    fn cancelar(&self) {
        cancelar()
    }
    fn soltar_retencao(&self) {
        reter_modelo(false)
    }
}

/// Idioma do Companion (`pt`, `en`...) → o que o `lang_id` entende. Desconhecido ou vazio vira `auto` (detecta sozinho).
pub fn idioma_do_companion(idioma: Option<&str>) -> &'static str {
    match idioma.map(|i| i.trim().to_ascii_lowercase()).as_deref() {
        Some("pt" | "pt-br" | "pt_br") => "pt-BR",
        Some("pt-pt" | "pt_pt") => "pt-PT",
        Some("en" | "en-us" | "en_us") => "en-US",
        Some("en-gb" | "en_gb") => "en-GB",
        Some("es" | "es-es" | "es_es") => "es-ES",
        Some("es-us" | "es_us") => "es-US",
        Some("fr" | "fr-fr" | "fr_fr") => "fr-FR",
        Some("de" | "de-de" | "de_de") => "de-DE",
        Some("it" | "it-it" | "it_it") => "it-IT",
        _ => "auto",
    }
}

/// Converte `descarregar_min` (em minutos, conforme `ditado.descarregar_min` da UI) para o prazo
/// do watchdog em segundos: `0` → `Some(0)` (nunca), `N > 0` → `Some(N * 60)`, negativo (`-1`,
/// "logo depois de cada ditado") → fallback curto de 5 s caso a UI suspenda.
fn aplicar_descarregar_min(descarregar_min: Option<i64>) {
    let Some(min) = descarregar_min else { return };
    let seg = if min == 0 {
        0
    } else if min > 0 {
        (min as u64).saturating_mul(60)
    } else {
        5
    };
    definir_prazo_ocioso(Some(seg));
    if CARREGADO.try_lock().map(|g| g.is_some()).unwrap_or(false) {
        garantir_vigia();
    }
}

// ---------- API ----------

use axum::Json;
use axum::extract::Query;
use crate::db::Erro;

type R = Result<Json<serde_json::Value>, Erro>;

/// O modelo do pedido: `repo` e, nos do transcribe.cpp, `arquivo`.
fn modelo_de(q: &std::collections::HashMap<String, String>) -> Result<Modelo, Erro> {
    // só o que o catálogo usa: <dono>/<nome> e <nome>.gguf, sem subir pastas
    let limpo = |s: &str, barras: usize| s.split('/').count() == barras + 1 && !s.contains("..") && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    let repo = q.get("repo").cloned().unwrap_or_else(|| REPO_NEMOTRON.to_string());
    if !limpo(&repo, 1) {
        return Err(Erro::Invalido(format!("repositório inválido: {repo}")));
    }
    let arquivo = q.get("arquivo").cloned();
    if let Some(a) = arquivo.as_deref().filter(|a| !limpo(a, 0) || !a.ends_with(".gguf") || a.starts_with('.')) {
        return Err(Erro::Invalido(format!("arquivo inválido: {a}")));
    }
    Ok(Modelo { repo, arquivo })
}

async fn bloqueando<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, Erro> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Erro::Invalido(e.to_string()))?.map_err(Erro::Invalido)
}

/// Erro das rotas do ditado da tela: `Ocupado` (409 Conflict, `codigo: "ditado_ocupado"`) quando uma sessão do
/// Companion está com o motor; o resto, como qualquer `Erro` da API.
#[derive(Debug)]
pub enum ErroTela {
    Ocupado,
    Outro(Erro),
}

impl From<Erro> for ErroTela {
    fn from(e: Erro) -> Self {
        ErroTela::Outro(e)
    }
}

impl axum::response::IntoResponse for ErroTela {
    fn into_response(self) -> axum::response::Response {
        match self {
            ErroTela::Ocupado => (
                axum::http::StatusCode::CONFLICT,
                Json(serde_json::json!({ "erro": OCUPADO_COMPANION, "codigo": "ditado_ocupado" })),
            )
                .into_response(),
            ErroTela::Outro(e) => e.into_response(),
        }
    }
}

type RTela = Result<Json<serde_json::Value>, ErroTela>;

/// A tela não toca no motor enquanto o Companion o segura (nem para carregar, nem para intercalar áudio).
fn tela_pode_usar() -> Result<(), ErroTela> {
    if SESSAO_EXTERNA.load(Ordering::Acquire) { Err(ErroTela::Ocupado) } else { Ok(()) }
}

/// `bloqueando` da tela: a recusa por causa do Companion (conferida de novo sob `CARREGADO`) vira 409.
async fn bloqueando_tela<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ErroTela> {
    match tokio::task::spawn_blocking(f).await {
        Err(e) => Err(ErroTela::Outro(Erro::Invalido(e.to_string()))),
        Ok(Err(s)) if s == OCUPADO_COMPANION => Err(ErroTela::Ocupado),
        Ok(Err(s)) => Err(ErroTela::Outro(Erro::Invalido(s))),
        Ok(Ok(t)) => Ok(t),
    }
}

/// `GET /api/ditado/nativo?repo=`: se está baixado, carregado e o andamento do download.
pub async fn situacao(Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    let modelo = modelo_de(&q)?;
    Ok(Json(serde_json::json!({
        "baixado": baixado(&modelo),
        "carregado": CARREGADO.try_lock().map(|g| g.is_some()).unwrap_or(true),
        "progresso": progresso(),
    })))
}

/// `GET /api/ditado/nativo/placas`: as placas de vídeo que o motor do ditado enxerga.
pub async fn api_placas() -> R {
    Ok(Json(serde_json::json!(bloqueando(|| Ok(voz::placas(&pasta_voz()))).await?)))
}

/// `POST /api/ditado/nativo/baixar?repo=`: começa a baixar (o andamento em `GET /api/ditado/nativo`).
pub async fn api_baixar(Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    baixar(&modelo_de(&q)?);
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// `DELETE /api/ditado/nativo?repo=`
pub async fn api_apagar(Query(q): Query<std::collections::HashMap<String, String>>) -> R {
    let modelo = modelo_de(&q)?;
    bloqueando(move || apagar(&modelo.repo)).await?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct PedidoPrazo {
    pub descarregar_min: Option<i64>,
}

/// `POST /api/ditado/nativo/prazo`: atualiza o prazo de ociosidade do watchdog (em minutos),
/// mesmo quando o modelo já está carregado na memória.
pub async fn api_prazo(Json(p): Json<PedidoPrazo>) -> R {
    aplicar_descarregar_min(p.descarregar_min);
    Ok(Json(serde_json::json!({ "ok": true })))
}

/// `POST /api/ditado/nativo/inicio?repo=&arquivo=&idioma=&onde=gpu|cpu&recarregar=1&descarregar_min=`: onde o modelo ficou.
pub async fn api_inicio(
    Query(q): Query<std::collections::HashMap<String, String>>,
    corpo: axum::body::Bytes,
) -> RTela {
    // antes de qualquer coisa: com o Companion ditando, a tela não recarrega nem zera o motor dele
    tela_pode_usar()?;
    let modelo = modelo_de(&q)?;
    let idioma = q.get("idioma").cloned().unwrap_or_else(|| "auto".into());
    let recarregar = q.get("recarregar").is_some_and(|v| v == "1");
    let na_placa = q.get("onde").is_none_or(|v| v != "cpu");
    let descarregar_min = q
        .get("descarregar_min")
        .and_then(|v| v.parse::<i64>().ok())
        .or_else(|| {
            (!corpo.is_empty())
                .then(|| serde_json::from_slice::<PedidoPrazo>(&corpo).ok().and_then(|p| p.descarregar_min))
                .flatten()
        });
    aplicar_descarregar_min(descarregar_min);
    Ok(Json(bloqueando_tela(move || comecar(&modelo, &idioma, na_placa, recarregar)).await?))
}

/// `POST /api/ditado/nativo/audio` (corpo: f32 little-endian, 16 kHz, mono): o texto inteiro até aqui.
pub async fn api_audio(corpo: axum::body::Bytes) -> RTela {
    tela_pode_usar()?;
    let audio: Vec<f32> = corpo.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let (texto, motor) = bloqueando_tela(move || aceitar(&audio)).await?;
    Ok(Json(serde_json::json!({ "texto": texto, "motor": motor })))
}

/// `POST /api/ditado/nativo/fim`: o texto inteiro.
pub async fn api_fim() -> RTela {
    tela_pode_usar()?;
    let texto = bloqueando_tela(terminar).await?;
    Ok(Json(serde_json::json!({ "texto": texto })))
}

/// `POST /api/ditado/nativo/descarregar`: tira o modelo da memória; `ocupado` se alguma janela está ditando.
pub async fn api_descarregar() -> R {
    let saiu = bloqueando(|| Ok(descarregar())).await?;
    Ok(Json(serde_json::json!({ "ok": saiu, "ocupado": !saiu })))
}

#[cfg(test)]
mod testes {
    use super::*;
    use std::sync::Arc;

    static TESTE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn escolhe_o_melhor_modelo_nativo_baixado() {
        let cohere = modelo_cohere();
        let nemotron = modelo_nemotron();
        assert_eq!(escolher_modelo_nativo(|_| false), None, "nenhum baixado: o celular cai no reconhecedor dele");
        assert_eq!(escolher_modelo_nativo(|m| *m == cohere), Some((cohere.clone(), true)), "Cohere roda na placa");
        assert_eq!(escolher_modelo_nativo(|m| *m == nemotron), Some((nemotron.clone(), false)), "Nemotron, no processador");
        assert_eq!(escolher_modelo_nativo(|_| true), Some((cohere, true)), "com os dois, o Cohere");
        // um modelo que não existe no disco nunca conta como baixado
        assert!(!baixado(&Modelo { repo: "x/y".into(), arquivo: Some("nao-existe.gguf".into()) }));
    }

    /// As constantes do Cohere e o catálogo `modelos-ditado.json` (raiz do repositório) seguem iguais.
    #[test]
    fn modelos_nativos_batem_com_o_catalogo() {
        let caminho = Path::new(env!("CARGO_MANIFEST_DIR")).join("../modelos-ditado.json");
        let Ok(texto) = std::fs::read_to_string(&caminho) else { return };
        let cat: serde_json::Value = serde_json::from_str(&texto).unwrap();
        let acha = |repo: &str| cat["modelos"].as_array().unwrap().iter().find(|m| m["repo"] == repo).cloned();
        let c = acha(REPO_COHERE).expect("o Cohere está no catálogo");
        assert_eq!((c["motor"].clone(), c["arquivo"].clone()), (serde_json::json!("transcribe"), serde_json::json!(ARQUIVO_COHERE)));
        let n = acha(REPO_NEMOTRON).expect("o Nemotron está no catálogo");
        assert_eq!(n["motor"], serde_json::json!("streaming"));
    }

    #[test]
    fn idioma_do_companion_vira_o_que_o_motor_entende() {
        for (entra, sai) in [
            (Some("pt"), "pt-BR"), (Some("PT"), "pt-BR"), (Some(" pt-br "), "pt-BR"), (Some("pt-PT"), "pt-PT"),
            (Some("en"), "en-US"), (Some("es"), "es-ES"), (Some("fr"), "fr-FR"), (Some("de"), "de-DE"),
            (Some("it"), "it-IT"), (Some("ja"), "auto"), (Some(""), "auto"), (None, "auto"),
        ] {
            assert_eq!(idioma_do_companion(entra), sai, "{entra:?}");
        }
        assert_eq!(lang_id(idioma_do_companion(Some("pt"))), 12);
    }

    #[test]
    fn sessao_externa_segura_o_modelo_e_cancelar_solta() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let descarregado = Arc::new(AtomicBool::new(false));
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        *CARREGADO.lock().unwrap() = Some(Carregado {
            modelo: Modelo { repo: "teste/externa".into(), arquivo: Some("m.gguf".into()) },
            na_placa: false,
            motor: Motor::Simulado(TestMotor(descarregado.clone())),
        });
        aplicar_descarregar_min(Some(5));
        reter_modelo(true);
        *ULTIMO_USO.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(3600));
        assert!(!descarregar(), "a sessão do Companion segura o modelo, mesmo parada");
        assert!(!descarregar_se_ocioso(), "o vigia também respeita");
        assert!(!descarregado.load(Ordering::Acquire));

        cancelar();
        assert!(!SESSAO_EXTERNA.load(Ordering::Acquire));
        assert!(!tela_ditando());
        assert!(CARREGADO.lock().unwrap().is_some(), "cancelar deixa o modelo carregado, limpo");
        *ULTIMO_USO.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(3600));
        assert!(descarregar_se_ocioso(), "solta, volta a poder sair da memória");
        assert!(descarregado.load(Ordering::Acquire));
        definir_prazo_ocioso(None);
    }

    #[test]
    fn o_modelo_fica_enquanto_alguem_dita() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!em_uso(None), "ninguém ditou");
        assert!(em_uso(Some(Instant::now())), "acabou de chegar áudio");
        // ditado largado no meio (a janela fechou): depois de um tempo o modelo pode sair
        assert!(!em_uso(Instant::now().checked_sub(ABANDONADO)));

        *ULTIMO_AUDIO_TELA.lock().unwrap() = Some(Instant::now());
        assert!(!descarregar(), "outra janela está ditando");
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        assert!(descarregar());
        // sem modelo, a tela recebe um erro que diz o que houve (e recomeça o ditado)
        assert_eq!(aceitar(&[0.0; 10]).unwrap_err(), SEM_MODELO);
    }

    #[test]
    fn watchdog_respeita_atividade_e_descarrega_quando_ocioso() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let descarregado = Arc::new(AtomicBool::new(false));
        *PRAZO_CONFIGURADO.lock().unwrap() = Some(Duration::from_millis(80));
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        *CARREGADO.lock().unwrap() = Some(Carregado {
            modelo: Modelo { repo: "teste/modelo".into(), arquivo: Some("m.gguf".into()) },
            na_placa: true,
            motor: Motor::Simulado(TestMotor(descarregado.clone())),
        });
        registrar_uso();

        // 1) durante uma transcrição ativa (EM_TRANSCRICAO > 0), o watchdog não pode descarregar
        let ativo = EmTranscricao::entrar();
        garantir_vigia();
        std::thread::sleep(Duration::from_millis(160));
        assert!(!descarregado.load(Ordering::Acquire), "não deve descarregar durante transcrição ativa");
        assert!(CARREGADO.lock().unwrap().is_some());
        drop(ativo);

        // 2) enquanto um ditado em streaming está recebendo áudio, também não pode descarregar
        *ULTIMO_AUDIO_TELA.lock().unwrap() = Some(Instant::now());
        std::thread::sleep(Duration::from_millis(140));
        assert!(!descarregado.load(Ordering::Acquire), "não deve descarregar enquanto o ditado recebe áudio");

        // 3) terminou o ditado e ficou ocioso além do prazo: o watchdog descarrega sozinho
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        registrar_uso();
        let inicio = Instant::now();
        while !descarregado.load(Ordering::Acquire) && inicio.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(descarregado.load(Ordering::Acquire), "watchdog deveria ter descarregado após o prazo ocioso");
        assert!(CARREGADO.lock().unwrap().is_none());

        // limpa o estado de teste
        definir_prazo_ocioso(None);
        assert!(deve_descarregar_ocioso(
            Instant::now(),
            Instant::now().checked_sub(Duration::from_secs(601)),
            Some(OCIOSO_PADRAO),
        ));
        assert!(!deve_descarregar_ocioso(
            Instant::now(),
            Instant::now().checked_sub(Duration::from_secs(601)),
            None,
        ));
    }

    #[test]
    fn descarregar_se_ocioso_revalida_sob_lock_e_respeita_descarregar_min() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let descarregado = Arc::new(AtomicBool::new(false));
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        *CARREGADO.lock().unwrap() = Some(Carregado {
            modelo: Modelo { repo: "teste/toctou".into(), arquivo: Some("m.gguf".into()) },
            na_placa: false,
            motor: Motor::Simulado(TestMotor(descarregado.clone())),
        });

        // 0 min = nunca descarregar
        aplicar_descarregar_min(Some(0));
        assert_eq!(prazo_ocioso(), None);
        *ULTIMO_USO.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(3600));
        assert!(!descarregar_se_ocioso(), "prazo 0 não deve descarregar");
        assert!(!descarregado.load(Ordering::Acquire));

        // 5 min = 300 s; se ULTIMO_USO foi renovado logo antes do lock, não descarrega
        aplicar_descarregar_min(Some(5));
        assert_eq!(prazo_ocioso(), Some(Duration::from_secs(300)));
        registrar_uso();
        assert!(!descarregar_se_ocioso(), "uso recente revalidado sob lock não deve descarregar");
        assert!(!descarregado.load(Ordering::Acquire));

        // Com ULTIMO_USO expirado, descarrega atomicamente
        *ULTIMO_USO.lock().unwrap() = Instant::now().checked_sub(Duration::from_secs(301));
        assert!(descarregar_se_ocioso(), "ocioso expirado deve descarregar");
        assert!(descarregado.load(Ordering::Acquire));
        assert!(CARREGADO.lock().unwrap().is_none());

        definir_prazo_ocioso(None);
    }

    fn carregar_simulado(repo: &str) -> (Modelo, Arc<AtomicBool>) {
        let descarregado = Arc::new(AtomicBool::new(false));
        let modelo = Modelo { repo: repo.into(), arquivo: Some("m.gguf".into()) };
        *CARREGADO.lock().unwrap() = Some(Carregado {
            modelo: modelo.clone(),
            na_placa: false,
            motor: Motor::Simulado(TestMotor(descarregado.clone())),
        });
        (modelo, descarregado)
    }

    #[test]
    fn o_ciclo_do_companion_nunca_parece_a_tela_ditando() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        reter_modelo(false);
        let (modelo, _) = carregar_simulado("teste/companion");
        let m = MotorNativo;

        m.comecar(&modelo, "auto", false).unwrap();
        assert!(SESSAO_EXTERNA.load(Ordering::Acquire), "o começo do Companion já retém o modelo");
        assert!(!tela_ditando(), "começar pelo Companion não marca a tela");
        m.aceitar(&[0.0; 16]).unwrap();
        assert!(!tela_ditando(), "áudio do Companion não marca a tela");
        // cancela e reabre na hora (o celular reconectou): nada de falso "em uso na tela do app"
        m.cancelar();
        assert!(!SESSAO_EXTERNA.load(Ordering::Acquire));
        assert!(!m.ocupado_pela_tela());
        m.comecar(&modelo, "auto", false).expect("reabrir logo depois de cancelar não é ditado_ocupado");
        m.terminar().unwrap();
        assert!(!SESSAO_EXTERNA.load(Ordering::Acquire));
        assert!(!tela_ditando());

        // com a tela ditando de verdade, o Companion é que fica de fora
        comecar(&modelo, "auto", false, false).unwrap();
        assert!(tela_ditando());
        assert_eq!(m.comecar(&modelo, "auto", false).unwrap_err(), OCUPADO_TELA);
        assert!(!SESSAO_EXTERNA.load(Ordering::Acquire), "a recusa não retém nada");
        terminar().unwrap();
        assert!(!tela_ditando());
        *CARREGADO.lock().unwrap() = None;
    }

    #[test]
    fn a_tela_nao_atropela_uma_sessao_do_companion() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *ULTIMO_AUDIO_TELA.lock().unwrap() = None;
        let (modelo, descarregado) = carregar_simulado("teste/atropelo");
        MotorNativo.comecar(&modelo, "auto", false).unwrap();
        // nem recarregar, nem intercalar áudio, nem fechar a fala do celular
        assert_eq!(comecar(&modelo, "auto", false, true).unwrap_err(), OCUPADO_COMPANION);
        assert!(!descarregado.load(Ordering::Acquire), "o recarregar da tela não jogou fora o modelo do Companion");
        assert_eq!(aceitar(&[0.0; 4]).unwrap_err(), OCUPADO_COMPANION);
        assert_eq!(terminar().unwrap_err(), OCUPADO_COMPANION);
        assert!(!tela_ditando());
        MotorNativo.cancelar();
        comecar(&modelo, "auto", false, false).expect("solto pelo Companion, a tela volta a poder");
        terminar().unwrap();
        *CARREGADO.lock().unwrap() = None;
    }

    #[test]
    fn api_da_tela_responde_409_com_o_companion_ditando() {
        use axum::response::IntoResponse;
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (_, descarregado) = carregar_simulado("teste/api409");
        definir_prazo_ocioso(None);
        reter_modelo(true);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let q = std::collections::HashMap::from([("repo".to_string(), "teste/api409".to_string())]);
        let inicio = rt.block_on(api_inicio(Query(q), axum::body::Bytes::from_static(b"{\"descarregar_min\":0}")));
        let er = inicio.unwrap_err();
        assert!(matches!(er, ErroTela::Ocupado), "{er:?}");
        assert_eq!(er.into_response().status(), axum::http::StatusCode::CONFLICT);
        assert_eq!(*PRAZO_CONFIGURADO.lock().unwrap(), None, "a recusa vem antes de mexer em qualquer coisa");
        let audio = rt.block_on(api_audio(axum::body::Bytes::from(vec![0u8; 16])));
        assert!(matches!(audio, Err(ErroTela::Ocupado)));
        assert!(matches!(rt.block_on(api_fim()), Err(ErroTela::Ocupado)));
        assert!(CARREGADO.lock().unwrap().is_some() && !descarregado.load(Ordering::Acquire));
        reter_modelo(false);
        *CARREGADO.lock().unwrap() = None;
    }

    #[test]
    fn apagar_solta_a_retencao() {
        let _seq = TESTE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        carregar_simulado("teste/apagar");
        reter_modelo(true);
        apagar("teste-que-nao-existe/apagar").unwrap();
        assert!(CARREGADO.lock().unwrap().is_none());
        assert!(!SESSAO_EXTERNA.load(Ordering::Acquire), "sem modelo, nada fica retido");
    }
}
