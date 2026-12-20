# syntax=docker/dockerfile:1.7
#
# Librarian do atelier: peer headless 24/7, Zero-Knowledge (só ciphertext no volume).
#
# O contexto de build é a RAIZ do repositório (o workspace Cargo precisa de core/, mcp/,
# src-tauri/ e vendor/ para resolver o Cargo.lock):
#
#   docker build -f librarian/Dockerfile -t atelier-librarian .
#   docker buildx build --platform linux/amd64,linux/arm64 -f librarian/Dockerfile -t atelier-librarian .
#
# Cada plataforma compila nativamente (ou sob QEMU no buildx); imagem final sem Rust, sem
# shell de build, sem Tauri e sem UI.

ARG DEBIAN_RELEASE=bookworm

# ------------------------------------------------------------------------------------------
# 1) builder
# ------------------------------------------------------------------------------------------
FROM rust:1-${DEBIAN_RELEASE} AS builder

# SQLite3 Multiple Ciphers (vendor/libsqlite3-sys) compila C/C++ no build.
RUN apt-get update \
 && apt-get install -y --no-install-recommends build-essential pkg-config \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY vendor ./vendor
COPY core ./core
COPY mcp ./mcp
COPY src-tauri ./src-tauri
COPY librarian ./librarian

# Só o pacote do Librarian (e o núcleo de rede). --locked: o Cargo.lock é a fonte da verdade.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p atelier-librarian \
 && install -D -m 0755 target/release/atelier-librarian /out/atelier-librarian

# ------------------------------------------------------------------------------------------
# 2) runtime
# ------------------------------------------------------------------------------------------
FROM debian:${DEBIAN_RELEASE}-slim AS runtime

LABEL org.opencontainers.image.title="atelier-librarian" \
      org.opencontainers.image.description="Peer headless 24/7 Zero-Knowledge do atelier (cofre opaco)"

# Usuário sem privilégios; /data é o único volume e fica 0700 (só ciphertext + K_rede do pareamento).
RUN groupadd --system --gid 10001 librarian \
 && useradd --system --uid 10001 --gid librarian --no-create-home --shell /usr/sbin/nologin librarian \
 && install -d -o librarian -g librarian -m 0700 /data

COPY --from=builder /out/atelier-librarian /usr/local/bin/atelier-librarian

ENV ATELIER_LIBRARIAN_DADOS=/data \
    ATELIER_LIBRARIAN_PORTA=7479 \
    ATELIER_LIBRARIAN_BIND=0.0.0.0

USER librarian:librarian
WORKDIR /data
VOLUME ["/data"]
EXPOSE 7479/tcp

# O daemon grava um pulso em /data/.pulso a cada poucos segundos e `saude` confere o pulso e
# a porta de cada listener (sem mTLS, sem rastro no log de nenhum dono). Sem pareamento
# ele também fica saudável: está esperando o `parear`.
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["atelier-librarian", "saude"]

# PID 1 trata SIGTERM sozinho (fecha as sessões e o WAL do SQLite antes de sair).
STOPSIGNAL SIGTERM
ENTRYPOINT ["atelier-librarian"]
CMD ["servir"]
