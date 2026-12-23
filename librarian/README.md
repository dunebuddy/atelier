# atelier-librarian

Peer **headless 24/7, Zero-Knowledge** da rede do atelier (v0.6.0), pensado para rodar num NAS em Docker.
Ele guarda o que a rede produz **sem poder ler nada**, devolve esse material a um computador novo
(restore do zero com a Chave de Recuperação) e serve de testemunha para renovar a vigência dos
dispositivos do dono. Especificação: [`docs/SINCRONIZACAO-E-COMPANION.md`](../docs/SINCRONIZACAO-E-COMPANION.md).

É uma crate do workspace (`atelier-librarian`, binário + biblioteca) que depende só do `atelier-core` com a
feature `rede`: sem Tauri, sem interface, sem PTY/agentes.

## Zero-Knowledge: o que fica no volume

O Librarian **jamais** possui `K_bancada` (chave do Workspace; o nome e o prefixo de fio `bancada:<uuid>` são do formato v1 e ficam congelados por compatibilidade criptográfica), `K_cofre_sync`, `K_canal`, `K_catalogo` nem `R_priv`.
No volume `/data` existem apenas:

| Conteúdo | Observação |
|---|---|
| Objetos **cifrados** (XChaCha20-Poly1305) + cabeçalho autenticado | `objeto_tag`, `chave_versao`, `key_id`, `compressao`, `id_objeto` opaco. Nenhum plaintext. |
| Envelopes **HPKE opacos** (inclusive os endereçados à `R_pub`) | Só o dono, com a Chave de Recuperação, abre. |
| `aposentados/*.zip` **cifrados**, em fatias | Hash conferido ao fechar; imutáveis. |
| Log de dispositivos (assinado e encadeado) | Validado contra a raiz do dono; fork é recusado. |
| Identidade própria (`identidade/device.*`, 0600) | Ed25519 + X25519 do próprio Librarian. |
| `donos/<dono_id>/membro.json` (0600) | Atestado de vigência + **`K_rede`**. |

**Ressalva honesta:** `K_rede` é a única chave simétrica que o Librarian guarda. Ela é necessária para entrar no
mTLS da rede (prova de posse no handshake) e **não decifra nenhum dado**: serve só para autenticação de
transporte. Quem roubar o disco do NAS enxerga ciphertext, cabeçalhos e a `K_rede` (que o dono troca ao
revogar/rotacionar a rede).

**Compactação sem decifrar:** por `(escopo_id, objeto_tag)` o Librarian mantém só a versão de maior
`(hlc, device_pub)` (LWW). Um tombstone mais novo bloqueia ressurreição. O `hlc` e a marca de tombstone vêm em
claro no cabeçalho de ingestão, assinado pelo remetente; o corpo continua opaco.

**Padding de storage vs. padding criptográfico no AEAD:** o *padding* em faixas aplicado pelo Librarian
(256 B, 512 B, 1 KiB … 64 KiB, depois múltiplos de 64 KiB) é exclusivamente uma proteção de **camada de
storage** em repouso no volume (para ocultar o tamanho exato dos blobs no disco do NAS). Ele não protege o
tamanho de pacotes em trânsito nem substitui o padding dentro do envelope autenticado: o **padding
criptográfico definitivo entra dentro do AEAD do cliente desktop** na integração v0.6.0.

**Metadados estruturais em `indice.db`:** embora o conteúdo dos documentos, segredos, chunks e anexos fique
sempre cifrado, o banco SQLite `donos/<dono_id>/indice.db` armazena metadados estruturais em claro estritamente
necessários para compactação LWW, deduplicação por namespace, controle de acesso e verificação de integridade:

- `objetos_compactados`: `escopo_id`, `objeto_tag` (`BLAKE3_keyed` opaco), `op_id` opaco, `seq`, `hlc`,
  `eh_tombstone`, `chave_versao`, `key_id`, `compressao`, `hash_envelope`, `device_pub`, `remetente_pub`,
  assinaturas Ed25519 e `recebido_em`;
- `envelopes_opacos`: `escopo_id`, `chave_versao`, `tipo_chave`, `destinatario_pub`, `hash_blake3` e `criado_em`;
- `chunks_cifrados`: `chunk_hash` (derivado por `K_dedup`), `tamanho` (em bytes do ciphertext), `blake3_ciphertext`
  e `recebido_em`;
- `aposentados_cifrados`: `id`, `tamanho`, `hash_blake3` e `recebido_em`;
- `log_dispositivos` e `escopos`: eventos assinados da cadeia de dispositivos, `max_seq` por escopo e contadores
  de controle em `meta` (incluindo `piso_seq_log`).

## Subir (Docker)

O contexto de build é a **raiz do repositório** (o workspace Cargo precisa de `core/`, `mcp/`, `src-tauri/` e
`vendor/` para o `Cargo.lock --locked`).

```bash
# do diretório raiz do repositório
docker compose -f librarian/docker-compose.yml up -d --build

# multi-arquitetura (NAS ARM ou x86)
docker buildx build --platform linux/amd64,linux/arm64 -f librarian/Dockerfile -t atelier-librarian .
```

A imagem é `debian:bookworm-slim` com um único binário, usuário sem privilégios (`librarian`, uid 10001),
`/data` em modo `0700`, `HEALTHCHECK` (`atelier-librarian saude`) e `stop_grace_period: 30s` (o `SIGTERM` fecha as
sessões e faz `wal_checkpoint(TRUNCATE)`: o volume nunca fica com `-wal`/`-shm` sobrando).

> O Dockerfile e o compose **não foram executados** nesta entrega (sem `docker build`); revise-os antes do
> primeiro uso.

### Variáveis de ambiente

| Variável | Padrão | Significado |
|---|---|---|
| `ATELIER_LIBRARIAN_DADOS` | `/data` | volume persistente (caminho absoluto) |
| `ATELIER_LIBRARIAN_PORTA` | `7479` | porta TCP (mTLS) |
| `ATELIER_LIBRARIAN_BIND` | `0.0.0.0` | endereço de escuta |
| `ATELIER_LIBRARIAN_CONFIG` | — | caminho de um `librarian.toml` (o ambiente vence o TOML) |
| `ATELIER_LIBRARIAN_SLOTS` | `16` | slots de E/S concorrentes (2..1024) |
| `ATELIER_LIBRARIAN_NOME` | `librarian` | nome mostrado ao parear |
| `ATELIER_LIBRARIAN_DONOS` | — | `dono_id`s separados por vírgula; liga o multiusuário |
| `ATELIER_LIBRARIAN_COTA_BYTES` | `107374182400` (100 GiB) | cota máxima em bytes por dono (`cota_bytes_por_dono` no TOML) |
| `ATELIER_LIBRARIAN_LAN_IP` | `127.0.0.1` | IP do host publicado pelo `docker-compose.yml` (defina o IP LAN/Tailscale) |

`librarian.toml` (opcional):

```toml
porta = 7479
total_slots = 16

[multiusuario]
donos = ["<dono_id_1 (64 hex)>", { id = "<dono_id_2>", porta = 7490 }]
```

## Parear

O pareamento usa o fluxo normal do core (PAKE por código ou QR), com conferência do SAS. No computador
confiável do dono, inicie o pareamento de um Librarian; depois, no NAS:

```bash
docker exec -it atelier-librarian atelier-librarian parear --endereco 192.168.0.10:PORTA --codigo 123-456-789
# ou
docker exec -it atelier-librarian atelier-librarian parear --endereco 192.168.0.10:PORTA --qr '<json do QR>'
```

`PORTA` é a porta de pareamento mostrada pelo computador do dono. O comando imprime o SAS; confira que é o
mesmo nas duas telas e confirme com `s`. O Librarian grava só o `membro.json` (atestado + `K_rede`) **antes** de
confirmar o pareamento; o daemon detecta o novo dono sozinho em até ~5 s. Sem pareamento o container fica
saudável, apenas esperando. Papel: `librarian`, sem capacidade admin. Mostrar a identidade: `atelier-librarian identidade`.

## Multiusuário

Com `ATELIER_LIBRARIAN_DONOS` (ou `[multiusuario]`), o Librarian atende vários donos com isolamento total:

- namespaces separados em disco (`donos/<dono_id>/`), um SQLite por dono, **sem deduplicação entre donos**;
- **um listener (porta) por dono**, porque o transporte mTLS apresenta uma identidade por listener: o 1º dono
  usa `PORTA`, o 2º `PORTA+1`… (ou a porta explícita do TOML). Publique todas no Docker;
- um dono fora da lista não consegue parear nem ler.

Sem a lista, o Librarian serve um único dono (o do primeiro pareamento) e recusa outros.

## Papéis e permissões

| Quem conecta (mTLS + K_rede + atestado vigente) | Pode |
|---|---|
| **Par** | ingestão de objetos, anexar eventos de log, envelopes, aposentados, leitura, pedir testemunha |
| **Companion** | só pedir testemunha (renovar a própria vigência) |
| **Librarian** | nada (nunca testemunha a si mesmo nem a outro Librarian) |
| Sessão de **restore** | só leitura + anexar eventos de log |

### Escalonamento de E/S

Ingestão tem prioridade sobre Servir, mas `ceil(20%)` dos slots (mínimo 1) são reservados ao Servir: leituras
(restore, hidratar um PC) nunca morrem de fome durante uma rajada de escrita.

### Testemunha de vigência

Um atestado de vigência precisa de duas assinaturas: a do próprio dispositivo e a de uma testemunha diferente.
O Librarian assina a renovação de Par e Companion **depois de validar o log** (dispositivo existente, não
revogado, pedido autoassinado pelo alvo, vigência da própria testemunha em dia).

## Restore do zero

Num PC virgem (sem `K_rede`) o dono informa a Chave de Recuperação. Dela deriva-se a raiz, e o cliente fala o
ALPN próprio **`atelier-restore/1`** (definido só nesta crate): prova a posse da raiz assinando
`"atelier-restore-cli-v1\0" || tls_exporter || dono_id`, e o servidor responde com a própria assinatura do
exporter + atestado, que o cliente confere contra o log que baixou e validou a partir da raiz. Então baixa:
log, envelopes endereçados à `R_pub`, objetos cifrados e `aposentados/*.zip`. A decifragem acontece no cliente
(com a Chave de Recuperação), nunca no Librarian. API: `atelier_librarian::cliente` (`conectar_restore`,
`SessaoLibrarian::baixar_tudo`).

## Testes

```bash
~/.agents/bin/pesado -- cargo test -p atelier-librarian
```

Os testes de integração (`tests/librarian_e2e.rs`) sobem mTLS real em `127.0.0.1` e cobrem: compactação ZK
com padding, isolamento multiusuário, escalonamento com piso de 20%, testemunha de vigência (inclusive via
rede), recusa de objetos/log inválidos, restore do zero ponta a ponta com varredura do disco (sem plaintext nem
chaves além da `K_rede`) e o daemon real (healthcheck + `SIGTERM` limpo).

## Limitações conhecidas

- O Librarian **não renova o próprio atestado** (a vigência dele é renovada por um Par); renovação própria e
  *heartbeat* Ping/Pong entre peers ficam para depois.
- O Librarian não descomprime nem decifra: o campo `compressao` do cabeçalho só é guardado e devolvido (o cliente decide).
- Tombstones não são podados (só bloqueiam ressurreição).
- Logger simples em stderr (sem `tracing-subscriber`).
