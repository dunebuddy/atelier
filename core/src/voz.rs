//! Ditado na placa de vídeo: o transcribe.cpp (ggml, MIT) com Vulkan, que serve para NVIDIA, AMD e Intel, e com o
//! processador de reserva. A tela do Linux (WebKitGTK) não tem WebGPU; aqui a placa é usada direto.
//!
//! O motor roda num **processo à parte** (`atelier-mcp voz ...`): se o driver da placa derrubar o processo ou travar,
//! o app e as conversas continuam, e o ditado recomeça sozinho (de novo na placa; se cair outra vez, no processador).
//! Encerrar o processo também devolve toda a memória, a da placa inclusive.
//!
//! O modelo (Cohere Transcribe) não é de streaming, mas transcreve 10 s de fala em ~0,1 s na placa. Então o texto ao
//! vivo sai relendo, a cada meio segundo, o trecho aberto da fala: o texto se corrige enquanto você fala. O trecho
//! fecha numa pausa (ou no ponto mais quieto, se a pausa não vem) para o custo não crescer com o ditado.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A versão é presa: a interface C do transcribe.cpp muda entre versões 0.x.
pub const VERSAO: &str = "0.6.0";

/// O pacote pronto deste sistema, com o sha256 publicado na release.
pub fn pacote() -> Option<(&'static str, &'static str)> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(("transcribe-native-0.6.0-linux-x86_64-cpu-vulkan.tar.gz", "6c5825c73f98f7413c66450fabb31e9c3213434f9491356aa78e09ea8964da6d"))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some(("transcribe-native-0.6.0-linux-aarch64-cpu-vulkan.tar.gz", "22f68478b923c78cb3a9bd2e7a014dc3f978397db81cffc379d47c53299184f4"))
    } else {
        None
    }
}

const BIBLIOTECA: &str = if cfg!(windows) { "transcribe.dll" } else { "libtranscribe.so" };

pub fn biblioteca(pasta: &Path) -> PathBuf {
    pasta.join(BIBLIOTECA)
}

// ---------- o processo do motor (filho): a interface C do transcribe.h 0.6.0 ----------

#[repr(C)]
struct InfoPlaca {
    struct_size: u64,
    name: *const c_char,
    description: *const c_char,
    kind: *const c_char,
    device_id: *const c_char,
    memory_total: u64,
    memory_free: u64,
    device_type: c_int,
    device_uuid: *const c_char,
}

#[repr(C)]
struct ParamsModelo {
    struct_size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct ParamsSessao {
    struct_size: u64,
    n_threads: c_int,
    kv_type: c_int,
    n_ctx: i32,
}

const AUTO: c_int = 0;
const CPU: c_int = 1;
const TIPO_GPU: c_int = 1;
const TIPO_INTEGRADA: c_int = 2;
// o texto veio, mas o modelo cortou ou começou a se repetir: melhor mostrar o que saiu do que falhar
const CORTADO: c_int = 18;
const REPETIU: c_int = 19;
const CURTO: c_int = 21;

struct Biblioteca(libloading::Library);

impl Biblioteca {
    fn abrir(pasta: &Path) -> Result<Self, String> {
        let arq = biblioteca(pasta);
        // SAFETY: é a biblioteca do pacote oficial, conferida pelo sha256 ao baixar
        let b = Biblioteca(unsafe { libloading::Library::new(&arq) }.map_err(|e| format!("não carreguei {}: {e}", arq.display()))?);
        // a interface tem de ser a que os structs acima descrevem (ids do transcribe_abi_struct)
        for (id, nosso) in [(0, size_of::<ParamsModelo>()), (1, size_of::<ParamsSessao>()), (13, size_of::<InfoPlaca>())] {
            // SAFETY: assinatura do transcribe.h
            let deles = unsafe { b.f::<unsafe extern "C" fn(c_int) -> usize>("transcribe_abi_struct_size")?(id) };
            if deles != nosso {
                return Err(format!("a biblioteca de ditado não é a esperada (struct {id}: {deles} e não {nosso})"));
            }
        }
        let dir = CString::new(pasta.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: idem
        b.ok(unsafe { b.f::<unsafe extern "C" fn(*const c_char) -> c_int>("transcribe_init_backends")?(dir.as_ptr()) })?;
        Ok(b)
    }

    /// SAFETY: quem chama diz a assinatura certa, a do transcribe.h.
    unsafe fn f<T: Copy>(&self, nome: &str) -> Result<T, String> {
        unsafe { self.0.get::<T>(nome.as_bytes()) }.map(|s| *s).map_err(|e| e.to_string())
    }

    fn ok(&self, status: c_int) -> Result<(), String> {
        if status == 0 {
            return Ok(());
        }
        // SAFETY: devolve um texto fixo da biblioteca
        Err(texto_c(unsafe { self.f::<unsafe extern "C" fn(c_int) -> *const c_char>("transcribe_status_string")?(status) }))
    }

    fn info(&self, placa: *mut c_void) -> Result<InfoPlaca, String> {
        // SAFETY: struct zerado e iniciado pela própria biblioteca, com o tamanho já conferido
        unsafe {
            let mut i: InfoPlaca = std::mem::zeroed();
            self.f::<unsafe extern "C" fn(*mut InfoPlaca)>("transcribe_device_info_init")?(&mut i);
            self.ok(self.f::<unsafe extern "C" fn(*mut c_void, *mut InfoPlaca) -> c_int>("transcribe_device_get_info")?(placa, &mut i))?;
            Ok(i)
        }
    }

    /// As placas de vídeo, da melhor para a pior: a dedicada antes da integrada, a de mais memória antes.
    fn placas(&self) -> Result<Vec<(*mut c_void, InfoPlaca)>, String> {
        // SAFETY: assinaturas do transcribe.h; os índices vão até a contagem
        let mut l: Vec<_> = unsafe {
            let n = self.f::<unsafe extern "C" fn() -> c_int>("transcribe_device_count")?();
            let pegar = self.f::<unsafe extern "C" fn(c_int) -> *mut c_void>("transcribe_device_get")?;
            (0..n).map(|i| pegar(i)).filter_map(|p| Some((p, self.info(p).ok()?))).collect()
        };
        l.retain(|(_, i)| i.device_type == TIPO_GPU || i.device_type == TIPO_INTEGRADA);
        l.sort_by_key(|(_, i)| (i.device_type, std::cmp::Reverse(i.memory_total)));
        Ok(l)
    }
}

fn texto_c(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a biblioteca devolve textos terminados em zero, válidos até a próxima chamada; aqui já viram cópia
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

struct Sessao {
    b: Biblioteca,
    sessao: *mut c_void,
}

impl Sessao {
    /// Carrega o modelo e já roda uma vez: a primeira conta na placa compila os programas dela (~0,6 s).
    fn abrir(pasta: &Path, modelo: &Path, na_placa: bool) -> Result<(Self, Value), String> {
        let b = Biblioteca::abrir(pasta)?;
        let placa = if na_placa { Some(b.placas()?.into_iter().next().ok_or("não achei placa de vídeo com Vulkan")?) } else { None };
        let caminho = CString::new(modelo.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: structs iniciados pela biblioteca (tamanhos conferidos) e ponteiros válidos durante as chamadas. O
        // modelo e a sessão vivem até o processo acabar
        let sessao = unsafe {
            let mut pm: ParamsModelo = std::mem::zeroed();
            b.f::<unsafe extern "C" fn(*mut ParamsModelo)>("transcribe_model_load_params_init")?(&mut pm);
            pm.backend = if na_placa { AUTO } else { CPU };
            pm.device = placa.as_ref().map(|p| p.0).unwrap_or(std::ptr::null_mut());
            let mut m: *mut c_void = std::ptr::null_mut();
            b.ok(b.f::<unsafe extern "C" fn(*const c_char, *const ParamsModelo, *mut *mut c_void) -> c_int>("transcribe_model_load_file")?(caminho.as_ptr(), &pm, &mut m))?;
            let mut ps: ParamsSessao = std::mem::zeroed();
            b.f::<unsafe extern "C" fn(*mut ParamsSessao)>("transcribe_session_params_init")?(&mut ps);
            ps.n_threads = crate::ditado::threads() as c_int;
            let mut s: *mut c_void = std::ptr::null_mut();
            b.ok(b.f::<unsafe extern "C" fn(*mut c_void, *const ParamsSessao, *mut *mut c_void) -> c_int>("transcribe_session_init")?(m, &ps, &mut s))?;
            s
        };
        let s = Sessao { b, sessao };
        s.transcrever(&vec![0.0; 2 * TAXA])?;
        let memoria = match &placa {
            Some((p, antes)) => s.b.info(*p).ok().map(|d| antes.memory_free.saturating_sub(d.memory_free)),
            None => memoria_do_processo(),
        };
        let info = json!({
            "onde": if na_placa { "gpu" } else { "cpu" },
            "placa": placa.map(|(_, i)| texto_c(i.description)),
            "memoria_mb": memoria.filter(|m| *m > 0).map(|m| m >> 20),
        });
        Ok((s, info))
    }

    fn transcrever(&self, audio: &[f32]) -> Result<String, String> {
        // SAFETY: o áudio vale durante a chamada; params nulo = padrão (idioma detectado, com pontuação)
        unsafe {
            let st = self.b.f::<unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const c_void) -> c_int>("transcribe_run")?(self.sessao, audio.as_ptr(), audio.len() as c_int, std::ptr::null());
            match st {
                CURTO => return Ok(String::new()),
                CORTADO | REPETIU => {}
                _ => self.b.ok(st)?,
            }
            Ok(texto_c(self.b.f::<unsafe extern "C" fn(*mut c_void) -> *const c_char>("transcribe_full_text")?(self.sessao)))
        }
    }
}

/// A memória residente deste processo (no processador, o modelo mora nela).
fn memoria_do_processo() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb: u64 = s.lines().find_map(|l| l.strip_prefix("VmRSS:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb << 10)
}

// Entre os dois processos: um byte de tipo, o tamanho (u32) e o conteúdo. Pela entrada, A (áudio, f32); pela saída,
// P (pronto, JSON), T (texto) ou E (erro).
fn escrever(s: &mut impl Write, tipo: u8, dados: &[u8]) -> std::io::Result<()> {
    s.write_all(&[tipo])?;
    s.write_all(&(dados.len() as u32).to_le_bytes())?;
    s.write_all(dados)?;
    s.flush()
}

fn ler(e: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut cab = [0u8; 5];
    e.read_exact(&mut cab)?;
    let mut dados = vec![0; u32::from_le_bytes([cab[1], cab[2], cab[3], cab[4]]) as usize];
    e.read_exact(&mut dados)?;
    Ok((cab[0], dados))
}

/// `atelier-mcp voz placas <biblioteca>`: as placas, em JSON. `atelier-mcp voz gpu|cpu <biblioteca> <modelo>`: carrega
/// e responde até a entrada fechar (o app saiu ou descarregou).
pub fn servir(args: &[String]) {
    let pasta = PathBuf::from(args.get(1).map(String::as_str).unwrap_or(""));
    let modo = args.first().map(String::as_str).unwrap_or("");
    if modo == "placas" {
        let l: Vec<Value> = Biblioteca::abrir(&pasta).and_then(|b| b.placas()).unwrap_or_default().iter()
            .map(|(_, i)| json!({ "nome": texto_c(i.description), "vram_mb": i.memory_total >> 20, "dedicada": i.device_type == TIPO_GPU }))
            .collect();
        println!("{}", json!(l));
        return;
    }
    let mut saida = std::io::stdout().lock();
    let s = match Sessao::abrir(&pasta, Path::new(args.get(2).map(String::as_str).unwrap_or("")), modo == "gpu") {
        Ok((s, info)) => {
            let _ = escrever(&mut saida, b'P', info.to_string().as_bytes());
            s
        }
        Err(e) => {
            let _ = escrever(&mut saida, b'E', e.as_bytes());
            return;
        }
    };
    let mut entrada = std::io::stdin().lock();
    while let Ok((_, dados)) = ler(&mut entrada) {
        let audio: Vec<f32> = dados.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let r = match s.transcrever(&audio) {
            Ok(t) => escrever(&mut saida, b'T', t.as_bytes()),
            Err(e) => escrever(&mut saida, b'E', e.as_bytes()),
        };
        if r.is_err() {
            return;
        }
    }
}

// ---------- o lado do app ----------

/// O `atelier-mcp` ao lado do app, da mesma versão (no AppImage, o de dentro da imagem).
fn executavel() -> PathBuf {
    std::env::var_os("ATELIER_MCP").map(PathBuf::from).unwrap_or_else(crate::integracoes::servidor_ao_lado)
}

fn comando(args: &[&std::ffi::OsStr]) -> Command {
    let mut c = Command::new(executavel());
    crate::sistema::ambiente_limpo(&mut c);
    c.arg("voz").args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// As placas de vídeo que o motor enxerga (vazio se ele ainda não foi baixado).
pub fn placas(pasta: &Path) -> Vec<Value> {
    if !biblioteca(pasta).is_file() {
        return vec![];
    }
    comando(&["placas".as_ref(), pasta.as_os_str()]).stderr(Stdio::null()).output().ok()
        .and_then(|s| serde_json::from_slice(&s.stdout).ok()).unwrap_or_default()
}

struct Processo {
    filho: Child,
    entrada: ChildStdin,
    saida: Receiver<(u8, Vec<u8>)>,
}

impl Processo {
    fn abrir(pasta: &Path, modelo: &Path, na_placa: bool) -> Result<(Self, Value), String> {
        let registro = std::fs::File::create(pasta.join("motor.log")).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
        let mut filho = comando(&[if na_placa { "gpu" } else { "cpu" }.as_ref(), pasta.as_os_str(), modelo.as_os_str()])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(registro).spawn()
            .map_err(|e| format!("não abri o motor do ditado ({}): {e}", executavel().display()))?;
        let entrada = filho.stdin.take().ok_or("sem entrada")?;
        let mut fonte = filho.stdout.take().ok_or("sem saída")?;
        let (manda, saida) = channel();
        std::thread::spawn(move || while let Ok(m) = ler(&mut fonte) { if manda.send(m).is_err() { break } });
        let p = Processo { filho, entrada, saida };
        // do disco frio, o modelo leva alguns segundos
        let info = p.esperar(Duration::from_secs(90))?;
        Ok((p, serde_json::from_str(&info).map_err(|e| e.to_string())?))
    }

    fn esperar(&self, limite: Duration) -> Result<String, String> {
        match self.saida.recv_timeout(limite) {
            Ok((b'E', d)) => Err(String::from_utf8_lossy(&d).into_owned()),
            Ok((_, d)) => Ok(String::from_utf8_lossy(&d).into_owned()),
            Err(RecvTimeoutError::Timeout) => Err("o motor do ditado parou de responder".into()),
            Err(RecvTimeoutError::Disconnected) => Err("o motor do ditado caiu".into()),
        }
    }

    fn transcrever(&mut self, audio: &[f32]) -> Result<String, String> {
        let bytes: Vec<u8> = audio.iter().flat_map(|x| if x.is_finite() { *x } else { 0.0 }.to_le_bytes()).collect();
        escrever(&mut self.entrada, b'A', &bytes).map_err(|_| "o motor do ditado caiu")?;
        self.esperar(Duration::from_secs(40))
    }
}

impl Drop for Processo {
    fn drop(&mut self) {
        let _ = self.filho.kill();
        let _ = self.filho.wait();
    }
}

/// O motor com recuperação: caiu, abre de novo no mesmo lugar; caiu outra vez na placa, passa para o processador.
struct Motor {
    pasta: PathBuf,
    modelo: PathBuf,
    processo: Option<Processo>,
    na_placa: bool,
    quedas: u32,
    /// rodou na placa e caiu no meio de um ditado
    caiu_da_placa: bool,
    info: Value,
}

impl Motor {
    fn abrir(pasta: &Path, modelo: &Path, na_placa: bool) -> Result<Self, String> {
        let mut m = Motor { pasta: pasta.into(), modelo: modelo.into(), processo: None, na_placa, quedas: 0, caiu_da_placa: false, info: Value::Null };
        m.subir()?;
        Ok(m)
    }

    fn subir(&mut self) -> Result<(), String> {
        self.processo = None;
        let (p, info) = match Processo::abrir(&self.pasta, &self.modelo, self.na_placa) {
            Err(e) if self.na_placa => {
                eprintln!("atelier: o ditado não subiu na placa de vídeo: {e}");
                self.na_placa = false;
                let (p, mut info) = Processo::abrir(&self.pasta, &self.modelo, false)?;
                info["aviso"] = json!(e);
                (p, info)
            }
            r => r?,
        };
        self.processo = Some(p);
        self.info = info;
        Ok(())
    }

    /// A leitura final de um trecho. Em fala corrida e comprida o modelo às vezes larga a pontuação; em pedaço menor,
    /// não: aí lê de novo em duas metades (medido: volta a pontuação e o acerto fica igual).
    fn ler_bem(&mut self, audio: &[f32], vezes: u32) -> Result<String, String> {
        let t = self.transcrever(audio)?.trim().to_string();
        if vezes == 0 || audio.len() < 8 * TAXA || !sem_pontuacao(&t) {
            return Ok(t);
        }
        let n = audio.len();
        let (a, b) = audio.split_at(ponto_quieto(audio, n * 3 / 10, n * 7 / 10));
        let metades = format!("{} {}", self.ler_bem(a, vezes - 1)?, self.ler_bem(b, vezes - 1)?);
        Ok(if pontos(&metades) > pontos(&t) { metades.trim().to_string() } else { t })
    }

    fn transcrever(&mut self, audio: &[f32]) -> Result<String, String> {
        loop {
            let motivo = match self.processo.as_mut() {
                Some(p) => match p.transcrever(audio) {
                    Ok(t) => return Ok(t),
                    Err(e) => e,
                },
                None => "o motor do ditado não está aberto".into(),
            };
            self.quedas += 1;
            eprintln!("atelier: ditado, queda {}: {motivo}", self.quedas);
            let trocou = self.na_placa && self.quedas >= 2;
            if !self.na_placa && self.quedas >= 4 {
                self.processo = None;
                return Err(motivo);
            }
            if trocou {
                self.na_placa = false;
                self.caiu_da_placa = true;
            }
            self.subir()?;
            if trocou {
                self.info["aviso"] = json!(motivo);
            }
        }
    }
}

/// Um texto de bom tamanho quase sem pontuação.
fn sem_pontuacao(t: &str) -> bool {
    let n = t.chars().count();
    n >= 100 && pontos(t) * 100 < n
}

fn pontos(t: &str) -> usize {
    t.chars().filter(|c| ".,?!:;".contains(*c)).count()
}

const TAXA: usize = 16_000;
const QUADRO: usize = TAXA / 50;
/// menos que isto, o modelo chuta (até em outro idioma)
const MINIMO: usize = TAXA * 3 / 2;
/// de quanto em quanto áudio novo o trecho é relido
const PASSO: usize = TAXA / 2;
/// a partir daqui, uma pausa fecha o trecho; sem pausa, fecha no limite
const PODE_FECHAR: usize = 18 * TAXA;
const LIMITE: usize = 30 * TAXA;
const PAUSA: usize = TAXA / 2;
/// de um silêncio comprido só isto vai para o modelo
const SILENCIO: usize = TAXA;

/// A fala separada em trechos, sem o motor (para poder testar): o que entrou e ainda não fechou.
#[derive(Default)]
struct Trecho {
    audio: Vec<f32>,
    /// menos de um quadro, esperando o resto
    resto: Vec<f32>,
    /// quanto do fim de `audio` é silêncio
    quieto: usize,
    /// o ruído do ambiente: cai na hora, sobe devagar
    chao: f32,
    /// veio voz depois da última leitura
    voz: bool,
}

fn nivel(q: &[f32]) -> f32 {
    (q.iter().map(|x| x * x).sum::<f32>() / q.len().max(1) as f32).sqrt()
}

impl Trecho {
    /// Entra mais áudio; devolve os trechos que fecharam, prontos para a leitura final.
    fn empurrar(&mut self, audio: &[f32]) -> Vec<Vec<f32>> {
        self.resto.extend_from_slice(audio);
        let tudo = std::mem::take(&mut self.resto);
        let mut fechados = vec![];
        let mut quadros = tudo.chunks_exact(QUADRO);
        for q in &mut quadros {
            let n = nivel(q);
            self.chao = n.min((self.chao * 1.005).max(0.0005));
            if n < (self.chao * 2.0).clamp(0.0015, 0.006) {
                // antes da primeira palavra ou depois de um segundo parado, o silêncio não entra
                if self.quieto < SILENCIO {
                    self.audio.extend_from_slice(q);
                    self.quieto += QUADRO;
                }
            } else {
                self.audio.extend_from_slice(q);
                self.quieto = 0;
                self.voz = true;
            }
            if self.audio.len() >= PODE_FECHAR && self.quieto >= PAUSA {
                fechados.push(std::mem::take(&mut self.audio));
                self.quieto = 0;
            } else if self.audio.len() >= LIMITE {
                let resto = self.audio.split_off(ponto_quieto(&self.audio, self.audio.len() - 8 * TAXA, self.audio.len()));
                fechados.push(std::mem::replace(&mut self.audio, resto));
            }
        }
        self.resto = quadros.remainder().to_vec();
        fechados
    }
}

/// O meio dos 200 ms mais quietos entre `de` e `ate`: é onde corta quando a pausa não vem.
fn ponto_quieto(a: &[f32], de: usize, ate: usize) -> usize {
    let janela = TAXA / 5;
    (de..ate.saturating_sub(janela)).step_by(QUADRO)
        .min_by(|x, y| nivel(&a[*x..x + janela]).total_cmp(&nivel(&a[*y..y + janela])))
        .map_or(ate, |i| i + janela / 2)
}

/// Um modelo carregado e o ditado em andamento nele.
pub struct AoVivo {
    motor: Motor,
    trecho: Trecho,
    fechado: Vec<String>,
    parcial: String,
    lido: usize,
    custo: Duration,
}

impl AoVivo {
    pub fn abrir(pasta: &Path, modelo: &Path, na_placa: bool) -> Result<Self, String> {
        Ok(AoVivo { motor: Motor::abrir(pasta, modelo, na_placa)?, trecho: Trecho::default(), fechado: vec![], parcial: String::new(), lido: 0, custo: Duration::ZERO })
    }

    /// Onde está rodando: `onde` (gpu ou cpu), `placa`, `memoria_mb` e `aviso` (por que saiu da placa).
    pub fn info(&self) -> &Value {
        &self.motor.info
    }

    /// Outro ditado com o mesmo modelo. Se ele tinha rodado na placa e caiu de lá no meio, tenta a placa de novo.
    pub fn recomecar(&mut self) -> Result<(), String> {
        self.trecho = Trecho::default();
        self.fechado.clear();
        self.parcial.clear();
        self.lido = 0;
        self.motor.quedas = 0;
        if let Some(i) = self.motor.info.as_object_mut() {
            i.remove("aviso");
        }
        if std::mem::take(&mut self.motor.caiu_da_placa) {
            self.motor.na_placa = true;
            self.motor.subir()?;
        }
        Ok(())
    }

    /// Mais áudio; devolve o texto inteiro até aqui (o fim dele ainda pode mudar).
    pub fn aceitar(&mut self, audio: &[f32]) -> Result<String, String> {
        for t in self.trecho.empurrar(audio) {
            let texto = self.motor.ler_bem(&t, 2)?;
            self.fechar_trecho(texto);
        }
        let novo = self.trecho.audio.len().saturating_sub(self.lido);
        // no processador reler custa mais: espaça, para a leitura não passar de um terço do tempo
        let passo = PASSO.max((self.custo.as_secs_f32() * 3.0 * TAXA as f32) as usize);
        if self.trecho.voz && novo >= passo && self.trecho.audio.len() >= MINIMO {
            self.reler()?;
        }
        Ok(self.texto())
    }

    fn reler(&mut self) -> Result<(), String> {
        let t = Instant::now();
        self.parcial = self.motor.transcrever(&self.trecho.audio)?.trim().to_string();
        self.custo = t.elapsed();
        self.lido = self.trecho.audio.len();
        self.trecho.voz = false;
        Ok(())
    }

    fn fechar_trecho(&mut self, texto: String) {
        let t = texto.trim();
        if !t.is_empty() {
            self.fechado.push(t.to_string());
        }
        self.parcial.clear();
        self.lido = 0;
    }

    /// Fim: lê o que ainda não foi lido e devolve o texto inteiro.
    pub fn fechar(&mut self) -> Result<String, String> {
        let resto = std::mem::take(&mut self.trecho.resto);
        self.trecho.audio.extend(resto);
        if self.trecho.voz || (!self.parcial.is_empty() && self.trecho.audio.len() > self.lido) {
            self.parcial = self.motor.ler_bem(&self.trecho.audio, 2)?;
            self.lido = self.trecho.audio.len();
            self.trecho.voz = false;
        }
        Ok(self.texto())
    }

    pub fn texto(&self) -> String {
        self.fechado.iter().map(String::as_str).chain([self.parcial.as_str()]).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn tom(segundos: f32, volume: f32) -> Vec<f32> {
        (0..(segundos * TAXA as f32) as usize).map(|i| (i as f32 * 0.2).sin() * volume).collect()
    }

    #[test]
    fn pausa_fecha_o_trecho_e_silencio_comprido_nao_entra() {
        let mut t = Trecho::default();
        assert!(t.empurrar(&tom(5.0, 0.1)).is_empty());
        // dez segundos parado: só um entra
        assert!(t.empurrar(&tom(10.0, 0.0)).is_empty());
        assert_eq!(t.audio.len(), 6 * TAXA);
        assert!(t.empurrar(&tom(13.0, 0.1)).is_empty(), "sem pausa ainda não fecha");
        let f = t.empurrar(&tom(1.0, 0.0));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].len(), 19 * TAXA + PAUSA);
    }

    #[test]
    fn sem_pausa_corta_no_ponto_mais_quieto_sem_perder_audio() {
        let mut t = Trecho::default();
        let mut a = tom(25.0, 0.1);
        a.extend(tom(0.2, 0.02));
        a.extend(tom(6.0, 0.1));
        let f = t.empurrar(&a);
        assert_eq!(f.len(), 1);
        assert!((f[0].len() as i64 - (25.1 * TAXA as f32) as i64).abs() <= QUADRO as i64, "{}", f[0].len());
        assert_eq!(f[0].len() + t.audio.len() + t.resto.len(), a.len());
    }

    #[test]
    fn voz_baixa_logo_de_cara_e_voz() {
        // sílabas: 200 ms de som, 60 ms quase nada
        let a: Vec<f32> = (0..40).flat_map(|_| [tom(0.2, 0.005), tom(0.06, 0.0005)].concat()).collect();
        let mut t = Trecho::default();
        t.empurrar(&a);
        assert!(t.voz);
        assert_eq!(t.audio.len() + t.resto.len(), a.len());
    }

    #[test]
    fn texto_comprido_sem_pontuacao_e_notado() {
        assert!(sem_pontuacao(&"palavra ".repeat(20)));
        assert!(!sem_pontuacao(&"palavra, outra. ".repeat(10)));
        assert!(!sem_pontuacao("uma frase curta"));
    }

    #[test]
    fn mensagem_entre_os_processos_vai_e_volta() {
        let mut v = vec![];
        escrever(&mut v, b'T', "olá".as_bytes()).unwrap();
        assert_eq!(ler(&mut v.as_slice()).unwrap(), (b'T', "olá".as_bytes().to_vec()));
    }
}
