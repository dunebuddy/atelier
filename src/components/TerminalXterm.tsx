import { useEffect, useRef, useState } from "react";
import { Terminal as XTerm } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { BASE } from "../api";
import { bate, doPainel } from "../atalhos";
import { atender, ehEntradaDeUsuarioTerminal, esquecerAgente, estadoDaSessao, marcarAgente, sessaoEmFoco } from "../agentes";
import { WORKSPACE_DA_JANELA } from "../janela";
import { usarLarguras } from "../larguras";
import { colarEspecial, imagemEscondida } from "../colar";
import { fonteEmbutidaPronta, lerFonteTerminal, pilhaDeFontes } from "../fonteTerminal";
import { abrirLinkDoTerminal } from "../linkTerminal";
import { falhou } from "../ui";
import { descreverDestino, elementoAVista, registrarEditorDitado } from "../ditadoAlvo";
import { colar, itensDoLink, menuDe } from "../menuContexto";
import { abrirNoNavegador } from "./Site";

// O terminal em si (xterm ligado ao processo pelo WebSocket). Fica num arquivo à parte para ser carregado só quando
// o primeiro terminal abre (ver TerminalJanela em Terminal.tsx).

export interface Aba {
  id: number;
  titulo: string;
  cwd?: string;
  mesa?: string;
  programa?: string;
  shell?: string;
  /** abrir o agente já no login deste servidor MCP ("" = só o agente, mesmo sem ele ligado como terminal) */
  mcp?: string;
  /** abrir o agente já no fluxo de login da conta dele */
  login?: boolean;
}

const WS = BASE.replace(/^http/, "ws");

function cor(nome: string) {
  return getComputedStyle(document.documentElement).getPropertyValue(`--${nome}`).trim() || undefined;
}

export function TerminalXterm({ aba, visivel }: { aba: Aba; visivel: boolean; aoSair: () => void }) {
  const caixa = useRef<HTMLDivElement>(null);
  const ajustar = useRef<() => void>(() => {});
  // o teclado vem para cá quando o terminal nasce ou reaparece na janela ativa (senão fica no botão que o abriu e o
  // que se digita se perde)
  const focar = useRef<() => void>(() => {});
  // para o botão direito: o terminal e o link (marcado pelo programa) que está embaixo do mouse
  const terminal = useRef<XTerm | null>(null);
  const linkSob = useRef<string | null>(null);
  // o xterm só nasce quando a aba aparece pela primeira vez (criado escondido, sem tamanho, ele quebra)
  const [pronto, setPronto] = useState(false);
  useEffect(() => {
    if (visivel && !pronto) requestAnimationFrame(() => setPronto(true));
  }, [visivel, pronto]);

  useEffect(() => {
    if (!pronto || !caixa.current) return;
    let morto = false;
    const term = new XTerm({
      // a escolhida em Configurações → Terminal, com as Nerd Fonts atrás para os ícones dos prompts
      fontFamily: pilhaDeFontes(lerFonteTerminal().familia),
      fontSize: lerFonteTerminal().tamanho,
      cursorBlink: true,
      // Ctrl+clique em link: a pergunta é do atelier (com "não perguntar mais"), não o confirm do navegador
      linkHandler: {
        activate: (e, uri) => { if (e.button !== 2) abrirLinkDoTerminal(uri); },
        hover: (_e, uri) => { linkSob.current = uri; },
        leave: () => { linkSob.current = null; },
      },
      allowProposedApi: true,
      // do outro lado está o ConPTY do Windows: sem isto, ao ganhar linhas o xterm puxa o histórico para a tela e o
      // ConPTY acha que elas estão vazias; o redesenho seguinte do agente sai com palavra comida e quebra fora do lugar
      ...(navigator.userAgent.includes("Windows") ? { windowsPty: { backend: "conpty" as const, buildNumber: 22000 } } : {}),
      theme: {
        background: cor("bg-fundo"),
        foreground: cor("texto"),
        cursor: cor("acento"),
        selectionBackground: cor("acento-suave"),
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    // quantas colunas cada caractere ocupa, igual ao outro lado (ver larguras.ts); a saída só é escrita depois disso
    const larguras = usarLarguras(term);
    term.open(caixa.current!);
    terminal.current = term;
    try { fit.fit(); } catch { /* ainda sem tamanho */ }
    focar.current = () => { if (!morto && caixa.current?.closest(".janela.ativa")) term.focus(); };
    focar.current();
    // a fonte pode chegar depois do open: mede de novo a célula e redesenha
    void fonteEmbutidaPronta().then(() => {
      if (morto) return;
      term.options.fontFamily = term.options.fontFamily + " ";
      ajustar.current();
    });

    const q = new URLSearchParams({ cols: String(term.cols), rows: String(term.rows) });
    if (aba.cwd) q.set("cwd", aba.cwd);
    if (aba.programa) q.set("programa", aba.programa);
    if (aba.shell) q.set("shell", aba.shell);
    if (aba.mcp !== undefined) q.set("mcp", aba.mcp);
    if (aba.login) q.set("login", "1");
    q.set("sessao", String(aba.id));
    if (aba.mesa) q.set("mesa", aba.mesa);
    if (WORKSPACE_DA_JANELA) q.set("workspace", WORKSPACE_DA_JANELA);
    const ws = new WebSocket(`${WS}/terminal?${q}`);
    ws.binaryType = "arraybuffer";
    // o then mantém a ordem dos pedaços (todos esperam a mesma promessa)
    ws.onmessage = (ev) => { void larguras.then(() => !morto && term.write(typeof ev.data === "string" ? ev.data : new Uint8Array(ev.data))); };
    ws.onclose = () => { if (!morto) esquecerAgente(aba.id); void larguras.then(() => !morto && term.write("\r\n\x1b[2m[sessão encerrada]\x1b[0m\r\n")); };
    const dados = term.onData((d) => ws.readyState === WebSocket.OPEN && ws.send(JSON.stringify({ t: "i", d })));

    // Ctrl+V: false deixa o navegador colar sozinho (o xterm recebe o "paste", com bracketed paste); antes o atalho
    // também lia a área de transferência e mandava, e colava duas vezes. Ctrl+C copia quando há seleção (senão manda
    // o Ctrl+C para o programa)
    // o sino do terminal (vários agentes tocam quando esperam você) acende a bancada; digitar responde
    // (com o cursor neste terminal você já está vendo: não entra na fila da barra de status)
    // colar imagem: com só imagem na área de transferência o navegador não tem texto para colar e nada chegava ao
    // programa. Manda a tecla com que o Claude Code lê a imagem da área de transferência: Alt+V no Windows (lá o
    // Ctrl+V é do terminal), Ctrl+V nos outros.
    const colar = (e: ClipboardEvent) => {
      const d = e.clipboardData;
      if (!d || d.getData("text/plain")) return;
      // arquivos copiados no gerenciador: cola os caminhos, com aspas onde precisa (como arrastar para um terminal)
      if (d.types.includes("text/uri-list")) {
        const c = colarEspecial(d);
        if (!c) return;
        e.preventDefault();
        e.stopPropagation();
        c.then(({ caminhos }) => !morto && caminhos.length && term.paste(caminhos.map((x) => (/^[\w./+:@%-]+$/.test(x) ? x : `'${x.replace(/'/g, "'\\''")}'`)).join(" ") + " ")).catch(falhou);
        return;
      }
      if (![...d.items].some((i) => i.kind === "file" && i.type.startsWith("image/")) && !imagemEscondida(d)) return;
      e.preventDefault();
      e.stopPropagation();
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({ t: "i", d: navigator.userAgent.includes("Windows") ? "\x1bv" : "\x16" }));
    };
    const caixaAtual = caixa.current!;
    const soltarDitado = registrarEditorDitado(caixaAtual, {
      capturar: () => ({
        elemento: caixaAtual,
        destino: aba.titulo || descreverDestino(caixaAtual),
        envia: false,
        vivo: () => !morto && caixaAtual.isConnected && ws.readyState === WebSocket.OPEN,
        aVista: () => elementoAVista(caixaAtual),
        inserir: (t) => {
          if (morto || !caixaAtual.isConnected || ws.readyState !== WebSocket.OPEN) return false;
          const limpo = t.trim();
          if (!limpo) return true;
          term.focus();
          term.paste(limpo);
          return true;
        },
      }),
    });
    caixaAtual.addEventListener("paste", colar, true);
    // acento no Linux com o WebKitGTK antigo do AppImage e o teclado do KWin (plasma-keyboard, KDE no Wayland): o
    // acento chega como compositionend SEM compositionstart antes. A tecla (keyCode 229) já manda a letra certa, mas
    // o xterm, no compositionend, manda de novo tudo o que está na caixinha escondida desde um início que não houve:
    // "ã", "ãã", "ããã"... (e o Claude Code redesenha isso com vãos). Segura esse compositionend antes do xterm.
    // Composição de verdade (IBus, Windows, japonês) tem o compositionstart e segue igual.
    let compondo = false;
    const inicioComposicao = () => { compondo = true; };
    const fimComposicao = (e: CompositionEvent) => {
      if (!compondo) e.stopImmediatePropagation();
      compondo = false;
    };
    caixaAtual.addEventListener("compositionstart", inicioComposicao, true);
    caixaAtual.addEventListener("compositionend", fimComposicao, true);
    // e a caixinha escondida do xterm fica vazia depois de cada envio: o teclado do KWin escreve nela (acentos e o
    // espaço depois deles) e, depois de um espaço, mexe no texto em volta do cursor; o xterm então não acha o
    // "antes" dentro do "depois" e reenviava a caixinha inteira (ããçáá... a cada "espaço + á"). Vazia, não há o que
    // reenviar. Durante uma composição de verdade (IBus, japonês) não mexe.
    term.onData(() => {
      if (compondo) return;
      window.setTimeout(() => { if (!compondo && term.textarea) term.textarea.value = ""; }, 0);
    });
    // só aba de agente: o sino do shell (Tab no fish/bash, less, vim) não acende carinha
    term.onBell(() => {
      if (!aba.programa) return;
      marcarAgente(aba.id, "esperando");
      if (sessaoEmFoco() === aba.id) atender([aba.id]);
    });
    // a pessoa atendeu o agente: "parado". Quem acende "trabalhando" é o hook do agente quando o turno começa de verdade
    // (o Codex só avisa no fim; sem isso um clique/foco no terminal prendia o robô em laranja)
    term.onData((d) => {
      if (!aba.programa || !ehEntradaDeUsuarioTerminal(d)) return;
      if (estadoDaSessao(aba.id) === "esperando") marcarAgente(aba.id, "parado");
    });
    term.attachCustomKeyEventHandler((e) => {
      if (e.type !== "keydown") return true;
      if (e.ctrlKey && e.key === "c" && term.hasSelection()) { navigator.clipboard.writeText(term.getSelection()); return false; }
      if (e.ctrlKey && !e.shiftKey && e.key === "v") return false;
      // Shift+Enter e Ctrl+Enter: quebra de linha no Claude Code (ESC + Enter, como no VS Code do Paulo), em vez de
      // enviar; o xterm mandaria o Ctrl+Enter igual ao Enter
      if (e.key === "Enter" && (e.shiftKey !== e.ctrlKey) && !e.altKey) { ws.send(JSON.stringify({ t: "i", d: "\x1b\r" })); return false; }
      // false: o xterm não trata a tecla e ela sobe até o app (novo terminal, andar na fita...)
      if (bate("terminal", e) || doPainel(e)) return false;
      return true;
    });

    // o tamanho só vai ao processo quando muda de verdade, e uma vez só depois que o arrastar/animar assenta: cada
    // resize faz o agente redesenhar a tela inteira, e uma rajada deles embaralhava o texto (palavra comida, linha
    // quebrada no canto errado)
    let enviado = "";
    let espera = 0;
    const mandarTamanho = () => {
      clearTimeout(espera);
      espera = window.setTimeout(() => {
        const t = `${term.cols}x${term.rows}`;
        if (morto || t === enviado || ws.readyState !== WebSocket.OPEN) return;
        enviado = t;
        ws.send(JSON.stringify({ t: "r", c: term.cols, l: term.rows }));
      }, 120);
    };
    ajustar.current = () => {
      if (morto || !caixa.current?.offsetHeight) return;
      try {
        const antes = `${term.cols}x${term.rows}`;
        fit.fit();
        if (`${term.cols}x${term.rows}` !== antes) term.refresh(0, term.rows - 1);
        mandarTamanho();
      } catch { /* ignore */ }
    };
    // trocou a fonte nas configurações (nesta janela ou em outra do atelier): aplica e refaz as colunas
    const novaFonte = () => {
      if (morto) return;
      const f = lerFonteTerminal();
      term.options.fontFamily = pilhaDeFontes(f.familia);
      term.options.fontSize = f.tamanho;
      ajustar.current();
    };
    const fonteDeOutraJanela = (e: StorageEvent) => { if (e.key === "atelier.terminal.fonte") novaFonte(); };
    window.addEventListener("atelier:fonte-terminal", novaFonte);
    window.addEventListener("storage", fonteDeOutraJanela);
    const obs = new ResizeObserver(() => ajustar.current());
    obs.observe(caixa.current!);
    ws.onopen = () => ajustar.current();

    return () => {
      morto = true;
      soltarDitado();
      terminal.current = null;
      clearTimeout(espera);
      obs.disconnect();
      window.removeEventListener("atelier:fonte-terminal", novaFonte);
      window.removeEventListener("storage", fonteDeOutraJanela);
      caixaAtual.removeEventListener("paste", colar, true);
      caixaAtual.removeEventListener("compositionstart", inicioComposicao, true);
      caixaAtual.removeEventListener("compositionend", fimComposicao, true);
      dados.dispose();
      ws.close();
      // dá um quadro para o xterm terminar o que estava desenhando antes de sumir
      requestAnimationFrame(() => { try { term.dispose(); } catch { /* já foi */ } });
    };
  }, [aba.id, pronto]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (visivel) queueMicrotask(() => { ajustar.current(); focar.current(); });
  }, [visivel]);

  // pôr o foco no terminal é ir até o agente: sai da fila da barra de status na hora, sem precisar clicar na pílula
  // o terminal tem a própria seleção e o próprio colar: o menu é todo dele
  const menu = menuDe(() => {
    const term = terminal.current;
    if (!term) return [];
    const link = linkSob.current;
    return [
      ...(link ? [...itensDoLink(link, () => abrirNoNavegador(link)), "sep" as const] : []),
      { rotulo: "Copiar", desligado: !term.hasSelection(), ao: () => navigator.clipboard.writeText(term.getSelection()) },
      { rotulo: "Colar", ao: () => {
        term.focus();
        // o xterm deixa a seleção na caixinha escondida no botão direito: vazia, o colar não se mistura com ela
        if (term.textarea) term.textarea.value = "";
        return colar();
      } },
      { rotulo: "Selecionar tudo", ao: () => term.selectAll() },
    ];
  }, { noCampo: true, sozinho: true });

  return <div className="pt-term" ref={caixa} data-sessao={aba.id} onFocus={() => atender([aba.id])} onContextMenu={menu} style={{ display: visivel ? "block" : "none" }} />;
}
