// Quem lê dados do workspace (itens, visões, favoritos, resumos...) relê quando o servidor avisa que o banco mudou.
// O App traduz o `{"acao":"mudou"}` (1×/s enquanto um agente faz streaming) em `atelier:dados`; o `focus` é só da
// janela de verdade (antes o App o disparava falso e acordava tudo, inclusive temas e workspaces).

export const EVENTO_DADOS = "atelier:dados";

export interface OuvinteDeDados {
  /** pede uma releitura: `forcar` ignora o intervalo mínimo (voltou à janela, abriu); sem ele, espera o intervalo */
  pedir: (forcar?: boolean) => void;
  parar: () => void;
}

/**
 * Chama `recarregar` quando os dados mudam (`atelier:dados`) e quando a janela volta (`focus` e `visibilitychange`).
 * - escondida (`document.hidden`), a mudança só fica anotada; relê uma vez ao voltar a ficar visível;
 * - no máximo uma releitura por `intervaloMs` (a última do intervalo não se perde: roda no fim dele);
 * - se `recarregar` devolve uma promessa e há uma rodada em andamento, não empilha outra: coalesce em uma depois.
 */
export function ouvirDados(recarregar: () => unknown, intervaloMs = 1500): OuvinteDeDados {
  let rodando = false;
  let pendente = false;
  let sujo = false;
  let ultimoInicio = 0;
  let timer: number | undefined;
  let parou = false;

  const rodar = () => {
    if (parou) return;
    rodando = true;
    ultimoInicio = Date.now();
    const fim = () => {
      rodando = false;
      if (pendente) { pendente = false; pedir(false); }
    };
    try {
      Promise.resolve(recarregar()).then(fim, fim);
    } catch {
      fim();
    }
  };
  const pedir = (forcar = false) => {
    if (parou) return;
    if (rodando) { pendente = true; return; }
    if (forcar) {
      window.clearTimeout(timer);
      timer = undefined;
      rodar();
      return;
    }
    if (timer !== undefined) return;
    const espera = ultimoInicio + intervaloMs - Date.now();
    if (espera <= 0) rodar();
    else timer = window.setTimeout(() => { timer = undefined; pedir(false); }, espera);
  };

  const aoMudar = () => {
    if (document.hidden) { sujo = true; return; }
    pedir(false);
  };
  const aoFocar = () => { sujo = false; pedir(true); };
  const aoVisivel = () => {
    if (document.hidden || !sujo) return;
    sujo = false;
    pedir(true);
  };
  window.addEventListener(EVENTO_DADOS, aoMudar);
  window.addEventListener("focus", aoFocar);
  document.addEventListener("visibilitychange", aoVisivel);
  return {
    pedir,
    parar: () => {
      parou = true;
      window.clearTimeout(timer);
      window.removeEventListener(EVENTO_DADOS, aoMudar);
      window.removeEventListener("focus", aoFocar);
      document.removeEventListener("visibilitychange", aoVisivel);
    },
  };
}
