# Sincronização P2P, Librarian e Companion Android — Especificação v2 (issues #27 e #90)

> **Status:** Especificação v2 — blindada após revisão cruzada de quatro pareceres independentes (criptografia/segurança, sistemas distribuídos, arquitetura SQLite/`atelier-core` e UX/operação multiplataforma). Substitui integralmente a v1.

> **Vocabulário (v0.8.0, issue #138):** o contêiner de fora (banco/projeto/pasta) chama-se **Workspace**; a mesa interna de abas chama-se **Bancada**. Os nomes são o inverso dos da v0.7.x, e o texto abaixo já usa os novos. **Os nomes do fio e do disco ficam congelados no formato v1 da v0.7.5**, porque PCs e celulares antigos precisam continuar se entendendo: o escopo `bancada:<uuid>`, `K_bancada`, `bancada_id`, `bancadas_solicitadas`, `bancadas_autorizadas`, o erro `bancada_nao_autorizada`, o prefixo `@bancada/...` nos caminhos, a chave `sync_meta.bancada_id` e as chaves do chaveiro. Em todos eles "bancada" significa **Workspace**. Já `tem_workspace` e `listar_workspace` (RPC do Companion) falam da **pasta de trabalho da conversa** (arquivos), não do Workspace. Os literais vivem só em `contratos_v1.rs`; mudá-los exige migração explícita.

Especificação arquitetural da **Rede Pessoal do Atelier**, organizada em três marcos encadeados sobre o mesmo protocolo, formato de envelopes e contratos de RPC:

- **v0.5.0:** Sincronização P2P entre computadores (`par`) de **Workspaces (`atelier.db`)**, **Arquivos + Lazy Load (P1/P0/P2)**, **Bastão/Controle Remoto/`Assumir aqui`/Handoff**, **Cofre (`cofre.db` por workspace)** e **Preferências globais**, com rede 100% *opt-in*, Modo Offline e validação prévia em simulador determinístico de 3 réplicas SQLite. Cabeçalhos, chaves, envelopes (`chave_versao`, `compressao`, `sinal_atencao`) e RPC unificado já nascem 100% compatíveis com a v0.5.1 e a v0.6.0.
- **v0.5.1:** Sincronização de `chat.db` (Swarm) particionado por `canal_uuid` (com `executor_device_id` nos `chamados`, corrigindo `recomecar()` e evitando colisão de endereços/papéis) + eventual melhoria de busca em `aposentados/`.
- **v0.6.0:** **Librarian** (container Docker headless 24/7 com storage Zero-Knowledge compactado, restore do zero via Chave de Recuperação e escalonamento *Ingestão > Servir* com piso mínimo anti-starvation) + **Companion Android** (APK exclusivo Android com push em tela bloqueada, consumindo o mesmo mTLS e RPC de controle remoto).

> **Princípio estrutural:** zero *master/slave*. Todos os computadores (`par`) são simétricos; nenhum PC atua como servidor central fixo. O Librarian é um nó opcional de disponibilidade contínua e recuperação do zero — nunca um ponto obrigatório de coordenação.

---

## 1. Arquitetura unificada no `atelier-core` e corte de escopo

A **Rede Pessoal do Atelier** vive em `core/src/rede/` no `atelier-core` (Rust puro, sem dependência de Tauri nem UI), protegida atrás da **feature flag `rede`**:

- **Habilitada:** no app desktop (`src-tauri`) e, na v0.6.0, no binário headless `librarian`.
- **Desabilitada:** no binário leve `atelier-mcp`, evitando inchar o servidor MCP com pilha TLS/rede.

O mesmo protocolo de identidade, criptografia, transporte mTLS, `sync_ops`, manifesto de arquivos e RPC opera em três perfis de dispositivo:

| Papel | Onde roda | Sincroniza workspaces e arquivos | `aposentados/*.zip` | Cofre (`cofre.db` + `K_cofre_sync`) | Pode puxar Bastão (`Assumir aqui`) | Execução de agentes / UI |
|---|---|---|---|---|---|---|
| `par` | PC Linux / Notebook Windows 11 | Sim (leitura e escrita; P1 + P0/P2) | Manifesto em P1; `.zip` sob demanda em P0 | Sim (recebe `K_cofre_sync` em envelope X25519) | **Sim** | UI completa + agentes locais + controle remoto |
| `librarian` | Container Docker headless (NAS / servidor, v0.6.0) | Sim (100% cifrado, compactado por `objeto_tag`, Zero-Knowledge) | **Sempre 100%** (cifrado) | **Apenas ciphertext + envelopes opacos** (jamais tem chave de leitura) | **Não** | Headless (sem UI, sem agentes) |
| `companion` | APK Android (v0.6.0; iOS fora de escopo) | **Não** (apenas leitura/exportação pontual sob demanda via P0) | **Não** | **Nunca** recebe `cofre.db` nem `K_cofre_sync` | **Não** | UI móvel, push e controle remoto restrito |

### Corte explícito de marcos

| Marco | Entregas principais | Fora deste marco |
|---|---|---|
| **v0.5.0** | Rede *opt-in* + Modo Offline; identidade 2 níveis com raiz offline e certificados autorrenováveis; mTLS em 2 canais; PAKE/QR; sync P1 de `atelier.db` + `catalogo_dono`; Bastão na árvore completa + RPC unificado + `Assumir aqui` (Linux ↔ Windows) + Handoff; Lazy Load P0/P2 + watcher + barra de status; `cofre.db` por workspace + envelopes HPKE; Preferências globais; simulador determinístico de 3 réplicas. | Sync de `chat.db`, índice FTS novo de `aposentados/`, container Docker do Librarian, APK Android. |
| **v0.5.1** | Sync de `chat.db` particionado por `canal:<uuid>`, `executor_device_id` nos `chamados`, política anti-colisão de endereços/papéis e eventual melhoria de busca em `aposentados/`. | Librarian Docker e Companion Android. |
| **v0.6.0** | Empacotamento Docker do Librarian (storage Zero-Knowledge compactado, padding, restore via Chave de Recuperação, *Ingestão > Servir*) + APK Companion Android (push em tela bloqueada, biometria + Android Keystore). | iOS, relays públicos de terceiros. |

> **Ganchos reservados na v0.5.0:** a v0.5.0 também já reserva os ganchos de schema e catálogo sem custo para o futuro **Worker Remoto opt-in entre `par`es (issue #134, pós-0.5)**.

---

## 2. Estado inicial (*opt-in*), ativação e Modo Offline

A Rede Pessoal é estritamente *opt-in*. Nenhuma instalação gera tráfego de rede sem consentimento explícito.

### 2.1 Instalação limpa (`rede.estado = "desligada"`)
- Toda instalação nova nasce com a Rede Pessoal **DESLIGADA**.
- Enquanto desligada: **zero** porta TCP aberta, **zero** socket UDP/multicast, **zero** anúncio na LAN e **zero** tarefa de rede em background.

### 2.2 Ativação em Configurações → Rede
O usuário escolhe um de três fluxos explícitos:

1. **Criar Rede Pessoal:**
   - Exige chaveiro nativo do SO funcional (ver seção 3.1).
   - Gera uma semente de alta entropia (24 palavras ou código base32 agrupado com `>= 128` bits efetivos + checksum). **A semente nunca é gravada em disco.**
   - Da semente derivam em RAM apenas a chave raiz Ed25519 (`dono_id`) e o par assimétrico X25519 de recuperação (`R_pub`, `R_priv`).
   - Gera as chaves aleatórias de 256 bits (`K_rede`, `K_catalogo`, `K_bancada` e `K_cofre_sync` por workspace), assina com a raiz Ed25519 o certificado `admin` deste primeiro `par`, grava os envelopes cifrados para `R_pub` (e para o próprio `par`), persiste apenas `R_pub` + chaves operacionais no chaveiro nativo do SO e **zera imediatamente** a semente, a chave privada raiz Ed25519 e `R_priv` da RAM.
   - Exibe uma única vez a **Chave de Recuperação** para guarda offline em papel ou cofre físico/externo.
2. **Entrar em Rede Existente (pareamento com dispositivo confiável):**
   - Via QR Code ou código curto temporário (PAKE + conferência SAS nas duas telas, seção 3.5).
   - Caso esta máquina já possua workspaces locais pré-existentes com o mesmo nome de workspaces da rede, **nunca** faz merge cego: exibe escolha explícita por workspace entre **"Manter em pasta separada"** ou **"Arquivar workspace local e usar o da rede"**.
3. **Restaurar do zero via Chave de Recuperação (v0.6.0 com Librarian ou via `par`):**
   - Informa a Chave de Recuperação + endereço do Librarian (ou de um `par`), recompõe temporariamente em RAM a chave raiz Ed25519 (`dono_id`) e `R_priv`, autentica o nó remoto (ver seção 3.5), emite novo certificado `admin` no log de dispositivos, abre os envelopes destinados a `R_pub`, baixa o estado compactado + arquivos e zera a semente/raiz/`R_priv` da RAM.

### 2.3 Interruptor rápido "Pausar rede / Modo offline"
- Acessível em 1 clique no popover da barra de status e em **Configurações → Rede**.
- **Efeito:** encerra conexões ativas, para escuta e anúncios UDP, sem desparear nem revogar nenhum dispositivo.
- **Enquanto pausada:** o app opera 100% localmente; todas as mutações continuam gravando `sync_ops` e atualizando o manifesto local. A barra mostra `⏸ Rede pausada · N pendências`.
- **Ao religar:** reconecta aos pares/Librarian alcançáveis, troca watermarks e envia o acumulado local.

---

## 3. Segurança, criptografia e identidade

### 3.1 Hierarquia de chaves (raiz OFFLINE, sem `K_mestra` simétrica quente)

Os computadores (`par`) **nunca** armazenam a semente, a chave privada raiz Ed25519, `R_priv` nem qualquer `K_mestra` simétrica derivada da semente.

```text
Semente offline (>= 128 bits + checksum — NUNCA gravada em disco)
  ├─► Raiz Ed25519 (dono_id)  ──► assina 1x o cert admin inicial (e arbitragem/restore) → ZERADA da RAM
  └─► Par X25519 de recuperação (R_pub, R_priv)
        ├─► R_priv ──► usada APENAS no restore do zero → ZERADA da RAM
        └─► R_pub  ──► mantida nos pares para embrulhar envelopes via HPKE / sealed box

Chaves operacionais (CSPRNG 256 bits, independentes e versionadas por chave_versao):
  ├─► K_rede          (descoberta e prova de posse no handshake anti-enumeração)
  ├─► K_catalogo_vN   (escopos catalogo_dono e preferencias)
  ├─► K_bancada_vN    (por bancada_id; anel histórico { versao -> chave } para leitura)
  │     └─► K_dedup_vN = HKDF-SHA256(K_bancada_vN, "atelier-dedup-v1")
  ├─► K_cofre_sync_vN (por bancada_id; estritamente INDEPENDENTE de K_bancada!)
  └─► K_canal_vN      (v0.5.1, por canal_uuid do Chat/Swarm)
```

- **Por que sem `K_mestra` quente:** se um notebook for roubado, o atacante não possui `R_priv` nem a chave raiz; após a revogação e rotação em outro `par`, o dispositivo roubado não consegue decifrar nada gravado posteriormente, não abre envelopes selados para `R_pub` e não consegue publicar envelopes falsos aceitos pela rede (pois os hashes dos envelopes vigentes exigem assinatura de um `admin` ativo no log de dispositivos).
- **Envelopes por destinatário (HPKE / X25519):** toda chave operacional versionada (`K_rede`, `K_catalogo_vN`, `K_bancada_vN`, `K_cofre_sync_vN`, `K_canal_vN`) é distribuída em envelopes individuais cifrados para a chave pública X25519 de cada destinatário autorizado:
  - `R_pub` — permite restore completo pelo dono a partir do Librarian usando apenas a Chave de Recuperação;
  - chave X25519 de cada `par` ativo — recebe `K_rede`, `K_catalogo_vN`, `K_bancada_vN` e `K_cofre_sync_vN` dos workspaces autorizados;
  - chave X25519 de cada `companion` ativo — recebe `K_rede` e apenas `K_bancada` necessária para leitura pontual, **nunca** `K_cofre_sync`;
  - no futuro, chave X25519 de outro `dono_id` — permite compartilhar um workspace ou canal de Swarm específico sem expor os demais workspaces nem o cofre.
- **Anel histórico de versões (`{ versao -> chave }`):** cada `par` mantém versões antigas de `K_bancada` e `K_cofre_sync` somente para leitura de chunks/ops históricos; escritas novas usam sempre a `chave_versao` vigente no log assinado.
- **Armazenamento obrigatório no chaveiro nativo do SO (sem fallback em disco):**
  - Linux: Secret Service (`libsecret`); Windows 11: Windows Credential Manager; Android (v0.6.0): Android Keystore.
  - **É estritamente proibido fallback para arquivo solto em disco para chaves de rede.** Se o chaveiro nativo do SO estiver indisponível ou bloqueado, a Rede Pessoal não liga e exibe aviso claro ao usuário.

### 3.2 Log de dispositivos assinado, atestado de vigência autorrenovável e revogação

O HLC **nunca** ordena nem arbitra decisões de segurança. Toda a gestão de confiança separa **delegação/revogação** (log imutável) de **vigência operacional** (atestado renovável em P1):

- **Log de dispositivos append-only (delegações e revogações):** encadeado por `hash_anterior` (BLAKE3) e assinado em Ed25519 por um `par` com capacidade `admin` (ou pela raiz Ed25519 na criação/arbitragem). Guarda apenas delegações, aposentadorias voluntárias, revogações, `chave_versao` vigente e hashes dos envelopes — não incha com renovações periódicas.
- **Separação entre TLS e vigência (atestado assinado):**
  - O certificado TLS autentica apenas a chave do dispositivo (sem `notAfter` bloqueando o handshake TLS).
  - A vigência trafega num **atestado assinado** apresentado no primeiro frame pós-TLS (junto ao `tls_exporter`) e mantido em P1 como estado por dispositivo:
    `{ device_pub, dono_id, papel, capacidades, emitido_em, expira_em, cabeca_log: { seq, hash }, assinaturas[] }`.
- **Teto de validade e autorrenovação silenciosa:**
  - Teto máximo: **`180 dias`** para `par` (`admin`) e `librarian`; **`90 dias`** para `companion`.
  - Em qualquer contato na rede, se o atestado atual tiver mais de **7 dias**, renova silenciosamente em background (`emitido_em <= agora + 5 min`; o verificador rejeita qualquer atestado com validade acima do teto do papel).
- **Regra de duas assinaturas (testemunha diferente):**
  - Todo atestado renovado exige a assinatura do próprio dispositivo **mais** a assinatura de uma **testemunha diferente**: outro `admin` não revogado com vigência válida, **ou** o `librarian` com vigência válida (`librarian` pode testemunhar `par` e `companion`, nunca a si mesmo; `companion` nunca é testemunha).
- **Modo solo (apenas 1 PC na rede):**
  - Autorrenovação com 1 assinatura só é aceita quando, no log do verificador, o dispositivo é o único `admin` não revogado e não há `librarian` ativo.
  - **Revogação de um `admin` por outro `admin` nunca habilita modo solo:** o modo solo só é habilitado por aposentadoria voluntária assinada pelo próprio aparelho que saiu ou por revogação assinada pela raiz (Chave de Recuperação).
- **Expiração após tempo prolongado offline (`> 180 dias` para `par`, `> 90 dias` para `companion`):**
  - Exige reautorização com **1 clique + conferência SAS** em um `admin` online ou pela Chave de Recuperação.
  - **Exceção:** um `admin` aceita atestado vencido exclusivamente para renovar um `librarian` ou `companion` legítimo e não revogado.
- **Regras de delegação, revogação e defesa contra roubo:**
  1. Apenas dispositivos com capacidade `admin` podem delegar novos dispositivos ou revogar existentes (`librarian` e `companion` nunca são `admin`).
  2. **Invalidação em cascata e anulação de vigências:** revogar um dispositivo `D` invalida automaticamente delegações assinadas por `D` não reendossadas por outro `admin` ativo, **anula toda vigência onde `D` apareça como renovado ou como testemunha** (independentemente da data de expiração) e dispara evento de atenção (`sinal_atencao`) se `D` renovar via Librarian ou tentar reconectar após revogação.
  3. **Revogação mútua / fork no log:** se dois `admin`s em partição se revogarem mutuamente ou produzirem bifurcação incompatível no log de dispositivos, os dois nós envolvidos são suspensos automaticamente; a resolução exige a **Chave de Recuperação** (assinatura pela raiz Ed25519) para arbitrar a cadeia válida.
  4. **Rotação obrigatória ao revogar um `par`:** revogar um `par` incrementa imediatamente `chave_versao` e rotaciona `K_rede`, `K_catalogo`, `K_bancada` e `K_cofre_sync`, gerando novos envelopes apenas para os dispositivos restantes + `R_pub`. A UI exibe uma lista clara dos segredos do cofre presentes naquele dispositivo, recomendando a troca nos serviços de origem.
- **Proteção contra rollback pelo Librarian:** a `chave_versao` vigente de cada escopo e os hashes BLAKE3 dos envelopes correntes são publicados dentro do log assinado de dispositivos (e em `catalogo_dono` assinado), e cada atestado de vigência referencia `cabeca_log: { seq, hash }`. Um Librarian malicioso não consegue servir versões antigas de envelopes ou reverter revogações sem ser detectado na verificação de cadeia e `hash_anterior`.

### 3.3 Handle descentralizado (`@nick#4chars`) e autoria explícita

- **Handle visual:** o usuário escolhe `@nick`; o sufixo de 4 caracteres vem de `BLAKE3(pubkey_dono)` em base32 sem caracteres ambíguos (`0/o/1/l/i`). Na UI exibe `@nick` quando único e `@nick#7k2m` em caso de colisão visual.
- **Limitação explícita de segurança:** os 4 caracteres representam apenas ~20 bits e servem **exclusivamente para desambiguação visual**, não como garantia criptográfica. Toda verificação real de identidade entre humanos diferentes usa o `dono_id` completo (modelo TOFU — *Trust On First Use* — acompanhado de número de segurança de `>= 80 bits` para conferência fora de banda).
- **Campo `autor` estruturado obrigatório:** todas as entidades colaborativas (mensagens, `conversa_eventos`, notas, `sync_ops` e, na v0.5.1, `chat.db`) carregam:
  ```json
  {
    "tipo": "humano",
    "id": "<dono_id ou agente_uuid>",
    "handle": "@nick",
    "tag": "7k2m"
  }
  ```
  Registros legados sem autor recebem o `dono_id` local na migração de fundação, eliminando o pressuposto `autor = NULL`.

### 3.4 Cifra, nonce, compressão segura e AAD

- **Cifra AEAD exclusiva:** **`XChaCha20-Poly1305` com nonce aleatório de 192 bits** gerado por CSPRNG por objeto (ou derivação de subchave via `HKDF-SHA256` com salt aleatório de 256 bits por objeto). **Nonces monotônicos são proibidos** (evitando falhas catastróficas de reutilização após restore, clonagem de VM ou falha de persistência).
- **Key commitment:** todo objeto cifrado inclui `key_id = BLAKE3(chave)[..8]` autenticado no cabeçalho, evitando ataques de chaves múltiplas/ambíguas.
- **Cabeçalho autenticado e versionado:** carrega `versao_formato`, `chave_versao`, `key_id`, `compressao` (`nenhuma | deflate | lz4 | zstd`), `sinal_atencao` (flag/resumo estruturado para roteamento de eventos de atenção da v0.6.0) e `objeto_tag` opaco (ver seção 5.2).
- **AAD sem `dono_id`:**
  ```text
  AAD = (escopo_id, chave_versao, tipo_objeto, id_objeto)
  ```
  - No storage do Librarian, `id_objeto` é opaco: `HMAC-SHA256(K_escopo, uuid)`.
  - Excluir `dono_id` do AAD permite compartilhamento futuro de workspaces ou canais de Swarm entre múltiplos `dono_id`s sem quebrar o formato de armazenamento nem reescrever dados antigos.
- **Compressão segura e leve:**
  - **v0.5.0:** algoritmo em **Rust puro** (`flate2` ou `lz4_flex`), sem dependência C (`zstd-sys`) e sem janela de descompressão de 128 MB. A flag `compressao` no cabeçalho permite habilitar `zstd` no Librarian (v0.6.0) com retrocompatibilidade.
  - **Regras obrigatórias contra *side-channels* e DoS:**
    1. Comprimir sempre **por objeto individual** (nunca misturar autores ou escopos diferentes no mesmo bloco comprimido).
    2. **Nunca comprimir operações do cofre (`cofre:<uuid>`):** payloads do cofre vão com `compressao = nenhuma` direto para o AEAD.
    3. Pular compressão para arquivos já compactados (`.zip`, `.mp4`, `.jpg`, `.png`, `.webp`, `.pdf` comprimido, etc.).
    4. Aplicar **limite máximo rígido de bytes descomprimidos** antes de alocar (proteção anti-zip/zstd bomb).
    5. No storage do Librarian (v0.6.0), aplicar **padding em faixas de tamanho** (*bucketed padding*) nos objetos e operações para reduzir vazamento de comprimento.

### 3.5 Transporte mTLS em 2 canais, anti-enumeração, PAKE e descoberta cega

- **Pilha TLS:** `rustls` com backend criptográfico `ring` (já presente no `Cargo.lock` do projeto; zero dependência de `aws-lc-rs`/CMake no Windows).
- **Alcance estritamente privado:** apenas **LAN, VPN ou Tailscale**. Sem STUN/TURN público e sem relays de terceiros.
- **Escuta seletiva de interfaces:** o daemon de rede vincula apenas às interfaces explicitamente escolhidas (LAN privada e/ou interface Tailscale/VPN), **não** cegamente em `0.0.0.0`.
- **2 conexões mTLS na mesma porta TCP (zero *Head-of-Line Blocking*):**
  - Diferenciadas pelo 1º byte enviado logo após a autenticação pós-TLS, sem multiplexador customizado:
    1. **`canal_urgente`** (`TCP_NODELAY` ativo): tráfego P1 (`sync_ops`, manifesto, log de dispositivos, Handoff) + RPC ao vivo (`conversa.assinar`, comandos remotos).
    2. **`canal_carga`**: transferência de chunks de arquivos (P0 e P2), com escalonamento estrito onde chunks P0 furam a fila imediatamente antes do próximo chunk P2.
  - **Heartbeat mTLS:** ping a cada **5 segundos** e timeout de **15 segundos** no `canal_urgente`, detectando rapidamente suspensão, perda de Wi-Fi ou queda de um PC e liberando `Assumir aqui`.
- **Conexão normal (anti-enumeração e prova mútua):**
  1. Na camada TLS 1.3 externa, o servidor apresenta um **certificado efêmero/anônimo** (sem SNI, `ServerName` por IP, sem `notAfter` bloqueando o handshake), impedindo que scanners na LAN identifiquem o serviço ou coletem `dono_id`/`device_id`.
  2. No primeiro frame pós-TLS (em **até 2 segundos**), o cliente prova posse de `K_rede` enviando `HMAC-SHA256(K_rede, tls_exporter)` acompanhado da assinatura Ed25519 do seu `device_id`, da sua delegação e do seu **atestado de vigência assinado** (seção 3.2). Se falhar, expirar ou violar teto/assinaturas de vigência, o servidor **fecha a conexão silenciosamente** (sem mensagem de erro descritiva).
  3. Somente após validar `K_rede`, a delegação, o atestado de vigência e a ausência na lista de revogações, o servidor responde provando também posse de `K_rede`, sua assinatura Ed25519 sobre o `tls_exporter`, sua delegação e seu atestado de vigência.
  4. Essa prova mútua vinculada ao `tls_exporter` também protege o **restore virgem** a partir do Librarian (autenticando o servidor contra falsificação antes de confiar no log/envelopes).
- **Pareamento isolado (`ALPN: atelier-pair/1`):**
  - Aceito **exclusivamente** enquanto o usuário mantiver a janela de pareamento aberta no dispositivo confiável (TTL curto, ex.: 3 minutos; **máximo de 3 tentativas** por código gerado, encerrando a janela ao estourar).
  - **Via código curto:** executa **PAKE (CPace ou SPAKE2)** com segredo de `>= 40 bits` de entropia efetiva + exibição obrigatória de **SAS de 6 dígitos** derivado do transcript do handshake nas **duas telas**, exigindo confirmação humana antes da emissão do certificado.
  - **Via QR Code:** o QR carrega o **fingerprint criptográfico do servidor** (autenticando diretamente o canal TLS contra MITM), token efêmero de pareamento e os endereços candidatos (LAN + Tailscale).
- **Descoberta local (UDP multicast próprio, sem DNS-SD / `.local`):**
  - Não usa mDNS/DNS-SD nem anuncia hostname `.local`, nome do PC, usuário ou sistema operacional.
  - Emite apenas pacotes UDP multicast proprietários contendo `rede_tag || nonce`, onde `rede_tag = trunc128(HMAC-SHA256(K_rede, "atelier-disc-v2" || epoch_hora || nonce))` (tolerância de ±1 época).
  - Atua apenas como **acelerador oportunista na LAN**, complementando endereços salvos manualmente, Tailscale MagicDNS e troca autenticada de endereços (*gossip*) dentro do túnel mTLS.

---

## 4. Modelo de ameaça

| Ameaça / Adversário | Como a especificação protege |
|---|---|
| **Observador passivo ou scanner na mesma LAN / Wi-Fi compartilhado** | Escuta seletiva por interface; UDP multicast cego (`rede_tag \|\| nonce`, sem nomes/SO); TLS externo anônimo sem SNI; encerramento silencioso em 2s sem prova `HMAC(K_rede, tls_exporter)`; tráfego 100% cifrado. |
| **Atacante ativo (MITM) no pareamento ou na rede** | `ALPN atelier-pair/1` fechado fora da janela explícita; limite de 3 tentativas; PAKE + SAS nas duas telas (código curto) ou fingerprint no QR; prova mútua amarrada ao `tls_exporter`. |
| **Librarian curioso ou comprometido (v0.6.0)** | Armazenamento 100% Zero-Knowledge (`XChaCha20-Poly1305`, `objeto_tag` opaco, `id_objeto` por HMAC, padding em faixas); jamais possui chaves de leitura; ataque de rollback bloqueado pelo log assinado de dispositivos (`hash_anterior`, `chave_versao` e hashes dos envelopes). |
| **Notebook ou celular perdido/roubado** | Sem semente nem `K_mestra` quente em disco; revogação distribuída derruba conexões, anula vigências onde o aparelho é renovado ou testemunha, dispara `sinal_atencao` em tentativa de renovação via Librarian ou reconexão pós-revogação e dispara rotação de `K_rede`/`K_catalogo`/`K_bancada`/`K_cofre_sync`; `companion` nunca recebe cofre nem pode puxar Bastão. |
| **Companion comprometido tentando RCE no PC** | Allowlist de RPC própria (nunca proxy de `127.0.0.1`); `yolo` e `cwd` estritamente locais; `segredo ler` proibido via remoto; `companion` nasce somente com `assinar`/`responder`/`parar`; aprovação de permissão exige assinatura com Android Keystore + biometria sobre `(permissao_id, sha256(comando_exibido), expira_em)`; kill-switch local e auditoria por `device_id`. |

### Riscos residuais aceitos (com transparência)
1. **Metadados de camada 2/3 na LAN:** mesmo com descoberta cega, o endereço **IP e MAC de origem** e o volume aproximado de tráfego TCP entre duas máquinas na mesma rede local continuam observáveis por quem controla o roteador/switch.
2. **Dados já baixados antes do roubo de um `par`:** um computador já autenticado e roubado desbloqueado (ou cujo usuário do SO seja comprometido) ainda consegue ler os arquivos e registros do cofre que já estavam localmente em disco até o momento do roubo. Por isso, ao revogar um `par`, a UI apresenta a lista dos segredos presentes naquele cofre recomendados para rotação nos serviços de destino.
3. **Roubo simultâneo de dois `par`es `admin`:** dois notebooks `admin` roubados juntos podem se testemunhar mutuamente para renovar vigências enquanto permanecerem sem revogação; a mitigação é revogá-los por outro `admin` ou pela Chave de Recuperação (raiz Ed25519).
4. **Processos/agentes sob o mesmo usuário do SO:** o keyring nativo protege chaves em repouso contra leitura casual em disco, mas processos executando com o mesmo UID/sessão do usuário (incluindo agentes locais fora de sandbox de kernel) compartilham o perímetro do sistema operacional. As travas de controle remoto protegem a fronteira de rede e o acionamento remoto, não substituem isolamento de SO.

---

## 5. Modelo de dados distribuído, SQLite, `atelier-mcp` e consistência

### 5.1 Escopos sincronizados e `catalogo_dono`

Em vez de misturar domínios no mesmo log, a sincronização é particionada em escopos independentes com chaves e watermarks próprios:

| Escopo | Chave simétrica | Onde persiste localmente | Versão |
|---|---|---|---|
| `catalogo_dono` | `K_catalogo` (versionada, envelope p/ `par` + `R_pub`) | `~/atelier/catalogo_dono.db` (ou estado global) — guarda nomes/metadados dos workspaces (hoje só no `config.toml`), `@nick`, envelopes de chaves e o log assinado de dispositivos/revogações (onde o registro de cada `par` já carrega `os`, `agentes_disponiveis` e `aceita_worker: bool`, sempre `false` na v0.5.0; gancho da issue #134) | **v0.5.0** |
| `bancada:<uuid>` | `K_bancada_vN` | `sync_ops` em `<workspace>/atelier.db` | **v0.5.0** |
| `cofre:<uuid>` | `K_cofre_sync_vN` (independente de `K_bancada_vN`) | `cofre_sync_ops` **dentro do próprio `<workspace>/cofre.db` cifrado** (nunca em `atelier.db`) | **v0.5.0** |
| `preferencias` | `K_catalogo` | Preferências globais em `config.toml` (`Estado.cfg`) | **v0.5.0** |
| `canal:<uuid>` | `K_canal_vN` | Partição por canal em `chat.db` | **v0.5.1** |

### 5.2 Row-State Log compactado por `objeto_tag`, conflitos e anti-ressurreição

Em vez de combinar deltas parciais com snapshots P1 separados, o protocolo adota um **Row-State Log Compactado**:

- **Estado completo por linha:** cada entrada em `sync_ops` contém o estado completo serializado da linha afetada (com UUIDs no lugar de `id`s inteiros), acompanhado de:
  - `op_id`, `seq` local monotônico, `device_id`, `hlc`, `autor` estruturado e **contexto causal / vetor de versão** (último `(hlc, device_id)` conhecido daquela entidade antes da edição);
  - **assinatura Ed25519** pelo `device_id` emissor. Na recepção, todo nó verifica: (a) certificado válido e não revogado; (b) `autor.id == dono_id` da delegação (quando `autor.tipo == "humano"`); (c) relógio HLC aceito no máximo até `agora_local + 5 minutos` (rejeitando/clampando relógios disparados para o futuro).
- **Merge por propriedade em `itens.props`:** toda linha de `itens` carrega `props_hlc: Map<prop_uuid, HLC>`. Edições concorrentes em propriedades diferentes do mesmo documento (ex.: PC A muda `status`, PC B muda `prioridade`) fazem merge sem perda; conflito na mesma propriedade resolve via LWW determinístico `(HLC DESC, device_id DESC)`.
- **Preservação de conflitos de texto com detecção causal:** quando duas edições em `itens.corpo` ou `notas.texto` são **realmente concorrentes** (detectado pelo contexto causal — uma não conhecia a outra), a vencedora por `(HLC DESC, device_id DESC)` fica ativa e a perdedora é gravada automaticamente na tabela `versoes` com marcação explícita de conflito, acendendo `⚠ Conflito salvo` na barra de status.
- **Compactação Zero-Knowledge por `objeto_tag`:**
  - O cabeçalho externo de cada operação leva `objeto_tag = BLAKE3_keyed(K_escopo, tabela || uuid)`.
  - O Librarian (e a compactação local) consegue manter apenas a versão mais recente de cada `objeto_tag` (e tombstones vigentes) **sem decifrar uma única linha**.
- **Anti-ressurreição (poda e épocas):**
  - Tombstones (`apagado_em`) têm janela segura de retenção (ex.: 60 dias) controlada por uma **época / cutoff de poda** registrada no escopo.
  - Se um nó retornar após tempo superior ao cutoff (watermark mais antigo que a época de poda), executa **rebase limpo** sobre o estado compactado vigente e reaplica apenas sua cauda local ainda não enviada.
  - **Regra anti-ressurreição:** uma operação de atualização cujo UUID não existe e é anterior/concorrente ao cutoff ou a um tombstone conhecido **nunca** recria a entidade apagada.
- **Identidade de encarnação:** após restore do zero ou clonagem acidental de pasta de banco, o nó gera nova encarnação (`device_id`/sufixo de encarnação), impedindo regressão de `seq`, HLC ou `mandatario_geracao`.

### 5.3 Transação atômica, multi-processo com `atelier-mcp` e Aplicador cru

- **Atomicidade no banco (`db::*`):** toda escrita mutável no SQLite grava a linha de domínio, avança o HLC (`max(wall_ms, ultimo_hlc_db + 1)`) e insere o registro em `sync_ops` **dentro da mesma transação SQLite**, lendo o `device_id` local de `~/atelier/device.toml`. Nunca se copia arquivo `.db` aberto pela rede.
- **Integração com `atelier-mcp` (processo separado):**
  - Quando o app desktop estiver aberto (`127.0.0.1:7477`), `atelier-mcp` notifica o motor de rede após escrita via `POST /api/sync/notificar` e solicita hidratação P0 de arquivos remotos via `POST /api/sync/hidratar`.
  - Quando o app desktop estiver fechado, `atelier-mcp` continua gravando normalmente na mesma transação SQLite + `sync_ops` (que será drenada assim que o app abrir); se tentar ler um arquivo em estado `remoto`, retorna erro explícito indicando que o app precisa estar aberto para baixar o arquivo.
- **Caixa de entrada persistente e ordenação causal:** operações recebidas entram primeiro numa caixa de entrada persistente; dependências por UUID (ex.: `nota` antes do `item`, `conversa_evento` antes da `conversa`) aguardam de forma durável até a chegada da entidade pai, eliminando falhas de *foreign key* e órfãos.
- **Aplicador em camada crua de storage (sem efeitos colaterais):**
  - A aplicação de `sync_ops` remotas executa em funções cruas de persistência, **nunca** chamando rotinas de domínio que disparam criação automática de notas, visões padrão ou códigos duplicados.
  - **Proibido `INSERT OR REPLACE`:** evita disparo acidental de `ON DELETE CASCADE` e duplicação de registros no índice FTS5. Usar `INSERT ... ON CONFLICT(uuid) DO UPDATE` explícito + atualização controlada de FTS5 e reindexação de `mencoes` e `ligacoes`.

### 5.4 Migração única de fundação e catálogo completo de tradução `id ↔ uuid`

Uma única migração versionada adiciona `bancada_id`, UUIDs em todas as entidades sincronizáveis (mantendo `id` inteiros locais para compatibilidade com UI, API HTTP e MCP), HLC, tombstones, `autor` estruturado, colunas do Bastão, `ultimo_os`, `executor_device_id` em `conversa_tarefas` (na v0.5.0 sempre preenchida com o `device_id` do pai, blindando `recuperar()`/`andar()` e deixando o schema pronto para Worker Remoto #134 sem nova migration), `evento_uuid`/`mandatario_geracao`/revisão em `conversa_eventos`, `props_hlc` em `itens`, tabela `sync_arquivos` e migra anexos de conversa para `<workspace>/conversas/<conversa_uuid>/` com nomes baseados em hash `BLAKE3` (eliminando colisões como `conversas/<id>/colado-1.txt`).

**Catálogo obrigatório de tradução `id ↔ uuid` na borda de serialização/aplicação:**

| Tabela / Campo | Referências traduzidas (`id_local ↔ uuid`) |
|---|---|
| `itens.props` | Chaves de propriedade (`prop_id`), valores de relação/referência a itens |
| `modelos.props` | Chaves de propriedade e valores relacionais |
| `propriedades.config` | Referências em listas dinâmicas, tipos-alvo e filtros internos |
| `visoes.filtro` | `tipos`, `props`, `datas`, `livres` |
| `visoes.config` | `agrupar_por`, `colunas`, `larguras`, `ordenar.prop`, `arvore.prop`, `secoes[].filtro` |
| `versoes.alvo_id` | UUID do `item` ou `nota` alvo |
| `conversas` | `item_id`, `pai_id`, `estado` (referências internas) |
| `conversa_tarefas` | `pai_id`, `conversa_id` (não `filha_id`), `executor_device_id` (já é UUID/`device_id`) e `pasta` (normalizar caminhos internos do workspace para `@bancada/...`; caminhos externos fora do workspace nunca são criados/executados cegamente em outro dispositivo, seguindo a mesma regra anti-RCE de `cwd`) |
| `pendencias` | `conversa_id`, `item_id` |
| `conversa_eventos.dados` | IDs embutidos e caminhos `@bancada/conversas/<conversa_uuid>/...` |

### 5.5 Política determinística para colisões `UNIQUE`

| Restrição `UNIQUE` | Resolução determinística (preservando ambos os UUIDs) |
|---|---|
| `tipos.nome`, `propriedades.nome`, `consultas.nome` | O perdedor por `(HLC DESC, device_id DESC)` é renomeado deterministicamente para `"<Nome> (2)"` (ou próximo sufixo livre), preservando ambos os UUIDs e referências. |
| `itens.codigo` | O perdedor recebe novo código gerado deterministicamente, atualizando referências/menções locais ao código antigo. |
| `modelo_padrao` | Desempate determinístico por `(HLC DESC, device_id DESC)` mantendo apenas um padrão ativo por tipo. |
| Workspaces pré-existentes com mesmo nome no 1º pareamento | Nunca faz merge cego: o usuário escolhe entre *"Pasta separada"* ou *"Arquivar local e usar a da rede"*. |

### 5.6 Cofre por workspace (`cofre.db`) e Preferências globais

- **Cofre (`cofre:<uuid>`):**
  - A chave local do SQLite3MC (cifra em repouso no disco) é estritamente separada de `K_cofre_sync_vN` (cifra de rede/envelopes).
  - No chaveiro nativo do SO, as chaves do cofre são indexadas por `bancada_id` (permitindo renomear ou mover pastas locais sem perder acesso).
  - O log `cofre_sync_ops` vive **dentro do próprio `<workspace>/cofre.db` cifrado** — nunca vaza metadados ou entradas do cofre para `atelier.db`.
  - Payloads do cofre são cifrados com `XChaCha20-Poly1305` sob `K_cofre_sync_vN` **sem compressão**, com envelopes entregues apenas a `R_pub` e `par`es autorizados (jamais a `companion`).
- **Preferências globais (`config.toml`):**
  - **Sincronizam em P1:** tema, idioma, painel padrão, agente padrão, editor, atalhos, gráficos, regras do orquestrador e flags gerais de uso (exceto `yolo` e `cwd`).
  - **Estritamente locais (nunca sincronizam):** caminhos locais dos workspaces, `cwd` (pasta de trabalho) de conversas, `yolo`, workspace ativo, posição/tamanho de janela, monitor, bandeja, zoom, atalho de captura, telemetria local, backup e lixeira locais.
  - **Aplicação segura:** atualizações remotas são aplicadas sob o lock de `Estado.cfg` com escrita atômica (arquivo temporário + `rename`) seguida de broadcast para todas as janelas abertas.

---

## 6. Continuidade entre máquinas: Bastão, Orquestrador, Controle Remoto e Handoff

### 6.1 Bastão sobre a árvore inteira e integração com o Orquestrador

A coordenação de execução acontece **por árvore de conversa** (conversa pai + suas `conversa_tarefas` + conversas filhas ligadas por `pai_id`), impedindo que um PC execute a conversa pai enquanto outro executa uma tarefa filha da mesma orquestração.

- **Estado do Bastão em P1:** `mandatario_device_id`, `mandatario_geracao` (`u64` monotônico como *fencing token*), `mandatario_turno_ativo` (`ocioso | executando`, com `turno_id`) e `ultimo_os` (`linux | windows`).
- **Separação entre coordenação e execução no schema:** `mandatario_device_id` (na conversa pai) governa **quem orquestra/coordena** a árvore, enquanto `executor_device_id` (em cada linha de `conversa_tarefas`) governa **quem executa** aquela tarefa (na v0.5.0 sempre igual ao `mandatario_device_id` do pai; pronto para Worker Remoto #134 no futuro).
- **Sessões, `yolo` e `cwd` continuam estritamente locais:** `conversas.sessao`, `sessao_agente`, `yolo` e `cwd` **nunca** sincronizam entre máquinas.
- **Invariantes do motor de conversas (`core/src/conversa/`):**
  - **`orquestra.rs` e `recuperar()`:** ao inicializar o app e ao avançar a fila, `recuperar()` e `andar()` filtram tarefas cujo `executor_device_id == local_device_id` — **nunca** matam, marcam como abortadas ou executam tarefas sob custódia de outro `device_id`.
  - **`ver_se_fechou()`:** contabiliza assinantes remotos ativos via `conversa.assinar` (outro `par` ou `companion`) para não encerrar o ator de conversa enquanto houver observador remoto conectado.
  - **`VIVAS` em RAM:** sempre que o aplicador de sync atualiza uma conversa carregada em memória, envia `Cmd::SyncAplicado` ao ator correspondente em `VIVAS`, impedindo que a próxima gravação da RAM sobrescreva estado sincronizado mais recente.

### 6.2 Streaming efêmero, `conversa_eventos` e *split-brain* via `ramo()`

- **Streaming efêmero (zero poluição de `sync_ops`):** os ticks periódicos de ~400ms do `Ator::gravar()` durante a geração de resposta fluem **exclusivamente** pelo RPC efêmero `conversa.assinar` sobre `canal_urgente`. O motor grava em `sync_ops` apenas ao **finalizar** cada evento/turno, além da operação explícita `conversa.cortar` (quando o histórico é aparado/editado).
- **Esquema de `conversa_eventos`:** inclui `evento_uuid`, `mandatario_geracao` e `revisao`.
- **Resolução de *split-brain* offline sem corrupção:** se dois `par`es assumirem a mesma conversa durante uma partição de rede, o vencedor determinístico do Bastão é `(mandatario_geracao DESC, HLC DESC, device_id DESC)`. Ao reconectar, o perdedor encerra o agente local e o motor materializa automaticamente os eventos divergentes numa conversa bifurcada usando a mecânica existente de **`ramo()`**, intitulada `"<Título> (conflito offline — <dispositivo>)"`, mantendo o fio principal intacto.

### 6.3 Protocolo RPC unificado e segurança anti-RCE

Quando o usuário abre no PC B (ou no Companion na v0.6.0) uma conversa cujo mandatário atual (PC A) está online, todas as ações fluem por **RPC autenticado sobre o `canal_urgente` mTLS** direto para o mandatário atual — nunca existe um "PC mestre"; se o Bastão migrar de PC A para PC B, o Companion redireciona sua assinatura automaticamente para PC B.

- **Allowlist estrita de RPC (nunca repassa para a API HTTP local `127.0.0.1`):**

| RPC | Descrição | `par` (não detentor) | `companion` (v0.6.0) |
|---|---|---|---|
| `conversa.assinar` | Assina streaming efêmero de `conversa_eventos` e estado do Bastão | Sim | Sim (habilitado por padrão) |
| `conversa.cmd` (`responder`, `parar`) | Responde `perguntar` ou interrompe turno em andamento | Sim | Sim (habilitado por padrão) |
| `conversa.cmd` (`enviar`, `permissao`) | Envia mensagem ao agente ou aprova/recusa permissão pendente | Sim | **Opt-in por conversa** + regras abaixo |
| `conversa.cmd` (`trocar`) | Troca agente/modelo configurado na conversa | Sim | Não |
| `conversa.anexo` | Solicita leitura/exportação pontual de anexo sob demanda (P0) | Sim | Sim (somente sob demanda; comando sempre roda no mandatário) |
| `conversa.assumir` | Puxa o Bastão para o dispositivo solicitante (`geracao + 1`) | **Sim** | **Proibido** |

- **Idempotência durável de RPC:** todo comando remoto carrega um `request_uuid` persistido e vinculado a `(conversa_uuid, geracao, alvo)`. O mandatário persiste a intenção do comando antes de despachar ao CLI local (corrigindo também `Ator::gravar()` para nunca limpar `sujos` em caso de erro de escrita), evitando execução duplicada em reconexões.
- **Travas duras anti-RCE no controle remoto:**
  1. **Estritamente proibido via RPC remoto:** `segredo ler`, ligar modo `yolo` e alterar `cwd` (pasta de trabalho) da conversa.
  2. **Escopo mínimo no `companion`:** nasce apenas com `assinar`, `responder` e `parar`; `enviar` e `permissao` são opt-in explícitos por conversa no `par`.
  3. **Aprovação remota de permissão no `companion`:** assina `(permissao_id, sha256(comando_exibido), expira_em)` usando chave protegida no **Android Keystore com biometria obrigatória**; o mandatário valida a assinatura, o hash exato do comando exibido e a expiração antes de liberar.
  4. **Kill-switch e auditoria:** interruptor local de bloqueio imediato do controle remoto em **Configurações → Rede** + registro de auditoria local vinculando cada comando remoto ao `device_id` solicitante.

### 6.4 `Assumir aqui`, troca de SO (Linux ↔ Windows) e Handoff

- **Sem popup/modal de confirmação:** clicar em `Assumir aqui` inicia a assunção imediatamente. Exibe apenas um badge discreto ao lado se ainda houver arquivos da pasta de trabalho baixando (ex.: `! 3 · 300 MB ↓`), sem travar o clique.
- **Dois modos explícitos de assunção:**
  1. **Transferência segura (mandatário anterior online):** envia `conversa.assumir` / `conversa.parar` ao mandatário atual, **congela o escalonador de novas tarefas da árvore**, drena o turno ativo e as tarefas filhas em curso, aguarda a fronteira P1 ficar 100% em dia e só então incrementa `mandatario_geracao` e sobe o agente local.
  2. **Assunção offline (mandatário anterior inalcançável — detectado em <= 15s pelo heartbeat):** permitida desde que a fronteira P1 local já estivesse em dia com a última fronteira conhecida antes da desconexão; promove `mandatario_geracao + 1` localmente, assumindo o risco explícito de bifurcação limpa via `ramo()` caso o outro PC também produza eventos offline.
- **Retomada e troca de SO (`Linux ↔ Windows`):**
  - **Pré-checagem antes de concluir `Assumir aqui`:** verifica se o **CLI** e os **MCPs** necessários para a conversa estão disponíveis nesta máquina; se faltar algum, trava a assunção exibindo o motivo claro em vez de subir um agente quebrado.
  - **Mapeamento local de `cwd` (zero `create_dir_all(&cwd)` cego):** nunca cria nem usa cegamente um caminho originado em outro SO. Se o `cwd` externo ainda não estiver mapeado nesta máquina, pergunta uma única vez ao usuário e salva o mapeamento localmente.
  - **Segurança cross-OS ao assumir e executar:**
    - Aprovações e allowlists de comandos ficam estritamente vinculadas a **`(device_id, SO, shell)`** (uma aprovação concedida no Linux/bash nunca vale no Windows/PowerShell e vice-versa).
    - No Windows, lança agentes, hooks e terminais sempre com **`NoDefaultCurrentDirectoryInExePath=1`** (impedindo sequestro de binário pela pasta de trabalho) e força **UTF-8** (`pwsh` 7 ou `$PSDefaultParameterValues['*:Encoding']='utf8'` + `[Console]::OutputEncoding`).
    - Exibe aviso explícito ao assumir caso a pasta contenha `.mcp.json` ou `.claude/settings.json` com caminhos absolutos ou comandos específicos de outro SO.
  - **Contexto automático de retomada (`precisa_historico = true`):**
    - Reconstrói o contexto a partir de `conversa_eventos`, informando `SO anterior → SO atual`, shell atual, `cwd` local e lembrando explicitamente ao agente que **terminais e processos/servidores locais (`localhost:porta`) abertos no outro PC não vieram junto** (além de adaptar caminhos, ferramentas e scripts `.sh` ↔ `.ps1` quando `ultimo_os != os_atual`).
    - Se ainda restarem arquivos pesados baixando em P0, injeta **1 linha discreta** listando os caminhos relativos ainda em download (sem FUSE e sem interceptar tools nativas dos CLIs).
- **Handoff de tela (contexto por UUID, nunca geometria):**
  - Sincronizado em P1 como `{ ultimo_device_id, ultimo_device_nome, bancada_id, item_uuid | null, conversa_uuid, atualizado_em }` (zero id inteiro local de workspace; o destino resolve para o `id_local` do workspace).
  - Nunca sincroniza posição de janela, tamanho, monitor nem zoom.

---

## 7. Arquivos, Lazy Load não-bloqueante, Watcher e Barra de Status

### 7.1 Faixas de prioridade (P1, P0 e P2) e fronteira P1 verificável

| Faixa | Canal mTLS | O que trafega | Objetivo |
|---|---|---|---|
| **P1 — Prioritária** | `canal_urgente` | `sync_ops` (`atelier.db`, `cofre.db`, `catalogo_dono`, `preferencias`), `conversa_eventos` finalizados, Bastão, Handoff, log de dispositivos e manifesto `sync_arquivos` | **< 1 segundo** para deltas pequenos em conexão estabelecida; sua conclusão libera `Assumir aqui` |
| **P0 — Fura-fila ("menores primeiro")** | `canal_carga` (prioridade sobre P2) | Arquivos `remoto` da pasta de trabalho da conversa aberta ou requisitados pela UI / `atelier-mcp` / `conversa.anexo`; `.zip` de `aposentados/` ao clicar em Restaurar | Hidratação quase instantânea de textos, `.md`, `.json`, código e imagens pequenas antes de binários gigantes |
| **P2 — Carga (background)** | `canal_carga` | Demais chunks de arquivos de `itens/` e `conversas/` dos workspaces sincronizados | Convergência total em segundo plano sem competir com P1 nem P0 |

- **Fronteira P1 verificável:** um workspace só é considerado "P1 em dia" (liberando `✓ Sincronizado` e `Assumir aqui`) quando `aplicado_local >= alvo_anunciado` **sem lacunas de sequência nem operações presas na caixa de entrada causal**. O `alvo_anunciado` é **congelado no início da rodada de verificação**, evitando perseguir infinitamente um fluxo contínuo de escritas novas.

### 7.2 Manifesto, `explorador.rs` e Lazy Load sem travar HTTP/1.1 nem `miniatura::VAGAS`

- **Manifesto (`sync_arquivos`, em P1):** `arquivo_uuid`, `caminho_relativo`, `tamanho_bytes`, `sha256_total`, `chunks[]` (hashes `BLAKE3` + tamanho), **`executavel: bool`** (somente POSIX altera `+x`; o Windows nunca sobrescreve esse bit), `hlc`, `apagado_em`, `ultimo_sha256_sincronizado` e estado local derivado (`local | baixando | remoto`).
  - **Exclusões padrão no manifesto:** `.git/`, `node_modules/`, `.venv/`, `__pycache__/`, `target/`, `*.local.*` (ex.: `.claude/settings.local.json`), além de regras adicionais definidas em **`.atelierignore`**.
- **Merge no Explorador:** `core/src/explorador.rs::explorar()` faz merge dos arquivos presentes em disco com as entradas `remoto` e `baixando` de `sync_arquivos`, exibindo a árvore completa imediatamente após P1 com ícone discreto `↓` nos arquivos ainda não hidratados.
- **Lazy Load não-bloqueante (protegendo o pool de 6 sockets HTTP/1.1 e `miniatura::VAGAS`):**
  - Toda rota de leitura/miniatura consulta o manifesto **antes** de chamar `canonicalize()` e **antes** de adquirir uma vaga de `miniatura::VAGAS`.
  - Se o arquivo estiver `remoto`/`baixando`, promove-o imediatamente ao topo de **P0** (ordenado por `tamanho_bytes ASC`):
    - **Arquivos `<= 5 MB`:** aguarda hidratação de forma síncrona por até **5 segundos** e entrega o conteúdo diretamente (ou cai para o fluxo assíncrono se estourar 5s).
    - **Arquivos `> 5 MB` (ou timeout > 5s):** responde imediatamente **`202 Accepted`** com payload de progresso (`arquivo_uuid`, bytes baixados/totais) sem segurar o socket HTTP nem ocupar vaga de miniatura; a UI atualiza automaticamente via evento WebSocket assim que o download conclui.

### 7.3 Download em staging, proteção `MOVE/DELETE vs. EDIT`, watcher e sanitização

- **Download em staging atômico:** chunks P0/P2 (ex.: 512 KB, deduplicados por `BLAKE3_keyed(K_dedup_vN, chunk)`) são baixados, validados e montados em pasta de staging fora do watcher; só ao fechar o hash total (`sha256_total`) o arquivo é movido atomicamente para o destino final, com supressão de eco no watcher.
- **Proteção contra perda em conflito `MOVE / DELETE vs. EDIT`:**
  - Antes de aplicar qualquer `OVERWRITE`, `RENAME` ou `TOMBSTONE` remoto sobre um arquivo local, o motor calcula o hash atual em disco.
  - Se `sha256_disco_atual != ultimo_sha256_sincronizado` (há edição local não enviada), a versão local é movida atomicamente para `.atelier-versoes/` dentro do workspace antes de aplicar a operação remota, acendendo `⚠ Conflito salvo`.
  - A pasta `.atelier-versoes/` é estritamente local e **filtrada** em `core/src/explorador.rs` e `core/src/aposentar.rs` (não entra em sync nem em pacotes de aposentadoria).
- **Watcher `notify` não-recursivo e seguro:**
  - Monitora seletivamente os diretórios de workspace sem varrer recursivamente árvores pesadas, pulando `.git/`, `node_modules/`, `.venv/`, `__pycache__/`, `target/`, `*.local.*`, `.atelier-versoes/`, `backups/`, `aposentados/` e entradas de `.atelierignore`.
  - **Integridade, sanitização e portabilidade Linux ↔ Windows:**
    - **Sync byte a byte** sem conversão automática de EOL (`LF`/`CRLF` preservados integralmente).
    - No Windows, toda abertura/gravação de arquivo usa o prefixo **`\\?\`** (evitando falhas de `MAX_PATH`).
    - Normalização para `/`, preservação de `executavel: bool` só em POSIX, proibição de symlinks, rejeição estrita de *path traversal* (`..`), letras de drive Windows (`C:`), *Alternate Data Streams* (`:`), nomes reservados do Windows (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`), espaços/pontos finais e detecção/resolução determinística de **colisões *case-insensitive*** ao sincronizar Linux → Windows.

### 7.4 `aposentados/*.zip`
- **Na v0.5.0:** sincroniza apenas o manifesto/nomes dos arquivos `aposentados/*.zip` em P1 (sem criar índice FTS novo nesta versão); nos `par`es o `.zip` é baixado em P0 sob demanda ao clicar em **Restaurar**.
- **Na v0.5.1:** eventual melhoria dedicada de busca em `aposentados/`.
- **Na v0.6.0:** o Librarian retém 100% dos `.zip` cifrados para cold storage e restore completo.

### 7.5 Indicador na barra de status (estilo Kazaa / Torrent) e popover
Visível discretamente na barra de status enquanto a Rede Pessoal estiver ligada:

- **Transferindo:** `↓ 8,4 MB/s · 2/5` ou `↑ 320 KB/s`.
- **P1 em dia:** `✓ Sincronizado` em verde (ou `✓ P1 · ↓ 48 MB` enquanto P2 drena em background) — confirmação visual de que `Assumir aqui` está liberado.
- **Estados especiais:** `○ Offline`, `⏸ Rede pausada · N pendências`, `⚠ Conflito salvo`.
- **Popover ao clicar:** (1) pares e Librarian online/offline com rota (LAN / Tailscale); (2) progresso separado de P1, P0 e P2; (3) atalho de **Handoff**; (4) botão **Pausar rede / Retomar rede**; (5) atalho para **Configurações → Rede**.

---

## 8. Marcos seguintes: v0.5.1 (Chat/Swarm) e v0.6.0 (Librarian + Companion)

### 8.1 v0.5.1 — Sync de `chat.db` (Swarm)
- Particionado por escopo **`canal:<uuid>`** com sua própria chave `K_canal_vN` e o mesmo modelo Row-State Log + `autor` estruturado da v0.5.0.
- Adiciona `executor_device_id` na tabela `chamados`, corrigindo `recomecar()` para recuperar apenas chamados pertencentes ao dispositivo local.
- Define política determinística sem colisão para endereços curtos e papéis de agentes entre máquinas, preservando a garantia de que endereços já exibidos não mudam de destino.
- **Quarentena de executáveis/scripts de terceiros (Swarm multi-humano):** arquivos potencialmente executáveis (`.exe`, `.bat`, `.cmd`, `.ps1`, `.com`, `.scr`, `.lnk`, `.sh`) originados de outro `dono_id` entram em quarentena (sem bit `+x` nem execução automática) até aprovação explícita do usuário local.
- Inclui eventual melhoria de busca sobre documentos em `aposentados/`.

### 8.2 v0.6.0 — Librarian em Docker (headless 24/7)
- Empacotado em imagem Docker minimalista (`linux/amd64` e `linux/arm64`) com volume único persistente e configuração mínima via TOML/variáveis de ambiente.
- **Armazenamento Zero-Knowledge compactado:** retém 100% dos workspaces, `cofre.db` (cifrado), `catalogo_dono`, `preferencias`, `canal:<uuid>`, chunks e `aposentados/*.zip`, compactando versões antigas por `objeto_tag` opaco sem jamais decifrar conteúdo, com padding em faixas e suporte opcional a `zstd` via flag `compressao` no cabeçalho.
- **Restore do zero:** um novo computador equipado apenas com a Chave de Recuperação autentica o Librarian (prova mútua + validação do log assinado), abre os envelopes endereçados a `R_pub` com `R_priv` em RAM e reconstrói 100% do estado local.
- **Política de fonte nos `par`es (`par > librarian`):** todo `par` busca deltas/chunks preferencialmente de outro `par` online (dado quente na LAN), usando o Librarian apenas como fallback.
- **Escalonamento interno (*Ingestão > Servir* sem starvation):** fila de escrita (Ingestão) tem prioridade máxima para confirmar ACKs rapidamente antes de o usuário fechar o notebook; a fila de leitura (Servir) possui **piso mínimo garantido** (~20% dos slots de I/O e banda sob carga pesada), impedindo starvation de downloads P0 ou restores.
- **Multi-usuário opcional:** suporta múltiplos `dono_id`s isolados por ACL mTLS e namespaces em disco, com deduplicação estritamente isolada por `K_dedup_vN` (zero *cross-user dedup side-channel*).

### 8.3 v0.6.0 — Companion Android (APK exclusivo Android)
- Consome exatamente a mesma pilha mTLS (`canal_urgente` + `canal_carga`), o mesmo RPC unificado (seção 6.3) e o barramento de eventos `sinal_atencao` já estruturado na v0.5.0 (pergunta do agente, pedido de permissão, pedido de ajuda no Chat/Swarm, tarefa concluída e conflito salvo).
- Fala sempre com o **mandatário atual** da conversa (redirecionando automaticamente quando o Bastão mudar de PC).
- Arquivos só são abertos/exportados sob demanda via `conversa.anexo` (P0); comandos rodam sempre no mandatário.
- **Push em tela bloqueada (decisão da v0.6.0 em rede 100% privada):** avaliar e escolher entre:
  1. **Foreground Service Android mantendo túnel mTLS direto** via LAN/Tailscale (zero infra extra; medir bateria e confiabilidade sob Doze/OEMs);
  2. **UnifiedPush / `ntfy` auto-hospedado** junto ao Librarian no NAS/servidor (payload opaco/cifrado ponta a ponta, delegando o *wake-up* confiável do Android).

---

## 9. Plano de fatiamento da v0.5.0 (6 fatias + simulador determinístico)

Cada fatia entrega código compilando, testado e verificável ponta a ponta:

1. **Fatia 1 — Fundação de dados, tradutor completo, `sync_ops` e Simulador de 3 Réplicas (sem rede):**
   Migração única de `atelier.db`, Row-State + `props_hlc` + `evento_uuid`/`mandatario_geracao`/revisão + `autor` estruturado + `executor_device_id` em `conversa_tarefas` + anexos em `conversas/<conversa_uuid>/` (nomes `BLAKE3`) + tradutor completo `id ↔ uuid` (incluindo normalização de `conversa_tarefas.pasta` para `@bancada/...`) + camada crua de aplicação (sem `INSERT OR REPLACE`, reindexando `mencoes`/`ligacoes`) + compatibilidade com `atelier-mcp` + **simulador determinístico em memória com 3 réplicas SQLite** validando convergência, ordenação de FKs, colisões `UNIQUE`, lacunas, anti-ressurreição e conflitos antes de abrir um único socket.

2. **Fatia 2 — Identidade em 2 níveis (raiz offline + HPKE), Log Assinado, Atestado de Vigência, mTLS (2 canais), PAKE/Pareamento e Modo Offline:**
   Módulo `core/src/rede/` atrás da feature flag `rede` (`rustls` + `ring`), semente offline (`dono_id` + `R_pub`/`R_priv`, sem `K_mestra` quente e sem fallback em arquivo para chaves de rede), log assinado de dispositivos (delegações/revogações, com `os`, `agentes_disponiveis` e `aceita_worker: bool` — sempre `false` na v0.5.0 — no registro de `par` em `catalogo_dono`) separado do **atestado de vigência autorrenovável** (`180d` `par`/`librarian`, `90d` `companion`, renovação silenciosa após 7d com 2 assinaturas de testemunha diferente + modo solo seguro + exceção para `admin` renovar `librarian`/`companion`), revogação em cascata anulando vigências + rotação obrigatória, 2 conexões mTLS na mesma porta (`canal_urgente` + `canal_carga`, TLS sem `notAfter` bloqueando handshake) com anti-enumeração e heartbeat 5s/15s, `ALPN atelier-pair/1` com PAKE + SAS nas duas telas / QR com fingerprint (máx. 3 tentativas), UDP multicast cego (`rede_tag || nonce`), rede desligada por padrão, **Configurações → Rede** (com tratamento seguro de workspaces pré-existentes) e interruptor **Pausar rede / Modo offline**.

3. **Fatia 3 — Sync P1 ao vivo/offline (`atelier.db`), Conflitos e `catalogo_dono`:**
   Replicação P1 sobre `canal_urgente` (ao vivo + watermarks/deltas + `POST /api/sync/notificar` do `atelier-mcp`), caixa de entrada causal persistente, fronteira P1 verificável, LWW com merge por propriedade (`props_hlc`) + preservação de conflitos em `versoes` com detecção causal, `catalogo_dono` (nomes dos workspaces, `@nick`, envelopes, dispositivos) e atualização reativa das janelas abertas.

4. **Fatia 4 — Bastão (árvore completa), Controle Remoto Unificado, `Assumir aqui`, Troca de SO e Handoff:**
   Bastão cobrindo conversa pai + `conversa_tarefas` + conversas filhas (`orquestra.rs` + `recuperar()`/`andar()` filtrando por `executor_device_id == local_device_id` + `ver_se_fechou()` contando assinantes remotos + `VIVAS` recebendo `Cmd::SyncAplicado`), RPC unificado com allowlist própria + `request_uuid` durável (corrigindo `sujos` em `Ator::gravar()`) + travas anti-RCE (`yolo`/`cwd` locais, aprovações presas a `(device_id, SO, shell)`, sem `segredo ler`, auditoria e kill-switch), streaming efêmero (ticks de 400ms só em `conversa.assinar` + `conversa.cortar`), `Assumir aqui` sem modal (transferência segura online vs. assunção offline com `ramo()` automático em *split-brain*, pré-checagem de CLI/MCPs, mapeamento salvo de `cwd` externo sem `create_dir_all(&cwd)` cego, aviso para `.mcp.json`/`.claude/settings.json` de outro SO, `NoDefaultCurrentDirectoryInExePath=1` + UTF-8 no Windows e contexto de retomada com `SO anterior → atual`, shell, `cwd` e aviso sobre terminais/`localhost:porta` locais) e Handoff por UUID.

5. **Fatia 5 — Manifesto, Fila P0/P2, Lazy Load não-bloqueante, Watcher e Barra de Status:**
   `sync_arquivos` em P1 (com `executavel: bool` preservado só em POSIX e exclusões padrão `.git/`, `node_modules/`, `.venv/`, `__pycache__/`, `target/`, `*.local.*` + `.atelierignore`) + merge em `explorador.rs::explorar()` (ícone `↓`), fila P0 ("menores primeiro", `<= 5 MB` síncrono/5s e `202 Accepted` + WS acima disso, sem travar HTTP/1.1 nem `miniatura::VAGAS`), fila P2 byte a byte (sem conversão de EOL) em chunks `BLAKE3`/SHA-256 sobre `canal_carga` com compressão Rust pura (`flate2`/`lz4_flex`) + flag `compressao` + retomada, staging atômico + proteção `MOVE/DELETE vs. EDIT` em `.atelier-versoes/` (filtrada em `explorador.rs` e `aposentar.rs`), watcher `notify` não-recursivo + prefixo `\\?\` e sanitização Linux ↔ Windows, manifesto de `aposentados/*.zip` e indicador estilo Kazaa/Torrent + popover na barra de status.

6. **Fatia 6 — Cofre por workspace (`cofre.db` + envelopes HPKE/X25519) e Preferências globais:**
   Keyring indexado por `bancada_id` (sem fallback em arquivo), separação chave local SQLite3MC vs. `K_cofre_sync`, `cofre_sync_ops` dentro do próprio `cofre.db` cifrado com `XChaCha20-Poly1305` (sem compressão) + envelopes por destinatário (`R_pub` + `par`, nunca `companion`), preferências globais aplicadas sob lock de `Estado.cfg` com escrita atômica + broadcast a todas as janelas, e validação dos contratos `sinal_atencao`, `objeto_tag` e `par > librarian` prontos para v0.5.1 e v0.6.0.
