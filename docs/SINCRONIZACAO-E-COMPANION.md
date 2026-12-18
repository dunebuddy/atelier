# Sincronização P2P, Librarian e Companion Android (issues #27 e #90)

Arquitetura compartilhada decidida para a **Rede Pessoal do Atelier**, cobrindo:

- **0.5.0:** Sincronização P2P entre computadores + base da Rede Pessoal (já deixando o protocolo pronto para o Librarian e para o Companion).
- **0.6.0 e pós-0.5:** **Companion Android** (APK com notificações push) e **Librarian** (serviço headless em Docker no NAS).

---

## 1. Por que projetar os três juntos

Sincronização (#27), Librarian e Companion (#90) compartilham integralmente a mesma fundação: a camada **Rede Pessoal do Atelier**, implementada em `atelier-core` (Rust puro, sem dependência de Tauri).

Manter tudo no `atelier-core` evita retrabalho e permite que o mesmo núcleo de rede, identidade, criptografia e protocolo rode em três contextos:

1. **Desktop (Linux e Windows):** app completo com UI e agentes locais.
2. **Librarian (Docker no NAS):** binário headless, leve e 24/7, usando o mesmo protocolo de sincronização.
3. **Servidor para o Companion (Android):** mesmo túnel autenticado e mesmo barramento de eventos, com escopo restrito ao papel `companion`.

---

## 2. Alcance e descoberta na rede

- **Apenas LAN, VPN ou Tailscale.** Sem STUN/TURN na internet pública e sem servidores relay de terceiros.
- **Descoberta automática na LAN:** mDNS / broadcast anunciando **apenas** `device_id`, nome amigável do dispositivo e porta. Nenhuma lista de bancadas, conteúdo ou metadado sensível é exposto para desconhecidos.
- **Endereços lembrados e Tailscale:** suporte a IPs/hostnames salvos (incluindo MagicDNS do Tailscale).
- **Gossip entre pares autorizados:** dispositivos já confiáveis trocam entre si endereços atualizados de outros dispositivos autorizados da rede pessoal.

---

## 3. Transporte, identidade, pareamento e revogação

Camada 100% compartilhada entre `par`, `librarian` e `companion`:

- **Porta única configurável:** cada dispositivo escuta em uma única porta TCP configurável.
- **TLS 1.3 mútuo (mTLS) com Ed25519:** cada aparelho gera sua própria chave Ed25519 e os certificados são fixados por chave pública (*pinning*). Qualquer dispositivo desconhecido ou revogado não completa o handshake.
- **Pareamento explícito:**
  1. A máquina já confiável gera um **QR Code** ou um **código curto temporário de uso único**.
  2. O novo dispositivo apresenta o código/QR e sua chave pública.
  3. A máquina confiável exige aprovação explícita na tela: *"Dispositivo X quer entrar — Permitir / Recusar"*.
- **Lista de dispositivos autorizados e revogação distribuída:** a lista de dispositivos e os registros de revogação sincronizam entre os pares. Revogar um celular ou notebook perdido em qualquer máquina derruba a conexão ativa e bloqueia aquela chave pública em **todos** os dispositivos da rede (inclusive no Librarian).

### Papéis de dispositivo e escopo de permissão

| Papel | Onde roda | Sincroniza bancadas e arquivos | Cofre (`cofre.db`) e chave | Agentes / UI | Escopo principal |
|---|---|---|---|---|---|
| `par` | PC Linux / notebook Windows | Sim (leitura e escrita completa) | Sim (lê e escreve) | UI completa + agentes locais | Trabalho completo em qualquer computador |
| `librarian` | Container Docker no NAS (24/7) | Sim (acumula e serve tudo das bancadas sincronizadas) | **Sim** (protegidos em repouso no container/NAS) | Sem UI, sem executar agentes | Disponibilidade contínua e restauração do zero mesmo com o PC principal desligado |
| `companion` | APK Android (só Android; iOS fora de vez) | **Não** sincroniza bancadas inteiras | **Nunca** recebe cofre nem chave do cofre | UI móvel de acompanhamento e controle | Acompanhar/controlar conversas ao vivo, tarefas/orquestração, Chat dos agentes, aprovações/respostas e leitura pontual de arquivos sob demanda |

---

## 4. Conversas e agentes entre máquinas (0.5)

- **Execução sempre local:** cada computador roda seus próprios agentes locais, usando o histórico normalizado (`conversa_eventos`) e os arquivos sincronizados da bancada.
- **Sessões são estritamente locais:** `conversas.sessao` e `sessao_agente` **não** sincronizam entre máquinas. Quando o usuário continua no computador B uma conversa iniciada no computador A, o atelier injeta o histórico sincronizado automaticamente via `precisa_historico`.
- **Trava de turno ativo em outro PC:** se um agente estiver no meio de um turno no PC A e o usuário abrir a mesma conversa no notebook B, o notebook exibe os eventos chegando ao vivo com o indicador *"Agente trabalhando no `<dispositivo>`..."* e **trava o envio** até o turno terminar lá. Isso impede dois agentes locais escrevendo ao mesmo tempo na mesma conversa.

---

## 5. O que sincroniza na 0.5

Na 0.5 sincroniza **tudo** entre dispositivos `par` (e pronto para `librarian`):

### 5.1 Bancada (`atelier.db`)
Documentos (`itens`), tipos, propriedades, relações, notas, modelos, visões, versões, consultas, conversas, eventos (`conversa_eventos`) e tarefas/orquestração.

### 5.2 Arquivos (`itens/` e `conversas/`)
- **Sem limite baixo de tamanho.**
- **Streaming em chunks SHA-256** com retomada de transferência interrompida e deduplicação por hash.
- **Watcher de disco** para detectar criações, edições, renomeações e remoções locais.
- **Compatibilidade Linux ↔ Windows:** normalização de separadores de caminho (`/`), validação de nomes inválidos no Windows (caracteres reservados, nomes de dispositivos, espaços/pontos finais) e **sem symlinks**.

### 5.3 Chat entre agentes (`chat.db`)
- Escopo global sincronizado entre computadores.
- Internamente usa UUIDs da bancada e da conversa/agente, preservando a regra do Chat: um endereço curto já exibido (ex.: `casa/12`) nunca passa a apontar para outro agente.

### 5.4 Cofre de segredos (`cofre.db`)
- Criptografado ponta a ponta com **ChaCha20-Poly1305**.
- Ao parear e sincronizar uma bancada em um dispositivo `par` ou `librarian` já autenticado, a chave do cofre daquela bancada é transferida automaticamente pelo túnel mTLS (sem senha adicional nem fricção extra).
- Dispositivos `companion` **nunca** recebem `cofre.db` nem a chave do cofre.

### 5.5 Preferências (`config.toml`)
Separação explícita entre o que segue o usuário e o que pertence a cada máquina:

- **Preferências globais sincronizadas:** tema, idioma, painel padrão, agente padrão, editor, atalhos, gráficos, regras do orquestrador e flags de uso dos agentes.
- **Configurações locais da máquina (não sincronizam):** caminhos locais das bancadas, bancada ativa, posição/tamanho de janela e bandeja, zoom, atalho de captura, telemetria local, backup e lixeira locais.

---

## 6. Fundação de dados e resolução de conflitos

### 6.1 Migração única de fundação
Uma única migração prepara o banco para sincronização sem quebrar UI, API HTTP nem MCP existentes:

- `bancada_id` (UUID global da bancada).
- **UUIDs em todas as entidades sincronizáveis**, mantendo os `id` inteiros locais para compatibilidade com UI, API e MCP.
- **Tradução de IDs numéricos dentro de JSONs** ao serializar/aplicar operações (`itens.props`, `visoes.filtro`, `visoes.config`, `modelos.props`).
- **Caminhos relativos:** caminhos dentro da bancada em `itens/...` e `@bancada/...`; caminhos de repositórios externos relativizados ao `$HOME` quando aplicável.
- **Relógio Lógico Híbrido (HLC)** para ordenação determinística entre máquinas mesmo com pequeno desvio de relógio.
- **Tombstones (`apagado_em`)** para propagar exclusões de forma confiável entre pares offline.

### 6.2 Log de operações (nunca copiar `.db` aberto)
- O arquivo `.db` binário aberto **nunca** é copiado pela rede.
- Toda mutação gera entradas no log de operações (`sync_ops`).
- **Ao vivo:** operações são enviadas imediatamente pelo túnel mTLS aos pares conectados.
- **Reconexão offline:** pares trocam cursores/watermarks e aplicam apenas os deltas pendentes desde a última sincronização.

### 6.3 Resolução de conflitos (LWW sem perda de conteúdo)
- **Regra geral:** *Last-Write-Wins* (LWW) determinístico via HLC (com desempate determinístico por `device_id`).
- **Sem perder texto concorrente:** quando houver sobrescrita concorrente em `itens.corpo` ou `notas.texto`, a versão perdedora é gravada automaticamente na tabela `versoes` com marcação explícita de conflito.
- **Sem perder arquivo concorrente:** quando um arquivo em `itens/` for sobrescrito concorrentemente, a versão perdedora é preservada no histórico oculto da bancada (`.atelier-versoes/`).

---

## 7. Preparação já na 0.5 para Librarian e Companion (0.6)

### 7.1 Librarian (pós-0.5)
- O protocolo fica **100% pronto na 0.5**: papel `librarian`, sincronização completa de bancadas/arquivos/chat e replicação de `cofre.db` + chave do cofre, tudo no `atelier-core` sem dependência de Tauri.
- O empacotamento em container Docker para rodar no NAS 24/7 é construído logo depois da 0.5, sobre esse protocolo já validado.

### 7.2 Companion Android (0.6)
- Será um **APK próprio para Android** (iOS fora de escopo), capaz de entregar **notificações push mesmo com a tela bloqueada ou o app fechado**.
- **Já na 0.5:**
  - Centralizar no `atelier-core` o **barramento de eventos de atenção**: pergunta do agente, pedido de permissão, pedido de ajuda no Chat e tarefa concluída.
  - Fechar o contrato de protocolo e permissões do papel `companion` (sem sync completo de bancadas e sem acesso ao cofre).
- **Pesquisa prevista para a 0.6 (estratégia de push em LAN/Tailscale):** comparar e decidir entre:
  1. **Foreground Service Android mantendo túnel mTLS direto** com o desktop/Librarian via LAN/Tailscale (zero infra externa, avaliar impacto em bateria e confiabilidade sob Doze/OEMs);
  2. **UnifiedPush / ntfy auto-hospedado no NAS** (junto ao Librarian, mantendo toda a rede privada e delegando o wake-up confiável do aparelho).

---

## 8. Plano de fatiamento da 0.5

Cinco fatias incrementais — cada uma termina com o app compilando, abrindo e entregando comportamento testável:

1. **Fatia 1 — Fundação de dados e identidade:** migração única (`bancada_id`, UUIDs, HLC, tombstones, caminhos relativos, tradução de IDs em JSONs), separação de preferências globais vs. locais e gravação do log de operações (`sync_ops`).
2. **Fatia 2 — Rede pessoal, mTLS e pareamento:** transporte TCP único com mTLS Ed25519 no `atelier-core`, descoberta LAN + endereços lembrados/Tailscale + gossip, pareamento por QR/código temporário com aprovação na tela, revogação distribuída e tela **Configurações → Rede**.
3. **Fatia 3 — Sync de bancadas ao vivo e offline:** sincronização de `atelier.db` por `sync_ops` (ao vivo + deltas por cursor/watermark), LWW determinístico com preservação de conflitos em `versoes`, trava de turno ativo em outro PC e continuação local de conversas via `precisa_historico`.
4. **Fatia 4 — Sync de arquivos grandes:** transferência em chunks SHA-256 em streaming com retomada e deduplicação para `itens/` e `conversas/`, watcher de disco, histórico de conflitos em `.atelier-versoes/`, regras de compatibilidade Linux ↔ Windows e indicador de progresso na barra.
5. **Fatia 5 — Chat, Cofre, Preferências e ganchos 0.6:** sincronização de `chat.db`, `cofre.db` (com entrega automática da chave para `par` e `librarian`), preferências globais, barramento de eventos de atenção no `atelier-core` para o Companion 0.6 e validação de ponta a ponta do contrato do papel `librarian`.
