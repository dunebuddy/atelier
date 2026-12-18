// Índice de busca das Configurações (app e bancada), com normalização de acentos e sinônimos em português.
import type { SecaoConfig } from "./components/Configuracoes";

export type EscopoConfig = "app" | "bancada";

export interface ItemBuscaConfig {
  id: string;
  secao: SecaoConfig;
  secaoNome: string;
  titulo: string;
  descricao: string;
  palavras: string[];
  /** Texto do título/rótulo na seção de destino para rolar e destacar ao clicar. */
  alvo?: string;
  escopo: EscopoConfig;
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
  // Aparência
  {
    id: "aparencia-zoom",
    secao: "aparencia",
    secaoNome: "Aparência",
    titulo: "Tamanho da letra",
    descricao: "Zoom da interface inteira (85% a 140%) e atalhos Ctrl + / Ctrl − / Ctrl 0.",
    palavras: ["fonte", "letra", "tipografia", "zoom", "escala", "texto", "grande", "pequeno", "tamanho"],
    alvo: "Tamanho da letra",
    escopo: "app",
  },
  {
    id: "aparencia-tema",
    secao: "aparencia",
    secaoNome: "Aparência",
    titulo: "Tema claro e escuro",
    descricao: "Escolhe o tema de fábrica ou um arquivo .toml da pasta de temas.",
    palavras: ["tema", "escuro", "claro", "dark", "light", "cor", "cores", "aparencia", "paleta", "toml", "pasta de temas"],
    alvo: "De fábrica",
    escopo: "app",
  },
  {
    id: "aparencia-graficos",
    secao: "aparencia",
    secaoNome: "Aparência",
    titulo: "Cores dos gráficos",
    descricao: "Esquemas de cor para categorias e escalas contínuas nos gráficos.",
    palavras: ["cor", "cores", "grafico", "graficos", "paleta", "esquema", "escala", "categorias", "mapa de calor"],
    alvo: "Cores dos gráficos",
    escopo: "app",
  },

  // Geral
  {
    id: "geral-bandeja",
    secao: "geral",
    secaoNome: "Geral",
    titulo: "Janela, bandeja e início com o sistema",
    descricao: "Fechar ou minimizar para a bandeja e abrir o atelier ao iniciar o sistema.",
    palavras: ["janela", "bandeja", "tray", "fechar", "minimizar", "iniciar", "sistema", "windows", "escondido", "arranque", "startup"],
    alvo: "Janela e sistema",
    escopo: "app",
  },
  {
    id: "geral-idioma",
    secao: "geral",
    secaoNome: "Geral",
    titulo: "Idioma",
    descricao: "Idioma da interface (Português do Brasil).",
    palavras: ["idioma", "lingua", "portugues", "pt-br", "traducao"],
    alvo: "Idioma",
    escopo: "app",
  },

  // Bancadas
  {
    id: "bancadas-gerenciar",
    secao: "bancadas",
    secaoNome: "Bancadas",
    titulo: "Bancadas e pastas",
    descricao: "Abrir, renomear, criar ou remover bancadas e ver o caminho do config.toml.",
    palavras: ["bancada", "bancadas", "pasta", "diretorio", "banco", "atelier.db", "config.toml", "configuracao", "trocar", "nova bancada"],
    alvo: "Bancadas",
    escopo: "app",
  },

  // Rede Pessoal
  {
    id: "rede-pessoal",
    secao: "rede",
    secaoNome: "Rede",
    titulo: "Rede Pessoal e sincronização P2P",
    descricao: "Cria uma Rede Pessoal, entra em uma rede existente ou pausa/retoma a sincronização (Modo offline).",
    palavras: [
      "rede", "rede pessoal", "sincronizacao", "sincronizacao p2p", "p2p", "sync",
      "criar rede", "entrar em rede", "modo offline", "offline", "pausar rede", "retomar rede",
      "chave de recuperacao", "nick", "conflito",
    ],
    alvo: "Rede Pessoal",
    escopo: "app",
  },
  {
    id: "rede-pareamento",
    secao: "rede",
    secaoNome: "Rede",
    titulo: "Parear aparelho (QR Code e código curto PAKE)",
    descricao: "Abre janela temporária de pareamento com QR Code, código curto PAKE e conferência SAS de 6 dígitos.",
    palavras: ["rede", "parear", "pareamento", "qr", "qr code", "qrcode", "codigo curto", "pake", "sas", "entrar em rede", "novo aparelho"],
    alvo: "Rede Pessoal",
    escopo: "app",
  },
  {
    id: "rede-transporte",
    secao: "rede",
    secaoNome: "Rede",
    titulo: "Interfaces, porta TCP, descoberta na LAN e controle remoto",
    descricao: "Escolhe interfaces privadas (LAN / Tailscale), porta TCP, descoberta UDP cega e bloqueio de controle remoto.",
    palavras: [
      "rede", "interfaces", "interface", "lan", "tailscale", "porta", "tcp", "udp",
      "descoberta", "controle remoto", "bloquear controle remoto", "kill-switch", "transporte",
    ],
    alvo: "Interfaces privadas e porta TCP",
    escopo: "app",
  },
  {
    id: "rede-dispositivos",
    secao: "rede",
    secaoNome: "Rede",
    titulo: "Dispositivos da rede e revogação",
    descricao: "Lista aparelhos pareados, rota (LAN/Tailscale), validade da vigência e revogação com rotação de chaves.",
    palavras: ["rede", "dispositivos", "dispositivo", "aparelho", "aparelhos", "par", "pares", "revogar", "revogacao", "vigencia", "segredos", "cofre"],
    alvo: "Dispositivos da rede",
    escopo: "app",
  },

  // Integrações
  {
    id: "integracoes-mcp",
    secao: "integracoes",
    secaoNome: "Integrações",
    titulo: "Servidor MCP e agentes CLI",
    descricao: "Instala o servidor MCP do atelier nos agentes (Claude, Codex, Gemini, OpenCode...) e liga Terminal, Executor, Prompt e Comando.",
    palavras: ["mcp", "integracao", "integracoes", "agente", "agentes", "cli", "claude", "codex", "gemini", "opencode", "copilot", "executor", "prompt", "comando", "instalar", "detectar"],
    alvo: "Integrações",
    escopo: "app",
  },
  {
    id: "integracoes-hooks",
    secao: "integracoes",
    secaoNome: "Integrações",
    titulo: "Status dos agentes (hooks)",
    descricao: "Hooks para o agente avisar quando começou, está esperando você ou terminou.",
    palavras: ["hook", "hooks", "status", "agente", "esperando", "terminou", "notificacao", "aviso", "carinha"],
    alvo: "Status dos agentes (hooks)",
    escopo: "app",
  },

  // MCPs dos agentes
  {
    id: "mcps-login",
    secao: "mcps",
    secaoNome: "MCPs dos agentes",
    titulo: "Servidores MCP e login (OAuth / token)",
    descricao: "Lista os servidores MCP configurados em cada agente e faz autenticação pelo navegador ou terminal.",
    palavras: ["mcp", "mcps", "token", "oauth", "login", "entrar", "autenticacao", "auth", "servidor", "servidores", "credencial", "venceu"],
    alvo: "MCPs dos agentes",
    escopo: "app",
  },

  // Conversa
  {
    id: "conversa-agente",
    secao: "conversa",
    secaoNome: "Conversa",
    titulo: "Agente padrão da conversa",
    descricao: "Qual agente inicia conversas novas e download/atualização do adaptador ACP.",
    palavras: ["conversa", "chat", "agente", "modelo", "padrao", "claude", "codex", "gemini", "opencode", "antigravity", "adaptador", "acp"],
    alvo: "Agente padrão",
    escopo: "app",
  },
  {
    id: "conversa-caixa",
    secao: "conversa",
    secaoNome: "Conversa",
    titulo: "Caixa de mensagem",
    descricao: "Quantas linhas a caixa de mensagem cresce antes de rolar.",
    palavras: ["conversa", "chat", "caixa", "mensagem", "linhas", "altura", "digitar"],
    alvo: "Caixa de mensagem",
    escopo: "app",
  },

  // Orquestrador
  {
    id: "orquestrador-modelos",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    titulo: "Modelos do orquestrador",
    descricao: "Escolhe quais modelos o orquestrador pode acionar e quando usar cada um.",
    palavras: ["orquestrador", "modelo", "modelos", "agente", "agentes", "subagente", "escolher", "delegar", "custo", "gasto"],
    alvo: "Orquestrador pode escolher",
    escopo: "app",
  },
  {
    id: "orquestrador-juntas",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    titulo: "Tarefas ao mesmo tempo",
    descricao: "Limite de tarefas que o orquestrador roda juntas em paralelo.",
    palavras: ["orquestrador", "juntas", "paralelo", "concorrencia", "simultaneo", "tarefas", "limite", "mesmo tempo"],
    alvo: "Tarefas ao mesmo tempo",
    escopo: "app",
  },
  {
    id: "orquestrador-nova",
    secao: "orquestrador",
    secaoNome: "Orquestrador",
    titulo: "Conversa nova com orquestrador",
    descricao: "Define se toda conversa nova já nasce com o orquestrador ligado.",
    palavras: ["orquestrador", "conversa nova", "ligado", "padrao", "chat"],
    alvo: "Conversa nova",
    escopo: "app",
  },

  // Ditado
  {
    id: "ditado-modelos",
    secao: "ditado",
    secaoNome: "Ditado",
    titulo: "Ditado por voz e modelos",
    descricao: "Baixar e escolher o modelo local de transcrição de voz (atalho F9).",
    palavras: ["ditado", "microfone", "voz", "f9", "falar", "audio", "som", "transcricao", "transcrever", "whisper", "parakeet", "cohere", "modelo", "gravar"],
    alvo: "Ditado",
    escopo: "app",
  },
  {
    id: "ditado-gpu",
    secao: "ditado",
    secaoNome: "Ditado",
    titulo: "Onde o modelo de ditado roda",
    descricao: "Usar placa de vídeo (GPU) ou forçar execução no processador (CPU).",
    palavras: ["ditado", "gpu", "cpu", "processador", "placa de video", "cuda", "hardware", "microfone"],
    alvo: "Onde o modelo roda",
    escopo: "app",
  },
  {
    id: "ditado-memoria",
    secao: "ditado",
    secaoNome: "Ditado",
    titulo: "Tempo para descarregar da memória",
    descricao: "Quanto tempo sem uso até tirar o modelo de ditado da memória RAM.",
    palavras: ["ditado", "memoria", "ram", "descarregar", "tempo", "minutos", "ocioso", "microfone"],
    alvo: "Memória",
    escopo: "app",
  },

  // Editor de arquivos
  {
    id: "editor-auto-salvar",
    secao: "editor",
    secaoNome: "Editor de arquivos",
    titulo: "Salvar automaticamente",
    descricao: "Salvar arquivos do editor manualmente (Ctrl+S), após pausa em ms ou ao sair do foco.",
    palavras: ["editor", "arquivo", "arquivos", "salvar", "auto salvar", "autosave", "automaticamente", "atraso", "pausa", "tempo", "foco", "markdown", "codigo"],
    alvo: "Salvar automaticamente",
    escopo: "app",
  },

  // Terminal
  {
    id: "terminal-fonte",
    secao: "terminal",
    secaoNome: "Terminal",
    titulo: "Fonte e tamanho da letra do terminal",
    descricao: "Família de fonte, suporte a Nerd Font e tamanho da letra nos terminais.",
    palavras: ["terminal", "fonte", "letra", "tipografia", "nerd font", "monoespacada", "cascadia", "tamanho", "shell", "console"],
    alvo: "Fonte",
    escopo: "app",
  },
  {
    id: "terminal-links",
    secao: "terminal",
    secaoNome: "Terminal",
    titulo: "Links do terminal",
    descricao: "Perguntar antes de abrir um link do terminal (Ctrl+clique) no navegador.",
    palavras: ["terminal", "link", "links", "url", "navegador", "ctrl clique", "perguntar"],
    alvo: "Links",
    escopo: "app",
  },

  // Painel padrão
  {
    id: "painel-padrao",
    secao: "painel",
    secaoNome: "Painel padrão",
    titulo: "Painel padrão de workspaces",
    descricao: "Define quais painéis, abas e modos (Abas, Tile, Fita) abrem num workspace novo.",
    palavras: ["painel", "layout", "arranjo", "abas", "tile", "fita", "workspace", "dividir", "coluna", "linha", "padrao"],
    alvo: "Painel padrão",
    escopo: "app",
  },

  // Atalhos
  {
    id: "atalhos-teclado",
    secao: "atalhos",
    secaoNome: "Atalhos",
    titulo: "Atalhos de teclado",
    descricao: "Personaliza todas as combinações de teclas do atelier.",
    palavras: ["atalho", "atalhos", "tecla", "teclas", "teclado", "hotkey", "shortcut", "combinacao", "ctrl", "alt", "f9"],
    alvo: "Atalhos",
    escopo: "app",
  },

  // Notificações
  {
    id: "notificacoes-tela",
    secao: "notificacoes",
    secaoNome: "Notificações",
    titulo: "Posição e tempo das notificações",
    descricao: "Onde os avisos aparecem, por quanto tempo ficam na tela (segundos) e modo silencioso no sininho.",
    palavras: ["notificacao", "notificacoes", "aviso", "avisos", "tempo", "segundos", "duracao", "posicao", "canto", "sininho", "toast", "alerta", "som", "silencioso"],
    alvo: "Tempo na tela",
    escopo: "app",
  },
  {
    id: "notificacoes-assuntos",
    secao: "notificacoes",
    secaoNome: "Notificações",
    titulo: "Assuntos que aparecem na tela",
    descricao: "Filtra notificações do app, dos agentes e de versão nova.",
    palavras: ["notificacao", "notificacoes", "aviso", "assuntos", "agente", "erro", "erros", "atualizacao", "sininho"],
    alvo: "Assuntos que aparecem na tela",
    escopo: "app",
  },

  // Automação
  {
    id: "automacao-backup",
    secao: "automacao",
    secaoNome: "Automação",
    titulo: "Backup automático da bancada",
    descricao: "Intervalo em horas, quantas cópias guardar e backup manual agora.",
    palavras: ["automacao", "backup", "copia", "seguranca", "banco", "tempo", "horas", "intervalo", "pasta"],
    alvo: "Backup automático da bancada",
    escopo: "app",
  },
  {
    id: "automacao-captura",
    secao: "automacao",
    secaoNome: "Automação",
    titulo: "Captura global",
    descricao: "Atalho do sistema para abrir a caixa de captura rápida de qualquer programa.",
    palavras: ["automacao", "captura", "global", "atalho", "tecla", "bandeja", "rapida"],
    alvo: "Captura global",
    escopo: "app",
  },
  {
    id: "automacao-lixeira",
    secao: "automacao",
    secaoNome: "Automação",
    titulo: "Esvaziar a lixeira sozinha",
    descricao: "Apaga automaticamente itens na lixeira após um número de dias.",
    palavras: ["automacao", "lixeira", "apagar", "limpar", "dias", "tempo"],
    alvo: "Esvaziar a lixeira sozinha",
    escopo: "app",
  },
  {
    id: "automacao-atualizacao",
    secao: "automacao",
    secaoNome: "Automação",
    titulo: "Atualização do atelier",
    descricao: "Avisar ao abrir quando houver versão nova disponível.",
    palavras: ["automacao", "atualizacao", "versao", "update", "avisar", "nova versao"],
    alvo: "Atualização",
    escopo: "app",
  },

  // Desempenho
  {
    id: "desempenho-telemetria",
    secao: "desempenho",
    secaoNome: "Desempenho",
    titulo: "Telemetria e desempenho local",
    descricao: "Liga/desliga a medição local de tempo, memória e processador e define retenção em dias e MB.",
    palavras: ["desempenho", "telemetria", "performance", "memoria", "ram", "cpu", "processador", "tempo", "latencia", "dias", "mb", "medir"],
    alvo: "Desempenho",
    escopo: "app",
  },

  // Sobre
  {
    id: "sobre-versao",
    secao: "sobre",
    secaoNome: "Sobre",
    titulo: "Sobre o atelier e versão",
    descricao: "Versão instalada, procurar atualização agora e links das releases no GitHub.",
    palavras: ["sobre", "versao", "atualizacao", "github", "releases", "changelog", "novidades"],
    alvo: "Sobre o atelier",
    escopo: "app",
  },

  // Escopo da bancada
  {
    id: "bancada-nome-pasta",
    secao: "bancada",
    secaoNome: "Bancada",
    titulo: "Nome, pasta e workspace da bancada",
    descricao: "Renomeia a bancada aberta, abre a pasta no disco ou abre o workspace da bancada.",
    palavras: ["bancada", "nome", "pasta", "diretorio", "workspace", "renomear"],
    alvo: "Bancada",
    escopo: "bancada",
  },
  {
    id: "bancada-tipos",
    secao: "tipos",
    secaoNome: "Tipos e modelos",
    titulo: "Tipos de documento e modelos",
    descricao: "Configura tipos, propriedades, status e templates dos documentos da bancada.",
    palavras: ["tipo", "tipos", "modelo", "modelos", "template", "propriedade", "propriedades", "documento", "esquema"],
    alvo: "Tipos e modelos",
    escopo: "bancada",
  },
];

/**
 * Busca itens de configuração ignorando acentos e maiúsculas.
 * Todos os termos digitados precisam casar em pelo menos um campo (título, seção, palavras-chave ou descrição).
 */
export function buscarConfig(consulta: string, escopo: EscopoConfig = "app"): ResultadoBuscaConfig[] {
  const q = normalizarTexto(consulta);
  if (!q) return [];
  const termos = q.split(" ").filter(Boolean);

  const resultados: ResultadoBuscaConfig[] = [];
  for (const item of INDICE_CONFIG) {
    if (item.escopo !== escopo) continue;
    const titulo = normalizarTexto(item.titulo);
    const secao = normalizarTexto(item.secaoNome);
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
