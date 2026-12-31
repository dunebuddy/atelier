// Índice de busca unificada das Configurações (app + workspace ativo),
// com normalização de acentos, sinônimos em português, trilha de seção e escopo.
import type { AbaAgentes, EscopoSecao, SecaoCanonica } from "./components/config/mapaConfig";

export type EscopoConfig = "todos" | "app" | "workspace";

export interface OpcoesBuscaConfig {
  /** Quando false, esconde itens exclusivos do workspace (ex.: quando não há workspace aberto). Padrão: true. */
  incluirWorkspace?: boolean;
}

export interface ItemBuscaConfig {
  id: string;
  secao: SecaoCanonica;
  /** Aba interna opcional (ex.: em Agentes & MCPs). */
  aba?: AbaAgentes;
  /** Trilha exibida no resultado (ex.: "Espaço de trabalho" ou "Agentes & MCPs › Servidores MCP"). */
  secaoNome: string;
  grupoNome: string;
  escopo: EscopoSecao;
  titulo: string;
  descricao: string;
  palavras: string[];
  /** Texto ou data-alvo do bloco na seção de destino para rolar e destacar ao clicar. */
  alvo?: string;
}

export interface ResultadoBuscaConfig extends ItemBuscaConfig {
  pontos: number;
}

/** Remove acentos, converte para minúsculas e colapsa espaços. */
export function normalizarTexto(s: string): string {
  return s
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase()
    .replace(/\s+/g, " ")
    .trim();
}

export const INDICE_CONFIG: ItemBuscaConfig[] = [
  // ---------- INTERFACE & TRABALHO ----------
  // Aparência
  {
    id: "aparencia-tema",
    secao: "aparencia",
    secaoNome: "Aparência",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Tema claro, escuro e pasta de temas (.toml)",
    descricao: "Escolhe o tema de fábrica ou um arquivo .toml da pasta de temas (como Nord).",
    palavras: ["tema", "escuro", "claro", "dark", "light", "nord", "cor", "cores", "aparencia", "paleta", "toml", "pasta de temas"],
    alvo: "De fábrica",
  },
  {
    id: "aparencia-zoom",
    secao: "aparencia",
    secaoNome: "Aparência",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Tamanho da letra",
    descricao: "Zoom da interface inteira (85% a 140%) e atalhos Ctrl + / Ctrl − / Ctrl 0.",
    palavras: ["fonte", "letra", "tipografia", "zoom", "escala", "texto", "grande", "pequeno", "tamanho"],
    alvo: "Tamanho da letra",
  },
  {
    id: "aparencia-graficos",
    secao: "aparencia",
    secaoNome: "Aparência",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Cores dos gráficos",
    descricao: "Esquemas de cor para categorias e escalas contínuas nos gráficos.",
    palavras: ["cor", "cores", "grafico", "graficos", "paleta", "esquema", "escala", "categorias", "mapa de calor"],
    alvo: "Cores dos gráficos",
  },

  // Espaço de trabalho
  {
    id: "espaco-painel-padrao",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Painel padrão",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Painel padrão de bancadas",
    descricao: "Define quais painéis, abas e modos (Abas, Tile, Fita) abrem numa bancada nova.",
    palavras: ["espaco", "trabalho", "painel", "layout", "arranjo", "abas", "tile", "fita", "bancada", "dividir", "coluna", "linha", "padrao"],
    alvo: "Painel padrão",
  },
  {
    id: "espaco-editor-auto-salvar",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Editor de arquivos",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Salvar automaticamente no editor",
    descricao: "Salvar arquivos do editor manualmente (Ctrl+S), após pausa em ms ou ao sair do foco.",
    palavras: ["espaco", "editor", "arquivo", "arquivos", "salvar", "auto salvar", "autosave", "automaticamente", "atraso", "pausa", "tempo", "foco", "markdown", "codigo"],
    alvo: "Editor de arquivos",
  },
  {
    id: "espaco-automacao-backup",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Automação",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Backup automático do workspace",
    descricao: "Intervalo em horas, quantas cópias guardar e backup manual agora.",
    palavras: ["espaco", "automacao", "backup", "copia", "seguranca", "banco", "tempo", "horas", "intervalo", "pasta"],
    alvo: "Backup automático do workspace",
  },
  {
    id: "espaco-automacao-captura",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Automação",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Captura global",
    descricao: "Atalho do sistema para abrir a caixa de captura rápida de qualquer programa.",
    palavras: ["espaco", "automacao", "captura", "global", "atalho", "tecla", "bandeja", "rapida"],
    alvo: "Captura global",
  },
  {
    id: "espaco-automacao-lixeira",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Automação",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Esvaziar a lixeira sozinha",
    descricao: "Apaga automaticamente itens na lixeira após um número de dias.",
    palavras: ["espaco", "automacao", "lixeira", "apagar", "limpar", "dias", "tempo"],
    alvo: "Esvaziar a lixeira sozinha",
  },
  {
    id: "espaco-automacao-arquivar",
    secao: "espaco",
    secaoNome: "Espaço de trabalho › Automação",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Arquivar bancadas paradas",
    descricao: "Move bancadas fechadas e sem uso há vários dias para a lista de arquivados.",
    palavras: ["espaco", "automacao", "arquivar", "auto arquivar", "bancada", "bancadas", "parados", "dias", "limpar"],
    alvo: "Arquivar bancadas paradas",
  },

  // Atalhos
  {
    id: "atalhos-teclado",
    secao: "atalhos",
    secaoNome: "Atalhos",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Atalhos de teclado",
    descricao: "Personaliza todas as combinações de teclas e atalhos em dois tempos do atelier.",
    palavras: ["atalho", "atalhos", "tecla", "teclas", "teclado", "hotkey", "shortcut", "combinacao", "ctrl", "alt", "f9"],
    alvo: "Atalhos",
  },

  // Notificações
  {
    id: "notificacoes-tela",
    secao: "notificacoes",
    secaoNome: "Notificações",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Posição e tempo das notificações",
    descricao: "Onde os avisos aparecem, por quanto tempo ficam na tela (segundos) e modo silencioso no sininho.",
    palavras: ["notificacao", "notificacoes", "aviso", "avisos", "tempo", "segundos", "duracao", "posicao", "canto", "sininho", "toast", "alerta", "som", "silencioso"],
    alvo: "Tempo na tela",
  },
  {
    id: "notificacoes-assuntos",
    secao: "notificacoes",
    secaoNome: "Notificações",
    grupoNome: "Interface & trabalho",
    escopo: "pessoal",
    titulo: "Assuntos que aparecem na tela",
    descricao: "Filtra notificações do app, dos agentes e de versão nova.",
    palavras: ["notificacao", "notificacoes", "aviso", "assuntos", "agente", "erro", "erros", "atualizacao", "sininho"],
    alvo: "Assuntos que aparecem na tela",
  },

  // ---------- AGENTES & IA ----------
  // Agentes & MCPs
  {
    id: "agentes-cli",
    secao: "agentes",
    aba: "clis",
    secaoNome: "Agentes & MCPs › Agentes",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Agentes CLI, servidor MCP e Conversa",
    descricao: "Instala o MCP do atelier, hooks de status e adaptador de conversa em cada agente (Claude, Codex, Gemini, OpenCode…) e liga Terminal, Executor, Prompt e Comando.",
    palavras: ["mcp", "integracao", "integracoes", "agente", "agentes", "cli", "claude", "codex", "gemini", "opencode", "copilot", "executor", "prompt", "comando", "instalar", "detectar", "adaptador", "acp"],
    alvo: "Agentes",
  },
  {
    id: "agentes-code-mode",
    secao: "agentes",
    aba: "clis",
    secaoNome: "Agentes & MCPs › Agentes",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Code Mode no MCP do atelier (QuickJS)",
    descricao: "Troca as 41 ferramentas do MCP do atelier por api_doc + executar num sandbox JavaScript isolado, economizando tokens de schema por turno. Desligue para voltar ao modo clássico em novas sessões.",
    palavras: ["code mode", "codemode", "mcp", "quickjs", "javascript", "sandbox", "ferramentas", "tokens", "schema", "executar", "api_doc", "classico", "economia", "atelier"],
    alvo: "Code Mode no MCP do atelier (QuickJS)",
  },
  {
    id: "agentes-hooks",
    secao: "agentes",
    aba: "clis",
    secaoNome: "Agentes & MCPs › Agentes",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Hook de status dos agentes",
    descricao: "Hooks para o agente avisar quando começou, está esperando você ou terminou.",
    palavras: ["hook", "hooks", "integracao", "integracoes", "status", "agente", "esperando", "terminou", "notificacao", "aviso", "carinha"],
    alvo: "Agentes",
  },
  {
    id: "agentes-mcps-login",
    secao: "agentes",
    aba: "mcps",
    secaoNome: "Agentes & MCPs › Servidores MCP externos",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Servidores MCP externos e login (OAuth / token)",
    descricao: "Lista os servidores MCP de terceiros configurados em cada agente e faz autenticação pelo navegador ou terminal.",
    palavras: ["mcp", "mcps", "externos", "token", "oauth", "login", "entrar", "autenticacao", "auth", "servidor", "servidores", "credencial", "venceu"],
    alvo: "Servidores MCP externos",
  },

  // Conversa
  {
    id: "conversa-agente",
    secao: "conversa",
    secaoNome: "Conversa",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Agente padrão da conversa",
    descricao: "Escolhe qual agente inicia conversas novas.",
    palavras: ["conversa", "chat", "agente", "modelo", "padrao", "claude", "codex", "gemini", "opencode", "antigravity"],
    alvo: "Agente padrão",
  },
  {
    id: "conversa-caixa",
    secao: "conversa",
    secaoNome: "Conversa",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Caixa de mensagem",
    descricao: "Quantas linhas a caixa de mensagem cresce antes de rolar.",
    palavras: ["conversa", "chat", "caixa", "mensagem", "linhas", "altura", "digitar"],
    alvo: "Caixa de mensagem",
  },

  // Orquestrador
  {
    id: "orquestrador-modelos",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Modelos do orquestrador",
    descricao: "Escolhe quais modelos o orquestrador pode acionar, cotas e quando usar cada um.",
    palavras: ["orquestrador", "modelo", "modelos", "agente", "agentes", "subagente", "escolher", "delegar", "custo", "gasto", "cota", "cotas", "mix"],
    alvo: "Orquestrador pode escolher",
  },
  {
    id: "orquestrador-qualidade",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Qualidade e roteamento do orquestrador",
    descricao: "Mede cada tarefa (acerto de 1ª, voltas, tokens e custo equivalente), compara os modelos por tipo de trabalho e sugere ajustes na cartela.",
    palavras: ["orquestrador", "qualidade", "medir", "evals", "eval", "benchmark", "roteamento", "custo", "tokens", "cartela", "acerto", "balizar", "nota", "avaliacao", "modelo", "regressao"],
    alvo: "Qualidade e roteamento",
  },
  {
    id: "orquestrador-juntas",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Tarefas por orquestrador",
    descricao: "Limite de tarefas que o orquestrador roda juntas em paralelo.",
    palavras: ["orquestrador", "juntas", "paralelo", "concorrencia", "simultaneo", "tarefas", "limite", "mesmo tempo"],
    alvo: "Tarefas por orquestrador",
  },
  {
    id: "orquestrador-paralelizacao",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Paralelização",
    descricao: "Agressivo abre worktrees git isolados e enche as vagas; Normal só paraleliza leituras e pastas separadas.",
    palavras: ["orquestrador", "paralelizacao", "paralelo", "agressivo", "normal", "worktree", "worktrees", "simultaneo"],
    alvo: "Paralelização",
  },
  {
    id: "orquestrador-juntas-global",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Limite global no atelier",
    descricao: "Máximo de tarefas despachadas rodando juntas em todo o atelier. As excedentes aguardam em fila compartilhada.",
    palavras: ["orquestrador", "global", "atelier", "tarefas", "paralelo", "simultaneo", "limite", "fila"],
    alvo: "Limite global no atelier",
  },
  {
    id: "orquestrador-guarda-comandos",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Proteger orquestrador contra comandos demorados",
    descricao: "Bloqueia apenas comandos que travam o turno (builds, testes longos, gh run watch, sleep longo), deixando git e leituras rápidas livres.",
    palavras: ["orquestrador", "guarda", "proteger", "comandos", "demorados", "bloqueante", "hook", "responsivo", "build", "test", "sleep", "watch"],
    alvo: "Proteger orquestrador contra comandos demorados",
  },
  {
    id: "orquestrador-nova",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    grupoNome: "Agentes & IA",
    escopo: "pessoal",
    titulo: "Conversa nova com orquestrador",
    descricao: "Define se toda conversa nova já nasce com o orquestrador ligado.",
    palavras: ["orquestrador", "conversa nova", "ligado", "padrao", "chat"],
    alvo: "Conversa nova",
  },

  // Ditado (Voz)
  {
    id: "ditado-modelos",
    secao: "ditado",
    secaoNome: "Ditado (Voz)",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Ditado por voz e modelos",
    descricao: "Baixar e escolher o modelo local de transcrição de voz (atalho F9).",
    palavras: ["ditado", "microfone", "voz", "f9", "falar", "audio", "som", "transcricao", "transcrever", "whisper", "parakeet", "cohere", "modelo", "gravar"],
    alvo: "Ditado",
  },
  {
    id: "ditado-gpu",
    secao: "ditado",
    secaoNome: "Ditado (Voz)",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Onde o modelo de ditado roda",
    descricao: "Usar placa de vídeo (GPU) ou forçar execução no processador (CPU).",
    palavras: ["ditado", "voz", "gpu", "cpu", "processador", "placa de video", "cuda", "vulkan", "hardware", "microfone"],
    alvo: "Onde o modelo roda",
  },
  {
    id: "ditado-memoria",
    secao: "ditado",
    secaoNome: "Ditado (Voz)",
    grupoNome: "Agentes & IA",
    escopo: "maquina",
    titulo: "Tempo para descarregar da memória",
    descricao: "Quanto tempo sem uso até tirar o modelo de ditado da memória RAM.",
    palavras: ["ditado", "voz", "memoria", "ram", "descarregar", "tempo", "minutos", "ocioso", "microfone"],
    alvo: "Memória",
  },

  // ---------- ESTA MÁQUINA ----------
  // Sistema
  {
    id: "sistema-bandeja",
    secao: "sistema",
    secaoNome: "Sistema",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Janela, bandeja e início com o sistema",
    descricao: "Fechar ou minimizar para a bandeja e abrir o atelier ao iniciar o sistema.",
    palavras: ["sistema", "geral", "janela", "bandeja", "tray", "fechar", "minimizar", "iniciar", "windows", "escondido", "arranque", "startup"],
    alvo: "Janela e sistema",
  },
  {
    id: "sistema-idioma",
    secao: "sistema",
    secaoNome: "Sistema",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Idioma",
    descricao: "Idioma da interface (Português do Brasil).",
    palavras: ["sistema", "geral", "idioma", "lingua", "portugues", "pt-br", "traducao"],
    alvo: "Idioma",
  },
  {
    id: "sistema-config-toml",
    secao: "sistema",
    secaoNome: "Sistema",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Arquivo config.toml e recarregar",
    descricao: "Ver caminho do config.toml, abrir para edição e recarregar preferências do disco.",
    palavras: ["sistema", "arquivo", "config", "config.toml", "toml", "recarregar", "disco", "editar", "caminho", "preferencias"],
    alvo: "config.toml",
  },

  // Workspaces
  {
    id: "workspaces-gerenciar",
    secao: "workspaces",
    secaoNome: "Workspaces",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Workspaces e pastas locais",
    descricao: "Criar novo workspace, abrir, renomear ou remover workspaces locais.",
    palavras: ["workspace", "workspaces", "pasta", "diretorio", "banco", "atelier.db", "trocar", "novo workspace"],
    alvo: "Workspaces",
  },

  // Warp
  {
    id: "rede-pessoal",
    secao: "rede",
    secaoNome: "Warp",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Warp e sincronização P2P",
    descricao: "Cria um Warp, entra em um Warp existente ou pausa/retoma a sincronização (Modo offline).",
    palavras: [
      "warp", "rede", "rede pessoal", "sincronizacao", "sincronizacao p2p", "p2p", "sync",
      "criar rede", "entrar em rede", "modo offline", "offline", "pausar rede", "retomar rede", "pausar warp", "retomar warp", "criar warp",
      "chave de recuperacao", "nick", "conflito",
    ],
    alvo: "Warp",
  },
  {
    id: "rede-pareamento",
    secao: "rede",
    secaoNome: "Warp",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Parear aparelho (QR Code e código curto PAKE)",
    descricao: "Abre janela temporária de pareamento com QR Code, código curto PAKE e conferência SAS de 6 dígitos.",
    palavras: ["warp", "rede", "parear", "pareamento", "qr", "qr code", "qrcode", "codigo curto", "pake", "sas", "entrar em rede", "novo aparelho"],
    alvo: "Warp",
  },
  {
    id: "rede-transporte",
    secao: "rede",
    secaoNome: "Warp",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Interfaces, porta TCP, descoberta na LAN e controle remoto",
    descricao: "Escolhe interfaces privadas (LAN / Tailscale), porta TCP, descoberta UDP cega e bloqueio de controle remoto.",
    palavras: [
      "warp", "rede", "interfaces", "interface", "lan", "tailscale", "porta", "tcp", "udp",
      "descoberta", "controle remoto", "bloquear controle remoto", "kill-switch", "transporte",
    ],
    alvo: "Interfaces privadas e porta TCP",
  },
  {
    id: "rede-dispositivos",
    secao: "rede",
    secaoNome: "Warp",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Dispositivos do Warp e revogação",
    descricao: "Lista aparelhos pareados, rota (LAN/Tailscale), validade da vigência e revogação com rotação de chaves.",
    palavras: ["warp", "rede", "dispositivos", "dispositivo", "aparelho", "aparelhos", "par", "pares", "revogar", "revogacao", "vigencia", "segredos", "cofre"],
    alvo: "Dispositivos do Warp",
  },

  // Terminal
  {
    id: "terminal-fonte",
    secao: "terminal",
    secaoNome: "Terminal",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Fonte e tamanho da letra do terminal",
    descricao: "Família de fonte, suporte a Nerd Font, prévia e tamanho da letra nos terminais.",
    palavras: ["terminal", "fonte", "letra", "tipografia", "nerd font", "monoespacada", "cascadia", "tamanho", "shell", "console", "previa"],
    alvo: "Fonte",
  },
  {
    id: "terminal-links",
    secao: "terminal",
    secaoNome: "Terminal",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Links do terminal",
    descricao: "Perguntar antes de abrir um link do terminal (Ctrl+clique) no navegador.",
    palavras: ["terminal", "link", "links", "url", "navegador", "ctrl clique", "perguntar"],
    alvo: "Links",
  },

  // Desempenho
  {
    id: "desempenho-telemetria",
    secao: "desempenho",
    secaoNome: "Desempenho",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Telemetria e desempenho local",
    descricao: "Liga/desliga a medição local de tempo, memória e processador e define retenção em dias e MB.",
    palavras: ["desempenho", "telemetria", "performance", "memoria", "ram", "cpu", "processador", "tempo", "latencia", "dias", "mb", "medir", "diagnostico"],
    alvo: "Desempenho",
  },
  {
    id: "desempenho-orquestracao",
    secao: "desempenho",
    secaoNome: "Desempenho › Orquestração",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Qualidade, custo e tokens da orquestração",
    descricao: "Na tela Desempenho, a aba Orquestração mostra o que cada tarefa do orquestrador custou em tokens e dólar equivalente, e qual modelo rende mais.",
    palavras: ["desempenho", "orquestracao", "orquestrador", "qualidade", "evals", "benchmark", "custo", "tokens", "roteamento", "cartela", "acerto", "modelo", "medir"],
    alvo: "Desempenho",
  },

  // Atualizações
  {
    id: "atualizacoes-verificar",
    secao: "atualizacoes",
    secaoNome: "Atualizações",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Atualizações do atelier e aviso de versão nova",
    descricao: "Avisar quando houver versão nova, verificar agora e acompanhar o histórico de versões recentes.",
    palavras: ["atualizacao", "atualizacoes", "versao", "update", "avisar", "nova versao", "releases", "changelog", "novidades", "historico", "verificar"],
    alvo: "Atualização",
  },
  {
    id: "atualizacoes-canal",
    secao: "atualizacoes",
    secaoNome: "Atualizações",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Canal de atualizações: Estável ou Release Candidate (RC)",
    descricao: "Escolhe se este computador recebe só versões finais (Estável) ou também os pré-lançamentos para testar (RC).",
    palavras: ["canal", "canais", "rc", "release candidate", "candidata", "estavel", "release", "beta", "pre-lancamento", "prerelease", "pre-release", "teste", "testar", "atualizacao", "versao"],
    alvo: "Canal de atualizações",
  },

  // Sobre
  {
    id: "sobre-versao",
    secao: "sobre",
    secaoNome: "Sobre",
    grupoNome: "Esta máquina",
    escopo: "maquina",
    titulo: "Sobre o atelier",
    descricao: "Nome do app, versão instalada, descrição, repositório no GitHub e licença.",
    palavras: ["sobre", "versao", "github", "codigo", "licenca", "repositorio"],
    alvo: "Sobre o atelier",
  },

  // ---------- ESTE WORKSPACE ----------
  {
    id: "workspace-nome-pasta",
    secao: "workspace",
    secaoNome: "Este workspace › Geral do workspace",
    grupoNome: "Este workspace",
    escopo: "workspace",
    titulo: "Nome, pasta e bancada do workspace",
    descricao: "Renomeia o workspace aberto, abre a pasta no disco ou abre a bancada do workspace.",
    palavras: ["workspace", "este workspace", "geral do workspace", "nome", "pasta", "diretorio", "bancada", "renomear"],
    alvo: "Workspace",
  },
  {
    id: "workspace-tipos",
    secao: "tipos",
    secaoNome: "Este workspace › Tipos e modelos",
    grupoNome: "Este workspace",
    escopo: "workspace",
    titulo: "Tipos de documento e modelos",
    descricao: "Configura tipos, propriedades, status e templates dos documentos do workspace.",
    palavras: ["tipo", "tipos", "modelo", "modelos", "template", "propriedade", "propriedades", "documento", "esquema", "este workspace"],
    alvo: "Tipos e modelos",
  },
];

function permiteItem(item: ItemBuscaConfig, filtro: EscopoConfig | OpcoesBuscaConfig): boolean {
  if (typeof filtro === "string") {
    if (filtro === "todos") return true;
    if (filtro === "workspace") return item.escopo === "workspace";
    return item.escopo !== "workspace";
  }
  const incluirWorkspace = filtro.incluirWorkspace ?? true;
  return incluirWorkspace || item.escopo !== "workspace";
}

/**
 * Busca itens de configuração ignorando acentos e maiúsculas.
 * Todos os termos digitados precisam casar em pelo menos um campo (título, seção, grupo, palavras-chave ou descrição).
 */
export function buscarConfig(
  consulta: string,
  filtro: EscopoConfig | OpcoesBuscaConfig = "todos",
): ResultadoBuscaConfig[] {
  const q = normalizarTexto(consulta);
  if (!q) return [];
  const termos = q.split(" ").filter(Boolean);

  const resultados: ResultadoBuscaConfig[] = [];
  for (const item of INDICE_CONFIG) {
    if (!permiteItem(item, filtro)) continue;
    const titulo = normalizarTexto(item.titulo);
    const secao = normalizarTexto(item.secaoNome);
    const grupo = normalizarTexto(item.grupoNome);
    const desc = normalizarTexto(item.descricao);
    const palavras = item.palavras.map(normalizarTexto);

    let pontos = 0;
    let casouTodos = true;

    for (const termo of termos) {
      let pTermo = 0;
      if (titulo === termo) pTermo = Math.max(pTermo, 120);
      else if (titulo.startsWith(termo)) pTermo = Math.max(pTermo, 90);
      else if (titulo.includes(termo)) pTermo = Math.max(pTermo, 70);

      if (secao === termo) pTermo = Math.max(pTermo, 85);
      else if (secao.startsWith(termo)) pTermo = Math.max(pTermo, 65);
      else if (secao.includes(termo)) pTermo = Math.max(pTermo, 50);

      if (grupo.includes(termo)) pTermo = Math.max(pTermo, 45);

      for (const kw of palavras) {
        if (kw === termo) pTermo = Math.max(pTermo, 80);
        else if (kw.startsWith(termo)) pTermo = Math.max(pTermo, 60);
        else if (kw.includes(termo)) pTermo = Math.max(pTermo, 40);
      }

      if (desc.includes(termo)) pTermo = Math.max(pTermo, 30);

      if (pTermo === 0) {
        casouTodos = false;
        break;
      }
      pontos += pTermo;
    }

    if (casouTodos) {
      resultados.push({ ...item, pontos });
    }
  }

  return resultados.sort((a, b) => b.pontos - a.pontos || a.titulo.localeCompare(b.titulo, "pt-BR"));
}
