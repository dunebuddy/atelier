// Um site numa aba do atelier (o agente abre com `tela` abrir `url`; links do editor e do checklist também). O
// navegador do sistema só quando o Paulo pede, pelo botão. Site que proíbe ser mostrado dentro de outro (Google,
// bancos: X-Frame-Options) é verificado pelo núcleo (site.rs) e vira um cartão para abrir numa janela nativa isolada
// do atelier (ou no navegador do sistema); se a verificação falhar, o iframe tenta como sempre (a dica embaixo continua).
import { useEffect, useState } from "react";
import { AppWindow, ExternalLink, RotateCw, ShieldOff } from "lucide-react";

import { abrirNoNavegador, abrirSiteEmJanela, api, ehApp } from "../api";
import { avisar } from "../ui";
export { abrirNoNavegador };

/** Abre o endereço numa aba de site do atelier, ao lado da atual. */
export function abrirSite(url: string) {
  window.dispatchEvent(new CustomEvent("atelier:abrir", { detail: { rota: { v: "site", url }, nova: true } }));
}

export function Site({ url }: { url: string }) {
  const [versao, setVersao] = useState(0);
  const [bloqueio, setBloqueio] = useState<{ motivo: string | null } | null>(null);
  const [forcar, setForcar] = useState(false);

  const noApp = ehApp();
  const urlHttp = /^https?:\/\//i.test(url.trim());

  // verifica em paralelo ao iframe (que continua como sempre); mudou o endereço, recarregou ou desmontou: cancela
  useEffect(() => {
    setBloqueio(null);
    setForcar(false);
    if (!urlHttp) return;
    const ac = new AbortController();
    api.verificarSite(url, ac.signal)
      .then((r) => { if (!ac.signal.aborted && r.bloqueado) setBloqueio({ motivo: r.motivo }); })
      .catch(() => {}); // erro nunca bloqueia: o iframe tenta normalmente
    return () => ac.abort();
  }, [url, urlHttp, versao]);

  const dominio = (() => { try { return new URL(url).host; } catch { return url; } })();
  const bloqueado = bloqueio !== null && !forcar;
  const podeJanela = noApp && urlHttp;

  const abrirEmJanela = async () => {
    try {
      const abriu = await abrirSiteEmJanela(url, dominio);
      if (!abriu) abrirNoNavegador(url);
    } catch (e) {
      avisar(`Não consegui abrir a janela do atelier: ${e instanceof Error ? e.message : String(e)}`, undefined, true);
    }
  };

  return (
    <div className="site">
      <div className="site-barra">
        <button className="btn-icone" title="Recarregar" onClick={() => setVersao((v) => v + 1)}><RotateCw size={14} /></button>
        <span className="site-url" title={url}>{url}</span>
        {podeJanela && (
          <button className="btn-icone" title="Abrir em janela do atelier" onClick={abrirEmJanela}>
            <AppWindow size={14} />
          </button>
        )}
        <button className="btn-icone" title="Abrir no navegador do sistema" onClick={() => abrirNoNavegador(url)}>
          <ExternalLink size={14} />
        </button>
      </div>
      {bloqueado ? (
        <div className="site-bloqueado">
          <div className="site-bloqueado-cartao">
            <div className="site-bloqueado-icone"><ShieldOff size={26} /></div>
            <h3>Este site não abre aqui dentro</h3>
            <div className="site-bloqueado-dominio">{dominio}</div>
            {podeJanela ? (
              <p>O {dominio} proíbe abertura dentro de uma aba. Você pode abri-lo numa janela própria do atelier (isolada e com login salvo) ou no navegador do sistema.</p>
            ) : (
              <p>O {dominio} não permite ser aberto dentro de outro aplicativo. Abra no navegador do sistema para usar normalmente.</p>
            )}
            {bloqueio?.motivo && <p className="site-bloqueado-motivo">{bloqueio.motivo}</p>}
            <div className="site-bloqueado-acoes">
              {podeJanela ? (
                <>
                  <button className="btn primario" onClick={abrirEmJanela}><AppWindow size={14} /> Abrir em janela do atelier</button>
                  <button className="btn" onClick={() => abrirNoNavegador(url)}><ExternalLink size={14} /> Abrir no navegador do sistema</button>
                </>
              ) : (
                <button className="btn primario" onClick={() => abrirNoNavegador(url)}><ExternalLink size={14} /> Abrir no navegador</button>
              )}
            </div>
            <button className="site-bloqueado-forcar" onClick={() => setForcar(true)}>Tentar abrir aqui mesmo assim</button>
          </div>
        </div>
      ) : (
        <>
          <iframe key={versao} className="site-moldura" src={url} title={url}
            sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads" />
          <div className="site-dica">
            {podeJanela ? (
              <>Ficou em branco? Alguns sites não deixam abrir dentro de uma aba: use <AppWindow size={11} /> para abrir em janela do atelier ou <ExternalLink size={11} /> para o navegador.</>
            ) : (
              <>Ficou em branco? Alguns sites não deixam abrir dentro de outro app: use o botão <ExternalLink size={11} /> lá em cima.</>
            )}
          </div>
        </>
      )}
    </div>
  );
}
