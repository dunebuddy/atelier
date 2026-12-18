// Um site numa aba do atelier (o agente abre com `tela` abrir `url`; links do editor e do checklist também). O
// navegador do sistema só quando o Paulo pede, pelo botão. Site que proíbe ser mostrado dentro de outro (Google,
// bancos: X-Frame-Options) é verificado pelo núcleo (site.rs) e vira um cartão com o botão "Abrir no navegador"; se a
// verificação falhar, o iframe tenta como sempre (a dica embaixo continua).
import { useEffect, useState } from "react";
import { ExternalLink, RotateCw, ShieldOff } from "lucide-react";

import { abrirNoNavegador, api } from "../api";
export { abrirNoNavegador };

/** Abre o endereço numa aba de site do atelier, ao lado da atual. */
export function abrirSite(url: string) {
  window.dispatchEvent(new CustomEvent("atelier:abrir", { detail: { rota: { v: "site", url }, nova: true } }));
}

export function Site({ url }: { url: string }) {
  const [versao, setVersao] = useState(0);
  const [bloqueio, setBloqueio] = useState<{ motivo: string | null } | null>(null);
  const [forcar, setForcar] = useState(false);

  // verifica em paralelo ao iframe (que continua como sempre); mudou o endereço, recarregou ou desmontou: cancela
  useEffect(() => {
    setBloqueio(null);
    setForcar(false);
    if (!/^https?:\/\//i.test(url)) return;
    const ac = new AbortController();
    api.verificarSite(url, ac.signal)
      .then((r) => { if (!ac.signal.aborted && r.bloqueado) setBloqueio({ motivo: r.motivo }); })
      .catch(() => {}); // erro nunca bloqueia: o iframe tenta normalmente
    return () => ac.abort();
  }, [url, versao]);

  const dominio = (() => { try { return new URL(url).host; } catch { return url; } })();
  const bloqueado = bloqueio !== null && !forcar;
  return (
    <div className="site">
      <div className="site-barra">
        <button className="btn-icone" title="Recarregar" onClick={() => setVersao((v) => v + 1)}><RotateCw size={14} /></button>
        <span className="site-url" title={url}>{url}</span>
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
            <p>O {dominio} não permite ser aberto dentro de outro aplicativo. Abra no navegador do sistema para usar normalmente.</p>
            {bloqueio?.motivo && <p className="site-bloqueado-motivo">{bloqueio.motivo}</p>}
            <button className="btn primario" onClick={() => abrirNoNavegador(url)}><ExternalLink size={14} /> Abrir no navegador</button>
            <button className="site-bloqueado-forcar" onClick={() => setForcar(true)}>Tentar abrir aqui mesmo assim</button>
          </div>
        </div>
      ) : (
        <>
          <iframe key={versao} className="site-moldura" src={url} title={url}
            sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads" />
          <div className="site-dica">Ficou em branco? Alguns sites não deixam abrir dentro de outro app: use o botão <ExternalLink size={11} /> lá em cima.</div>
        </>
      )}
    </div>
  );
}
