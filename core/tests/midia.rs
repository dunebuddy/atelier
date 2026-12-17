//! Os tocadores da conversa leem áudio e vídeo de qualquer pasta (`/api/midia`), em pedaços; o resto continua recusado.

mod apoio;

use std::io::{Read, Write};

/// Um pedido com cabeçalhos à escolha; devolve o status, os cabeçalhos (em minúsculas) e o corpo em bytes.
fn pedir(metodo: &str, caminho: &std::path::Path, extra: &str) -> (u16, String, Vec<u8>) {
    let porta = apoio::CASA.porta;
    let codificado: String = caminho.to_string_lossy().bytes().map(|b| format!("%{b:02X}")).collect();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", porta)).unwrap();
    write!(s, "{metodo} /api/midia?caminho={codificado} HTTP/1.1\r\nHost: 127.0.0.1:{porta}\r\n{extra}Connection: close\r\n\r\n").unwrap();
    let mut r = vec![];
    s.read_to_end(&mut r).unwrap();
    let fim = r.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let cab = String::from_utf8_lossy(&r[..fim]).to_lowercase();
    (cab[9..12].parse().unwrap(), cab, r[fim + 4..].to_vec())
}

#[test]
fn audio_e_video_de_fora_em_pedacos_e_o_resto_recusado() {
    let pasta = apoio::CASA.pasta.join("fora da bancada");
    std::fs::create_dir_all(&pasta).unwrap();
    let grava = |nome: &str, bytes: &[u8]| {
        let p = pasta.join(nome);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    // começo de mp4 e um corpo que se confere byte a byte
    let mut bytes = b"\0\0\0\x1cftypisom".to_vec();
    bytes.extend((0..200_000u32).map(|i| (i % 251) as u8));
    let total = bytes.len();
    let video = grava("gravação da tela.mp4", &bytes);

    let (status, cab, corpo) = pedir("GET", &video, "");
    assert_eq!((status, corpo == bytes), (200, true), "{cab}");
    for c in ["content-type: video/mp4", "accept-ranges: bytes", "x-content-type-options: nosniff", "sandbox", &format!("content-length: {total}")] {
        assert!(cab.contains(c), "{c}: {cab}");
    }

    let (status, cab, corpo) = pedir("GET", &video, "Range: bytes=100-199\r\n");
    assert_eq!((status, corpo == bytes[100..200]), (206, true), "{cab}");
    assert!(cab.contains(&format!("content-range: bytes 100-199/{total}")) && cab.contains("content-length: 100"), "{cab}");
    let (status, _, corpo) = pedir("GET", &video, &format!("Range: bytes={}-\r\n", total - 7));
    assert_eq!((status, corpo == bytes[total - 7..]), (206, true));
    let (status, _, corpo) = pedir("GET", &video, "Range: bytes=-5\r\n");
    assert_eq!((status, corpo == bytes[total - 5..]), (206, true));
    // um pedaço que atravessa os blocos do fluxo
    let (status, _, corpo) = pedir("GET", &video, "Range: bytes=1000-150999\r\n");
    assert_eq!((status, corpo == bytes[1000..151_000]), (206, true));
    let (status, cab, _) = pedir("GET", &video, &format!("Range: bytes={total}-\r\n"));
    assert_eq!(status, 416, "{cab}");
    assert!(cab.contains(&format!("content-range: bytes */{total}")), "{cab}");
    let (status, cab, corpo) = pedir("HEAD", &video, "");
    assert_eq!((status, corpo.len()), (200, 0), "{cab}");

    let audio = grava("recado.mp3", b"ID3\x04\0\0\0\0\0\0corpo");
    assert_eq!(pedir("GET", &audio, "").0, 200);

    // extensão de mídia com conteúdo de texto, mídia com outra extensão, e texto
    assert_eq!(pedir("GET", &grava("falso.mp4", b"senha = 123"), "").0, 400);
    assert_eq!(pedir("GET", &grava("falso.mp3", b"senha = 123"), "Range: bytes=0-3\r\n").0, 400);
    assert_eq!(pedir("GET", &grava("video.txt", &bytes), "").0, 400);
    assert_eq!(pedir("GET", &grava("notas.txt", b"senha = 123"), "").0, 400);
    #[cfg(unix)]
    {
        // um atalho com nome de vídeo não leva a outro tipo de arquivo
        std::os::unix::fs::symlink(pasta.join("notas.txt"), pasta.join("atalho.mp4")).unwrap();
        assert_eq!(pedir("GET", &pasta.join("atalho.mp4"), "").0, 400);
    }
    // acima de 2 GB (arquivo esparso: não ocupa o disco)
    let grande = grava("grande.mp4", b"\0\0\0\x1cftypisom");
    std::fs::OpenOptions::new().write(true).open(&grande).unwrap().set_len(2 * 1024 * 1024 * 1024 + 1).unwrap();
    assert_eq!(pedir("GET", &grande, "").0, 400);

    for ruim in ["//servidor/pasta/a.mp4", r"\\servidor\pasta\a.mp4", "a.mp4"] {
        assert_eq!(pedir("GET", std::path::Path::new(ruim), "").0, 400, "{ruim}");
    }
    assert_eq!(pedir("GET", &pasta.join("não há.mp4"), "").0, 404);
    assert_eq!(pedir("GET", &video, "Origin: https://exemplo.com\r\n").0, 403);
}
