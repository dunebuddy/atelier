//! Mede o ditado nativo: `cargo run --release -p atelier-core --example nemotron -- <pasta do modelo> <audio.f32>`
//! (áudio cru, f32 little-endian, 16 kHz, mono). Manda de meio em meio segundo, como a tela, e mostra o tempo de cada.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t0 = std::time::Instant::now();
    let mut n = atelier_core::ditado::Nemotron::abrir(std::path::Path::new(&a[1]), "auto").expect("abrir");
    println!("carregou em {:.1} s", t0.elapsed().as_secs_f32());
    let bytes = std::fs::read(&a[2]).expect("audio");
    let audio: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let mut tempos = vec![];
    for p in audio.chunks(8000) {
        let t = std::time::Instant::now();
        let novo = n.aceitar(p).expect("aceitar");
        tempos.push(t.elapsed().as_millis());
        if !novo.is_empty() { println!("  +{novo:?}"); }
    }
    let t = std::time::Instant::now();
    n.fechar().expect("fechar");
    println!("fechar: {} ms", t.elapsed().as_millis());
    println!("ms por 0,5 s de áudio: {tempos:?}");
    println!("duração {:.1} s; texto: {}", audio.len() as f32 / 16000.0, n.texto());
}
