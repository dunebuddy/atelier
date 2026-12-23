import { useCallback, useEffect, useRef, useState } from "react";
import { Eye, MousePointerClick, Power } from "lucide-react";
import { api, type EventoRedeTela, type InfoSessaoTela, type ModoTela } from "../api";
import { obterEstadoRede } from "../redeEstadoCompartilhado";
import { avisar, falhou } from "../ui";
import "./portalTela.css";

interface SessaoPilula {
  sessao_id: string;
  peer_nome: string;
  peer_device_id: string;
  papel: string;
  modo: ModoTela;
}

function paraSessaoPilula(s: InfoSessaoTela): SessaoPilula {
  return {
    sessao_id: s.sessao_id,
    peer_nome: s.peer_nome,
    peer_device_id: s.peer_device_id,
    papel: s.papel,
    modo: s.modo,
  };
}

function clamp01(v: number): number {
  if (!Number.isFinite(v)) return 0;
  if (v < 0) return 0;
  if (v > 1) return 1;
  return v;
}

function arred4(v: number): number {
  return Math.round(v * 10_000) / 10_000;
}

/**
 * Pílula fixa de transparência no hospedeiro (#150).
 * Sempre montada no shell do app: mostra quem está vendo ou controlando a tela deste PC,
 * permite derrubar a sessão imediatamente e informa sua área normalizada ao servidor para
 * bloquear cliques remotos sobre a pílula.
 */
export function PilulaTelaRemota() {
  const [sessoes, setSessoes] = useState<SessaoPilula[]>([]);
  const [desconectando, setDesconectando] = useState(false);
  const pilulaRef = useRef<HTMLDivElement | null>(null);
  const ultimoBoundsRef = useRef<string | null>(null);

  const sincronizarSessoes = useCallback(() => {
    api
      .redeTelaSessoes()
      .then((resp) => {
        setSessoes((resp.sessoes ?? []).map(paraSessaoPilula));
      })
      .catch(() => {
        // Silencioso quando a rede está desligada, sem feature `rede` ou sem token no navegador de teste
      });
  }, []);

  useEffect(() => {
    let ativo = true;
    obterEstadoRede()
      .then((est) => {
        if (!ativo) return;
        if (est && est.estado === "ativa") {
          sincronizarSessoes();
        }
      })
      .catch(() => {});

    const aoEvento = (e: Event) => {
      const d = (e as CustomEvent<EventoRedeTela>).detail;
      if (!d || (d.acao && d.acao !== "rede")) return;

      if (d.evento === "tela_sessao_aberta" && d.sessao_id) {
        const nova: SessaoPilula = {
          sessao_id: d.sessao_id,
          peer_nome: d.peer_nome || d.nome || "Outro dispositivo",
          peer_device_id: d.peer_device_id || d.device_id || "",
          papel: d.papel || "par",
          modo: d.modo === "controlar" ? "controlar" : "somente_ver",
        };
        setSessoes((prev) => [...prev.filter((s) => s.sessao_id !== nova.sessao_id), nova]);
        return;
      }

      if (d.evento === "tela_modo_mudou" && d.sessao_id) {
        const modo: ModoTela = d.modo === "controlar" ? "controlar" : "somente_ver";
        setSessoes((prev) => {
          const existe = prev.some((s) => s.sessao_id === d.sessao_id);
          if (existe) {
            return prev.map((s) => (s.sessao_id === d.sessao_id ? { ...s, modo } : s));
          }
          return [
            ...prev,
            {
              sessao_id: d.sessao_id!,
              peer_nome: d.peer_nome || d.nome || "Outro dispositivo",
              peer_device_id: d.peer_device_id || d.device_id || "",
              papel: d.papel || "par",
              modo,
            },
          ];
        });
        return;
      }

      if (d.evento === "tela_sessao_encerrada" && d.sessao_id) {
        setSessoes((prev) => prev.filter((s) => s.sessao_id !== d.sessao_id));
        return;
      }

      if (d.evento === "estado_mudou") {
        if (d.estado === "ativa") {
          sincronizarSessoes();
        } else if (d.estado === "desligada" || d.estado === "pausada") {
          setSessoes([]);
        }
      }
    };

    window.addEventListener("atelier:rede", aoEvento);
    return () => {
      ativo = false;
      window.removeEventListener("atelier:rede", aoEvento);
    };
  }, [sincronizarSessoes]);

  // Mede e envia a área protegida da pílula ao servidor; limpa quando não há sessão ativa
  useEffect(() => {
    if (sessoes.length === 0) {
      if (ultimoBoundsRef.current !== null) {
        ultimoBoundsRef.current = null;
        api.redeTelaPilulaBounds({ limpar: true }).catch(() => {});
      }
      return;
    }

    const enviarBounds = () => {
      const el = pilulaRef.current;
      const tela = window.screen as Screen & { availLeft?: number; availTop?: number };
      const sw = tela && tela.width > 0 ? tela.width : window.innerWidth;
      const sh = tela && tela.height > 0 ? tela.height : window.innerHeight;
      if (!el || sw <= 0 || sh <= 0) return;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;

      // Coordenadas normalizadas em relação ao monitor físico (descontando availLeft/availTop em monitores secundários)
      const origemX = Number.isFinite(tela?.availLeft) ? tela.availLeft! : 0;
      const origemY = Number.isFinite(tela?.availTop) ? tela.availTop! : 0;
      const winX = Number.isFinite(window.screenX) ? window.screenX - origemX : 0;
      const winY = Number.isFinite(window.screenY) ? window.screenY - origemY : 0;

      // Margem de 4px para proteger a borda da pílula contra cliques tangenciais
      const margem = 4;
      const x0 = arred4(clamp01((winX + rect.left - margem) / sw));
      const y0 = arred4(clamp01((winY + rect.top - margem) / sh));
      const x1 = arred4(clamp01((winX + rect.right + margem) / sw));
      const y1 = arred4(clamp01((winY + rect.bottom + margem) / sh));
      if (x0 >= x1 || y0 >= y1) return;

      const chave = `${x0},${y0},${x1},${y1}`;
      if (chave === ultimoBoundsRef.current) return;
      ultimoBoundsRef.current = chave;
      api.redeTelaPilulaBounds({ x0, y0, x1, y1 }).catch(() => {
        ultimoBoundsRef.current = null;
      });
    };

    const raf = window.requestAnimationFrame(enviarBounds);
    const obs = typeof ResizeObserver !== "undefined" ? new ResizeObserver(enviarBounds) : null;
    if (pilulaRef.current && obs) obs.observe(pilulaRef.current);
    window.addEventListener("resize", enviarBounds);
    window.addEventListener("focus", enviarBounds);
    document.addEventListener("visibilitychange", enviarBounds);
    // Navegadores/WebViews não disparam evento de movimento da janela; reconfere só enquanto há sessão ativa
    const timerMovimento = window.setInterval(enviarBounds, 500);

    return () => {
      window.cancelAnimationFrame(raf);
      window.clearInterval(timerMovimento);
      obs?.disconnect();
      window.removeEventListener("resize", enviarBounds);
      window.removeEventListener("focus", enviarBounds);
      document.removeEventListener("visibilitychange", enviarBounds);
    };
  }, [sessoes]);

  // Limpa área protegida ao desmontar o app
  useEffect(() => {
    return () => {
      if (ultimoBoundsRef.current !== null) {
        ultimoBoundsRef.current = null;
        api.redeTelaPilulaBounds({ limpar: true }).catch(() => {});
      }
    };
  }, []);

  if (sessoes.length === 0) return null;

  const emControle = sessoes.some((s) => s.modo === "controlar");
  const nomes = (emControle ? sessoes.filter((s) => s.modo === "controlar") : sessoes)
    .map((s) => s.peer_nome)
    .filter((v, i, a) => a.indexOf(v) === i)
    .join(", ");

  const texto = emControle ? `Tela controlada por ${nomes}` : `Tela vista por ${nomes}`;

  const desconectar = async () => {
    setDesconectando(true);
    try {
      await api.redeTelaDesconectar();
      setSessoes([]);
      avisar("Sessão de tela remota desconectada.");
    } catch (e) {
      falhou(e);
    } finally {
      setDesconectando(false);
    }
  };

  return (
    <div
      ref={pilulaRef}
      className={`pilula-tela-remota ${emControle ? "controlar" : "ver"}`}
      role="status"
      aria-live="assertive"
    >
      {emControle ? <MousePointerClick size={15} /> : <Eye size={15} />}
      <span className="pilula-tela-texto" title={texto}>
        {texto}
      </span>
      <button
        type="button"
        className="pilula-tela-desconectar"
        disabled={desconectando}
        onClick={desconectar}
        title="Encerrar imediatamente o acesso remoto à tela deste PC"
      >
        <Power size={12} /> {desconectando ? "Desconectando…" : "Desconectar"}
      </button>
    </div>
  );
}
