//! O que os comandos do agente mudaram nos arquivos. A ferramenta de edição manda o diff; um `sed` ou um script no
//! terminal, não. Então, antes e depois de cada comando, olha o estado do git dos repositórios que ele cita (e o da
//! pasta da conversa) e compara.
//!
//! Só vale para arquivos dentro de um repositório git e que ele não ignora. Quem mexe no mesmo repositório enquanto o
//! comando roda entra junto: por isso estes diffs são `incerto` (o desfazer não toca neles).
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// Arquivo maior que isto conta como mudado, sem mostrar o conteúdo.
const MAIOR: u64 = 300_000;
/// Quanto de um diff fica guardado.
const TRECHO: usize = 40_000;
const REPOS: usize = 6;
/// Repositório com mais arquivos por gravar que isto, ou que demora mais que `DEMORA`, não é olhado.
const SUJOS: usize = 1500;
const DEMORA: Duration = Duration::from_millis(2500);

/// `None`: não é texto, ou é grande demais.
type Texto = Option<String>;

#[derive(Clone)]
struct Foto {
    quando: Option<SystemTime>,
    tamanho: u64,
    /// não está no último commit
    novo: bool,
    texto: Texto,
}

type Fotos = BTreeMap<String, Foto>;

#[derive(Default)]
pub struct Vigia {
    /// `None`: grande ou lento demais, não olha
    repos: HashMap<PathBuf, Option<Fotos>>,
    /// os comandos que rodam agora: o id e os repositórios de cada um
    abertos: HashMap<String, Vec<PathBuf>>,
}

fn git(raiz: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut c = Command::new("git");
    // sem tomar a trava do índice: o agente pode estar usando o git agora
    c.arg("-C").arg(raiz).args(args).env("GIT_OPTIONAL_LOCKS", "0").stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.output().ok().filter(|o| o.status.success()).map(|o| o.stdout)
}

fn em_texto(b: Vec<u8>) -> Texto {
    if b.len() as u64 > MAIOR { None } else { String::from_utf8(b).ok().filter(|s| !s.contains('\0')) }
}

/// Os arquivos por gravar do repositório. O que não mudou desde `antes` não é lido de novo.
fn fotografar(raiz: &Path, antes: Option<&Fotos>) -> Option<Fotos> {
    let inicio = Instant::now();
    let s = git(raiz, &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames"])?;
    if inicio.elapsed() > DEMORA {
        return None;
    }
    let l: Vec<&[u8]> = s.split(|b| *b == 0).filter(|x| x.len() > 3).collect();
    if l.len() > SUJOS {
        return None;
    }
    let mut f = Fotos::new();
    for x in l {
        let Ok(nome) = std::str::from_utf8(&x[3..]) else { continue };
        let p = raiz.join(nome);
        let m = std::fs::metadata(&p).ok();
        if m.as_ref().is_some_and(|m| m.is_dir()) {
            continue;
        }
        let (quando, tamanho) = (m.as_ref().and_then(|m| m.modified().ok()), m.as_ref().map_or(0, |m| m.len()));
        let texto = match (&m, antes.and_then(|a| a.get(nome))) {
            (_, Some(a)) if a.quando == quando && a.tamanho == tamanho => a.texto.clone(),
            (None, _) => Some(String::new()),
            (Some(_), _) if tamanho > MAIOR => None,
            _ => std::fs::read(&p).ok().and_then(em_texto),
        };
        f.insert(nome.to_string(), Foto { quando, tamanho, novo: &x[..2] == b"??" || x[0] == b'A', texto });
    }
    Some(f)
}

/// Os repositórios que um comando cita: pelos caminhos escritos nele e pela pasta em que roda.
fn repositorios(entrada: &Value, cwd: Option<&Path>) -> Vec<PathBuf> {
    fn textos(v: &Value, l: &mut Vec<String>) {
        match v {
            Value::String(s) => l.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| textos(x, l)),
            Value::Object(o) => o.values().for_each(|x| textos(x, l)),
            _ => {}
        }
    }
    let casa = dirs::home_dir();
    let mut pastas: Vec<PathBuf> = cwd.map(PathBuf::from).into_iter().collect();
    let mut l = vec![];
    textos(entrada, &mut l);
    for p in l.iter().flat_map(|t| t.split(|c: char| c.is_whitespace() || "\"'`;|&()<>=,".contains(c))).take(4000) {
        if !p.contains(['/', '\\']) {
            continue;
        }
        let resto = p.strip_prefix("~/").or(p.strip_prefix("$HOME/")).or(p.strip_prefix("${HOME}/"));
        let caminho = match (resto, &casa) {
            (Some(r), Some(c)) => c.join(r),
            _ if cfg!(windows) && p.len() > 2 && p.starts_with('/') && p.as_bytes()[2] == b'/' => PathBuf::from(format!("{}:{}", &p[1..2], &p[2..])),
            _ => match cwd { Some(d) => d.join(p), None => PathBuf::from(p) },
        };
        if caminho.is_absolute() && !pastas.contains(&caminho) && pastas.len() < 200 {
            pastas.push(caminho);
        }
    }
    let mut r: Vec<PathBuf> = vec![];
    for p in pastas {
        // a pasta do usuário inteira como repositório (dotfiles) fica de fora
        let raiz = p.ancestors().take_while(|a| Some(*a) != casa.as_deref()).find(|a| a.join(".git").exists());
        if let Some(x) = raiz.and_then(|x| x.canonicalize().ok()) {
            if !r.contains(&x) {
                r.push(x);
            }
        }
        if r.len() >= REPOS {
            break;
        }
    }
    r
}

/// Só o trecho que mudou, com três linhas em volta.
fn trecho(antes: &str, depois: &str) -> (String, String) {
    let (a, d): (Vec<&str>, Vec<&str>) = (antes.split_inclusive('\n').collect(), depois.split_inclusive('\n').collect());
    let comeco = a.iter().zip(&d).take_while(|(x, y)| x == y).count();
    let fim = a[comeco..].iter().rev().zip(d[comeco..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (de, sobra) = (comeco.saturating_sub(3), fim.saturating_sub(3));
    (a[de..a.len() - sobra].concat(), d[de..d.len() - sobra].concat())
}

fn diff(raiz: &Path, nome: &str, antes: Option<Texto>, depois: Texto) -> Option<Value> {
    if matches!((&antes, &depois), (Some(Some(a)), Some(d)) if a == d) {
        return None;
    }
    let caminho = raiz.join(nome).to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let (a, d) = match (antes, depois) {
        (None, Some(d)) => (None, d),
        (Some(Some(a)), Some(d)) => { let (a, d) = trecho(&a, &d); (Some(a), d) }
        // não é texto (ou é grande): mudou, e é só o que dá para dizer
        (None, None) => (None, String::new()),
        _ => (Some(String::new()), String::new()),
    };
    Some(json!({ "caminho": caminho, "antes": a.map(|a| super::cortar(&a, TRECHO)), "depois": super::cortar(&d, TRECHO), "incerto": true }))
}

impl Vigia {
    pub fn aberto(&self, id: &str) -> bool {
        self.abertos.contains_key(id)
    }

    /// Um comando começou.
    pub fn comecou(&mut self, id: &str, entrada: &Value, cwd: Option<&Path>) {
        // o aviso pode chegar com o comando já andando: o que mudou neste instante ainda conta como dele
        let agora = SystemTime::now() - Duration::from_millis(50);
        let repos = repositorios(entrada, cwd);
        for r in &repos {
            // outro comando já está sendo medido aqui: o ponto de partida é o dele
            if self.abertos.values().any(|l| l.contains(r)) {
                continue;
            }
            let antes = self.repos.get(r).cloned();
            if matches!(antes, Some(None)) {
                continue;
            }
            let antes = antes.flatten();
            let nova = fotografar(r, antes.as_ref()).map(|mut f| {
                // o que já estava na foto anterior, igual, não é dele
                let conhecido = |n: &String, x: &Foto| antes.as_ref().and_then(|a| a.get(n)).is_some_and(|a| a.quando == x.quando && a.tamanho == x.tamanho);
                f.retain(|n, x| x.quando.is_none_or(|q| q < agora) || conhecido(n, x));
                f
            });
            self.repos.insert(r.clone(), nova);
        }
        self.abertos.insert(id.into(), repos);
    }

    /// Um comando acabou: os diffs do que mudou desde que começou.
    pub fn acabou(&mut self, id: &str) -> Vec<Value> {
        let mut l = vec![];
        for r in self.abertos.remove(id).unwrap_or_default() {
            let Some(Some(antes)) = self.repos.get(&r) else { continue };
            let Some(agora) = fotografar(&r, Some(antes)) else {
                self.repos.insert(r, None);
                continue;
            };
            for (nome, f) in &agora {
                let era = match antes.get(nome) {
                    Some(a) if a.quando == f.quando && a.tamanho == f.tamanho => continue,
                    Some(a) => Some(a.texto.clone()),
                    None if f.novo => None,
                    None => Some(git(&r, &["show", &format!("HEAD:{nome}")]).and_then(em_texto)),
                };
                l.extend(diff(&r, nome, era, f.texto.clone()));
            }
            // saiu da lista: foi gravado num commit (igual) ou voltou ao que era
            for (nome, a) in antes.iter().filter(|(n, _)| !agora.contains_key(*n)) {
                let p = r.join(nome);
                let depois = if p.exists() { std::fs::read(&p).ok().and_then(em_texto) } else { Some(String::new()) };
                if a.texto.is_some() && depois.is_some() {
                    l.extend(diff(&r, nome, Some(a.texto.clone()), depois));
                }
            }
            self.repos.insert(r, Some(agora));
        }
        l
    }

    /// A ferramenta de edição já contou estes: o comando que roda junto não conta de novo.
    pub fn ja_contado(&mut self, caminhos: &[PathBuf]) {
        let abertos: Vec<PathBuf> = self.abertos.values().flatten().cloned().collect();
        for p in caminhos.iter().filter_map(|p| p.canonicalize().ok()) {
            let Some(r) = abertos.iter().find(|r| p.starts_with(r)) else { continue };
            let (Some(Some(f)), Ok(nome), Ok(m)) = (self.repos.get_mut(r), p.strip_prefix(r), std::fs::metadata(&p)) else { continue };
            let nome = nome.to_string_lossy().replace('\\', "/");
            let novo = f.get(&nome).is_some_and(|x| x.novo);
            let texto = if m.len() > MAIOR { None } else { std::fs::read(&p).ok().and_then(em_texto) };
            f.insert(nome, Foto { quando: m.modified().ok(), tamanho: m.len(), novo, texto });
        }
    }

    /// O turno acabou: nada mais está aberto.
    pub fn limpar(&mut self) {
        self.abertos.clear();
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn repo(nome: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("atelier-mudou-{nome}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let d = d.canonicalize().unwrap();
        std::fs::write(d.join("a.txt"), (1..=20).map(|i| format!("{i}\n")).collect::<String>()).unwrap();
        std::fs::write(d.join("b.txt"), "b\n").unwrap();
        std::fs::write(d.join(".gitignore"), "fora\n").unwrap();
        for a in [&["init", "-q"][..], &["add", "."], &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"]] {
            git(&d, a).unwrap();
        }
        d
    }

    fn passar_o_tempo() {
        std::thread::sleep(Duration::from_millis(80));
    }

    #[test]
    fn comando_que_muda_arquivos() {
        let d = repo("a");
        // já estava mudado antes: não é deste comando
        std::fs::write(d.join("b.txt"), "meu\n").unwrap();
        passar_o_tempo();
        let mut v = Vigia::default();
        // a pasta da conversa é outra: acha o repositório pelo caminho no comando
        v.comecou("1", &json!({ "command": format!("cd {} && sed -i s/10/dez/ a.txt", d.display()) }), None);
        assert!(v.aberto("1"));
        std::fs::write(d.join("a.txt"), std::fs::read_to_string(d.join("a.txt")).unwrap().replace("10\n", "dez\n")).unwrap();
        std::fs::write(d.join("c.txt"), "novo\n").unwrap();
        std::fs::write(d.join("fora"), "x").unwrap();
        let l = v.acabou("1");
        assert_eq!(l.len(), 2, "{l:?}");
        assert_eq!(l[0]["antes"], "7\n8\n9\n10\n11\n12\n13\n");
        assert_eq!(l[0]["depois"], "7\n8\n9\ndez\n11\n12\n13\n");
        assert!(l[1]["caminho"].as_str().unwrap().ends_with("c.txt") && l[1]["antes"].is_null());

        // de novo o mesmo arquivo: só a diferença nova. Commit não é mudança; apagar é
        passar_o_tempo();
        v.comecou("2", &json!({}), Some(&d));
        std::fs::write(d.join("c.txt"), "novo\nmais\n").unwrap();
        std::fs::remove_file(d.join("b.txt")).unwrap();
        git(&d, &["add", "a.txt"]).unwrap();
        git(&d, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "y"]).unwrap();
        let l = v.acabou("2");
        assert_eq!(l.len(), 2, "{l:?}");
        assert_eq!((&l[0]["antes"], &l[0]["depois"]), (&json!("meu\n"), &json!("")));
        assert_eq!((&l[1]["antes"], &l[1]["depois"]), (&json!("novo\n"), &json!("novo\nmais\n")));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn edicao_junto_nao_conta_duas_vezes() {
        let d = repo("b");
        passar_o_tempo();
        let mut v = Vigia::default();
        v.comecou("1", &json!({}), Some(&d));
        v.comecou("2", &json!({}), Some(&d));
        std::fs::write(d.join("a.txt"), "editado\n").unwrap();
        v.ja_contado(&[d.join("a.txt")]);
        std::fs::write(d.join("b.txt"), "comando\n").unwrap();
        assert_eq!(v.acabou("1").len(), 1);
        assert!(v.acabou("2").is_empty(), "o outro já contou");
        std::fs::remove_dir_all(&d).ok();
    }
}
