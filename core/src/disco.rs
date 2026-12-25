//! Quanto as pastas ocupam no disco: a do workspace de um item, a dele com os filhos e a bancada inteira.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Medir uma pasta grande (com `node_modules`, `.git`...) leva tempo: o resultado vale por 5 minutos.
const VALIDADE: Duration = Duration::from_secs(300);
/// Teto de entradas no cache em memória, para não crescer indefinidamente ao alternar entre workspaces.
const MAX_ENTRADAS: usize = 256;
static GUARDADO: Mutex<Option<HashMap<PathBuf, (u64, Instant)>>> = Mutex::new(None);

fn podar(m: &mut HashMap<PathBuf, (u64, Instant)>, limite: Duration, max: usize) {
    m.retain(|_, (_, quando)| quando.elapsed() < limite);
    while m.len() > max {
        let Some(velha) = m.iter().min_by_key(|(_, (_, q))| *q).map(|(k, _)| k.clone()) else { break };
        m.remove(&velha);
    }
}

/// Esquece o que foi medido: a próxima medida é feita de novo (o botão de medir na hora).
pub fn esquecer() {
    *GUARDADO.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Bytes de uma pasta e de tudo dentro dela, sem seguir atalhos e links (que apontariam para fora ou em ciclo).
pub fn tamanho(p: &Path) -> u64 {
    {
        let mut g = GUARDADO.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = g.as_mut() {
            if let Some(&(n, quando)) = m.get(p) {
                if quando.elapsed() < VALIDADE {
                    return n;
                }
                m.remove(p);
            }
        }
    }
    let n = somar(p);
    let mut g = GUARDADO.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    m.insert(p.to_path_buf(), (n, Instant::now()));
    podar(m, VALIDADE, MAX_ENTRADAS);
    n
}

fn somar(p: &Path) -> u64 {
    let mut total = 0;
    let mut pilha = vec![p.to_path_buf()];
    while let Some(d) = pilha.pop() {
        let Ok(entradas) = std::fs::read_dir(&d) else { continue };
        for e in entradas.flatten() {
            let Ok(tipo) = e.file_type() else { continue };
            if tipo.is_symlink() {
                continue;
            }
            if tipo.is_dir() {
                pilha.push(e.path());
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// Soma várias pastas sem contar duas vezes a que está dentro de outra da lista (a pasta de um item pode apontar
/// para qualquer lugar, inclusive para dentro da de outro).
pub fn somar_pastas<I: IntoIterator<Item = PathBuf>>(pastas: I) -> u64 {
    let mut l: Vec<PathBuf> = pastas.into_iter().filter_map(|p| std::fs::canonicalize(p).ok()).collect();
    l.sort();
    l.dedup();
    let mut de_fora: Vec<PathBuf> = vec![];
    for p in l {
        if !de_fora.iter().any(|f| p.starts_with(f)) {
            de_fora.push(p);
        }
    }
    de_fora.iter().map(|p| tamanho(p)).sum()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn soma_sem_contar_duas_vezes() {
        let raiz = std::env::temp_dir().join(format!("atelier-disco-{}", std::process::id()));
        let dentro = raiz.join("a").join("b");
        std::fs::create_dir_all(&dentro).unwrap();
        std::fs::write(raiz.join("a").join("x.txt"), [0u8; 100]).unwrap();
        std::fs::write(dentro.join("y.txt"), [0u8; 50]).unwrap();
        assert_eq!(somar(&raiz), 150);
        assert_eq!(somar_pastas([raiz.join("a"), dentro.clone(), raiz.join("a")]), 150, "a de dentro e a repetida não contam de novo");
        assert_eq!(somar_pastas([dentro, raiz.join("nao-existe")]), 50);
        // a medida guardada vale até alguém pedir de novo
        std::fs::write(raiz.join("a").join("z.txt"), [0u8; 30]).unwrap();
        assert_eq!(somar_pastas([raiz.join("a")]), 150);
        esquecer();
        assert_eq!(somar_pastas([raiz.join("a")]), 180);
        let _ = std::fs::remove_dir_all(&raiz);
    }

    #[test]
    fn poda_expirados_e_respeita_teto_de_entradas() {
        let mut m = HashMap::new();
        let agora = Instant::now();
        let expirado = agora.checked_sub(Duration::from_secs(600)).unwrap();
        m.insert(PathBuf::from("/expirado"), (10, expirado));
        for i in 0..5u64 {
            let t = agora.checked_sub(Duration::from_secs(10 - i)).unwrap();
            m.insert(PathBuf::from(format!("/p{i}")), (i * 100, t));
        }

        podar(&mut m, VALIDADE, 3);
        assert!(!m.contains_key(&PathBuf::from("/expirado")), "entrada expirada deve sair");
        assert_eq!(m.len(), 3, "deve respeitar o teto");
        // as 3 mais recentes (/p2, /p3, /p4) permanecem
        assert!(!m.contains_key(&PathBuf::from("/p0")));
        assert!(!m.contains_key(&PathBuf::from("/p1")));
        assert!(m.contains_key(&PathBuf::from("/p2")));
        assert!(m.contains_key(&PathBuf::from("/p3")));
        assert!(m.contains_key(&PathBuf::from("/p4")));
    }
}
