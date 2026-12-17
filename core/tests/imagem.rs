//! A conversa mostra imagens de qualquer pasta (`/api/imagem`); o resto continua preso à bancada.

mod apoio;

use std::io::{Read, Write};

/// Um `GET` que devolve o status, os cabeçalhos (em minúsculas) e o corpo em bytes.
fn pegar(rota: &str, caminho: &std::path::Path, origem: Option<&str>) -> (u16, String, Vec<u8>) {
    let porta = apoio::CASA.porta;
    let codificado: String = caminho.to_string_lossy().bytes().map(|b| format!("%{b:02X}")).collect();
    let origem = origem.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", porta)).unwrap();
    write!(s, "GET {rota}{codificado} HTTP/1.1\r\nHost: 127.0.0.1:{porta}\r\n{origem}Connection: close\r\n\r\n").unwrap();
    let mut r = vec![];
    s.read_to_end(&mut r).unwrap();
    let fim = r.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let cab = String::from_utf8_lossy(&r[..fim]).to_lowercase();
    (cab[9..12].parse().unwrap(), cab, r[fim + 4..].to_vec())
}

#[test]
fn imagem_de_fora_abre_e_o_resto_continua_recusado() {
    // fora da bancada (que fica em <casa>/atelier), com espaço e acento no nome
    let pasta = apoio::CASA.pasta.join("fora da bancada");
    std::fs::create_dir_all(&pasta).unwrap();
    let grava = |nome: &str, bytes: &[u8]| {
        let p = pasta.join(nome);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbImage::from_pixel(120, 80, image::Rgb([60, 140, 90])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();

    let foto = grava("captura ção.png", &png);
    let (status, cab, corpo) = pegar("/api/imagem?caminho=", &foto, None);
    assert_eq!((status, corpo == png), (200, true), "{cab}");
    assert!(cab.contains("content-type: image/png") && cab.contains("x-content-type-options: nosniff"), "{cab}");
    let (status, _, pequena) = pegar("/api/imagem?lado=40&caminho=", &foto, Some(apoio::TELA));
    assert_eq!(status, 200);
    assert_eq!(image::load_from_memory(&pequena).unwrap().height(), 40);

    // texto continua de fora, pela rota nova e pelo explorador
    let texto = grava("notas.txt", b"senha = 123");
    assert_eq!(pegar("/api/imagem?caminho=", &texto, None).0, 400);
    assert_eq!(pegar("/api/arquivo?caminho=", &texto, None).0, 400);
    // o explorador também continua recusando a imagem de fora
    assert_eq!(pegar("/api/arquivo?caminho=", &foto, None).0, 400);
    // extensão de imagem com conteúdo de texto, e imagem sem extensão de imagem
    let falso = grava("falso.png", b"senha = 123");
    assert_eq!(pegar("/api/imagem?caminho=", &falso, None).0, 400);
    assert_eq!(pegar("/api/imagem?lado=40&caminho=", &falso, None).0, 400);
    assert_eq!(pegar("/api/imagem?caminho=", &grava("imagem.txt", &png), None).0, 400);
    #[cfg(unix)]
    {
        // um atalho com nome de imagem não leva a outro tipo de arquivo
        std::os::unix::fs::symlink(&texto, pasta.join("atalho.png")).unwrap();
        assert_eq!(pegar("/api/imagem?caminho=", &pasta.join("atalho.png"), None).0, 400);
    }

    let grande = grava("grande.png", &png);
    std::fs::OpenOptions::new().write(true).open(&grande).unwrap().set_len(30 * 1024 * 1024 + 1).unwrap();
    assert_eq!(pegar("/api/imagem?caminho=", &grande, None).0, 400);

    // o SVG sai sem poder rodar nada, mesmo aberto direto
    let svg = grava("desenho.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>");
    let (status, cab, _) = pegar("/api/imagem?caminho=", &svg, None);
    assert_eq!(status, 200);
    assert!(cab.contains("content-type: image/svg+xml") && cab.contains("sandbox") && !cab.contains("allow-scripts"), "{cab}");

    // endereço de rede, caminho relativo, o que não existe, e um site de fora
    for ruim in ["//servidor/pasta/a.png", r"\\servidor\pasta\a.png", "a.png"] {
        assert_eq!(pegar("/api/imagem?caminho=", std::path::Path::new(ruim), None).0, 400, "{ruim}");
    }
    assert_eq!(pegar("/api/imagem?caminho=", &pasta.join("não há.png"), None).0, 404);
    assert_eq!(pegar("/api/imagem?caminho=", &foto, Some("https://exemplo.com")).0, 403);
}
