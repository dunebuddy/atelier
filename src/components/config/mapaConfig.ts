// Mapa declarativo das seções, grupos, escopos e aliases legados das Configurações.
// Para adicionar uma seção nova (ex.: Rede / Sincronização na v0.5.0), basta incluir uma entrada no grupo desejado.

export type SecaoCanonica =
  | "aparencia"
  | "espaco"
  | "atalhos"
  | "notificacoes"
  | "agentes"
  | "conversa"
  | "orquestrador"
  | "ditado"
  | "sistema"
  | "workspaces"
  | "rede"
  | "terminal"
  | "desempenho"
  | "atualizacoes"
  | "sobre"
  | "workspace"
  | "tipos";

export type SecaoLegada =
  // `bancadas` e `bancada` eram, na v0.7.x, o que hoje se chama `workspaces` e `workspace` (o contêiner externo): o MCP
  // e links antigos ainda pedem assim, e continuam abrindo as mesmas telas.
  | "bancadas"
  | "bancada"
  | "geral"
  | "integracoes"
  | "mcps"
  | "automacao"
  | "editor"
  | "painel";

export type SecaoConfig = SecaoCanonica | SecaoLegada;

export type EscopoSecao = "pessoal" | "maquina" | "workspace";

export type AbaAgentes = "clis" | "mcps";

export type IconeSecao =
  | "Palette"
  | "LayoutPanelLeft"
  | "Keyboard"
  | "Bell"
  | "MessageSquare"
  | "Workflow"
  | "Plug"
  | "Mic"
  | "Monitor"
  | "Package"
  | "Network"
  | "SquareTerminal"
  | "Activity"
  | "Download"
  | "Info"
  | "FolderCog"
  | "Shapes";

export interface DefinicaoSecao {
  id: SecaoCanonica;
  rotulo: string;
  titulo: string;
  subtitulo: string;
  icone: IconeSecao;
  escopo: EscopoSecao;
  /** Seções com tabelas, grids amplos ou diagramas ocupam toda a largura útil do painel. */
  larga?: boolean;
}

export interface GrupoConfig {
  id: "interface" | "agentes" | "maquina" | "workspace";
  titulo: string;
  soComWorkspace?: boolean;
  itens: DefinicaoSecao[];
}

export const GRUPOS_CONFIG: GrupoConfig[] = [
  {
    id: "interface",
    titulo: "Interface & trabalho",
    itens: [
      {
        id: "aparencia",
        rotulo: "Aparência",
        titulo: "Aparência",
        subtitulo: "Tema visual, tamanho da letra e esquemas de cor dos gráficos.",
        icone: "Palette",
        escopo: "pessoal",
      },
      {
        id: "espaco",
        rotulo: "Espaço de trabalho",
        titulo: "Espaço de trabalho",
        subtitulo: "Painel padrão de bancadas, salvamento do editor e rotinas automáticas.",
        icone: "LayoutPanelLeft",
        escopo: "pessoal",
        larga: true,
      },
      {
        id: "atalhos",
        rotulo: "Atalhos",
        titulo: "Atalhos",
        subtitulo: "Personalize combinações de teclas e atalhos em dois tempos do atelier.",
        icone: "Keyboard",
        escopo: "pessoal",
        larga: true,
      },
      {
        id: "notificacoes",
        rotulo: "Notificações",
        titulo: "Notificações",
        subtitulo: "Posição, duração, nível e assuntos dos avisos exibidos na tela.",
        icone: "Bell",
        escopo: "pessoal",
      },
    ],
  },
  {
    id: "agentes",
    titulo: "Agentes & IA",
    itens: [
      {
        id: "agentes",
        rotulo: "Agentes & MCPs",
        titulo: "Agentes & MCPs",
        subtitulo: "Conexão de cada agente com o atelier (MCP, hooks, conversa) e servidores MCP externos.",
        icone: "Plug",
        escopo: "maquina",
        larga: true,
      },
      {
        id: "conversa",
        rotulo: "Conversa",
        titulo: "Conversa",
        subtitulo: "Agente padrão para novas conversas e altura da caixa de mensagem.",
        icone: "MessageSquare",
        escopo: "pessoal",
      },
      {
        id: "orquestrador",
        rotulo: "Orquestrador",
        titulo: "Orquestrador",
        subtitulo: "Modelos liberados, limites de concorrência, cotas e capacidades por provedor.",
        icone: "Workflow",
        escopo: "pessoal",
        larga: true,
      },
      {
        id: "ditado",
        rotulo: "Ditado (Voz)",
        titulo: "Ditado (Voz)",
        subtitulo: "Modelos locais de transcrição por voz, aceleração de hardware e memória.",
        icone: "Mic",
        escopo: "maquina",
      },
    ],
  },
  {
    id: "maquina",
    titulo: "Esta máquina",
    itens: [
      {
        id: "sistema",
        rotulo: "Sistema",
        titulo: "Sistema",
        subtitulo: "Comportamento da janela, bandeja do sistema, idioma e arquivo config.toml.",
        icone: "Monitor",
        escopo: "maquina",
      },
      {
        id: "workspaces",
        rotulo: "Workspaces",
        titulo: "Workspaces",
        subtitulo: "Crie novas pastas ou gerencie e troque os workspaces locais desta máquina.",
        icone: "Package",
        escopo: "maquina",
      },
      {
        id: "rede",
        rotulo: "Warp",
        titulo: "Warp",
        subtitulo: "Sincronização P2P direta e cifrada entre seus dispositivos.",
        icone: "Network",
        escopo: "maquina",
        larga: true,
      },
      {
        id: "terminal",
        rotulo: "Terminal",
        titulo: "Terminal",
        subtitulo: "Fonte, tamanho, prévia de símbolos Nerd Font e confirmação de links.",
        icone: "SquareTerminal",
        escopo: "maquina",
      },
      {
        id: "desempenho",
        rotulo: "Desempenho",
        titulo: "Desempenho",
        subtitulo: "Telemetria local de tempo, memória e processador para diagnóstico.",
        icone: "Activity",
        escopo: "maquina",
      },
      {
        id: "atualizacoes",
        rotulo: "Atualizações",
        titulo: "Atualizações",
        subtitulo: "Versão instalada, verificação de novidades e histórico de releases.",
        icone: "Download",
        escopo: "maquina",
      },
      {
        id: "sobre",
        rotulo: "Sobre",
        titulo: "Sobre",
        subtitulo: "Informações sobre o atelier, código-fonte e licença.",
        icone: "Info",
        escopo: "maquina",
      },
    ],
  },
  {
    id: "workspace",
    titulo: "Este workspace",
    soComWorkspace: true,
    itens: [
      {
        id: "workspace",
        rotulo: "Geral do workspace",
        titulo: "Geral do workspace",
        subtitulo: "Nome, pasta no disco e bancada dedicada do workspace ativo.",
        icone: "FolderCog",
        escopo: "workspace",
      },
      {
        id: "tipos",
        rotulo: "Tipos e modelos",
        titulo: "Tipos e modelos",
        subtitulo: "Tipos de documento, propriedades, status e modelos deste workspace.",
        icone: "Shapes",
        escopo: "workspace",
      },
    ],
  },
];

export const META_SECAO: Record<SecaoCanonica, DefinicaoSecao> = Object.fromEntries(
  GRUPOS_CONFIG.flatMap((g) => g.itens.map((it) => [it.id, it])),
) as Record<SecaoCanonica, DefinicaoSecao>;

export interface DestinoInicial {
  secao: SecaoCanonica;
  abaAgentes?: AbaAgentes;
  alvo?: string;
}

/** Normaliza qualquer ID de seção (novo ou legado) para a seção canônica, aba interna e bloco de destino. */
export function resolverInicial(inicial: SecaoConfig | undefined, temWorkspace: boolean): DestinoInicial {
  switch (inicial) {
    case "integracoes":
      return { secao: "agentes", abaAgentes: "clis" };
    case "mcps":
      return { secao: "agentes", abaAgentes: "mcps" };
    case "painel":
      return { secao: "espaco", alvo: "Painel padrão" };
    case "editor":
      return { secao: "espaco", alvo: "Editor de arquivos" };
    case "automacao":
      return { secao: "espaco", alvo: "Automação" };
    case "geral":
      return { secao: "sistema" };
    case "bancadas":
      return { secao: "workspaces" };
    case "bancada":
      return temWorkspace ? { secao: "workspace" } : { secao: "aparencia" };
    case "workspace":
    case "tipos":
      return temWorkspace ? { secao: inicial } : { secao: "aparencia" };
    default:
      if (inicial && inicial in META_SECAO) {
        return { secao: inicial as SecaoCanonica };
      }
      return { secao: "aparencia" };
  }
}
