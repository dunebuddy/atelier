// Geração de relatórios Markdown compactos e sanitizados para colar em conversas com agentes ou issues.
// Nenhum conteúdo de usuário entra aqui: apenas nomes de etapas, esqueletos de SQL, métricas e recursos.

import { avisar, falhou } from "../../ui";
import {
  agruparAssinaturas,
  analisarRegressao,
  bytesParaMegas,
  calcularDeriva,
  Caso,
  cpuComNucleos,
  deltaTempo,
  Etapa,
  formatarDetalhe,
  Geral,
  grupoDaEtapa,
  MedidaSistema,
  megas,
  nomeDaEtapa,
  nucleosMaquina,
  passoRecursos,
  PontoDeSerie,
  porcento,
  pressaoAcumuladaMs,
  quandoFoi,
  taxaPorHora,
  tempo,
  vezes,
  Volta,
} from "./dados";

export async function copiarTexto(texto: string, mensagem = "Copiado para a área de transferência.") {
  try {
    await navigator.clipboard.writeText(texto);
    avisar(mensagem);
  } catch {
    try {
      const ta = document.createElement("textarea");
      ta.value = texto;
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      document.execCommand("copy");
      ta.remove();
      avisar(mensagem);
    } catch (e) {
      falhou(e);
    }
  }
}

export function gerarDiagnosticoGeral(params: {
  dados: Geral;
  sistema: MedidaSistema | null;
  versaoFiltro: string;
  maquinaFiltro: string;
  sqlitePiores?: Caso[];
  piorCaso?: { caso: Caso; volta: Volta | null } | null;
}): string {
  const { dados, sistema, versaoFiltro, maquinaFiltro, sqlitePiores, piorCaso } = params;
  const versaoAtual = typeof __VERSAO__ !== "undefined" ? __VERSAO__ : "desconhecida";
  const maqExibida = maquinaFiltro || dados.esta_maquina || (dados.maquinas.length === 1 ? dados.maquinas[0] : "todas");
  const mesmaMaquina = !maquinaFiltro || maquinaFiltro === dados.esta_maquina;
  const passo = passoRecursos(dados.de, dados.ate);
  const deriva = calcularDeriva(dados.recursos, passo);

  const linhas: string[] = [];
  linhas.push(`## Diagnóstico de Desempenho — atelier`);
  linhas.push(
    `- **Versão:** ${versaoFiltro || `${versaoAtual} (todas no filtro)`} · **Computador:** ${maqExibida}${mesmaMaquina ? ` (${nucleosMaquina()} núcleos)` : ""}`,
  );
  linhas.push(
    `- **Janela:** ${quandoFoi(dados.de, "diaHora")} → ${quandoFoi(dados.ate, "diaHora")} · **Coleta:** ${dados.ativa ? "ativa" : "desligada"} (${dados.dias_gravados}d, ${bytesParaMegas(dados.bytes)}${dados.perdidos > 0 ? `, ${dados.perdidos} perdidos` : ""})`,
  );

  // Raio-X Agora
  if (sistema) {
    const sessoes = Object.values(sistema.sessoes);
    const ramSessoes = sessoes.reduce((s, x) => s + x.ram, 0);
    const livre = sistema.ram_livre ?? Math.max(0, sistema.ram_maquina - sistema.ram);
    const pctLivre = sistema.ram_maquina > 0 ? Math.round((livre / sistema.ram_maquina) * 100) : 0;
    linhas.push(
      `- **Agora:** Núcleo ${bytesParaMegas(sistema.nucleo)} · Interface ${bytesParaMegas(sistema.interface)} · Agentes/terminais ${bytesParaMegas(ramSessoes)} (${sessoes.length}) · Livre ${bytesParaMegas(livre)} (${pctLivre}%) · CPU ${cpuComNucleos(sistema.cpu, true)}`,
    );
  }

  // Picos e deriva de recursos no período
  const picosMem = dados.recursos.map((p) => p.memoria_pico).filter((v): v is number => v != null);
  const picosMemTot = dados.recursos.map((p) => p.memoria_total_pico).filter((v): v is number => v != null);
  const picosCpu = dados.recursos.map((p) => p.cpu_pico).filter((v): v is number => v != null);
  if (picosMem.length || picosCpu.length) {
    const partes: string[] = [];
    if (picosMem.length) {
      partes.push(
        `RAM pico atelier ${megas(Math.max(...picosMem))}${picosMemTot.length ? ` (total ${megas(Math.max(...picosMemTot))})` : ""}`,
      );
    }
    if (picosCpu.length) {
      partes.push(`CPU pico atelier ${cpuComNucleos(Math.max(...picosCpu), mesmaMaquina)}`);
    }
    if (deriva.status === "subindo") {
      partes.push(`deriva RAM +${deriva.mbPorHora.toFixed(1)} MB/h (~+${Math.round(deriva.deltaMb)} MB em ${deriva.horas.toFixed(1)} h, estimativa)`);
    } else if (deriva.status === "estavel") {
      partes.push(`RAM estável`);
    }
    linhas.push(`- **Recursos no período:** ${partes.join(" · ")}`);
  }

  // Regressões reais (n >= 20)
  const regressoes = dados.etapas
    .map((e) => ({ e, a: analisarRegressao(e) }))
    .filter((x) => x.a.regressao)
    .sort((a, b) => b.a.impactoMs - a.a.impactoMs);

  linhas.push("");
  if (regressoes.length > 0) {
    linhas.push(`### Regressões reais (n ≥ 20, variação ≥ 20%)`);
    for (const { e, a } of regressoes.slice(0, 5)) {
      const pctM = a.pctMediana != null ? `${a.pctMediana >= 0 ? "+" : ""}${Math.round(a.pctMediana * 100)}%` : "";
      const pctP = a.pctP95 != null ? `${a.pctP95 >= 0 ? "+" : ""}${Math.round(a.pctP95 * 100)}%` : "";
      linhas.push(
        `- \`${e.etapa}\` (${nomeDaEtapa(e.etapa)}): med ${tempo(e.antes!.mediana)} → ${tempo(e.mediana)} (${deltaTempo(a.deltaMedianaMs!)}, ${pctM}) · p95 ${tempo(e.antes!.p95)} → ${tempo(e.p95)} (${pctP}) · n=${vezes(e.antes!.contagem)}→${vezes(e.contagem)}`,
      );
    }
  } else {
    const comparadas = dados.etapas.filter((e) => analisarRegressao(e).comparavel).length;
    linhas.push(
      `### Regressões: nenhuma detectada (${comparadas > 0 ? `${comparadas} ações com n ≥ 20 comparadas` : "amostras insuficientes com n ≥ 20"})`,
    );
  }

  // Top gargalos de Interface
  const ui = dados.etapas
    .filter((e) => grupoDaEtapa(e.etapa) === "app")
    .sort((a, b) => b.p95 - a.p95)
    .slice(0, 6);
  if (ui.length > 0) {
    linhas.push("");
    linhas.push(`### Interface & Ditado`);
    for (const e of ui) {
      linhas.push(`- ${nomeDaEtapa(e.etapa)} (\`${e.etapa}\`): med ${tempo(e.mediana)} · p95 ${tempo(e.p95)} · pior ${tempo(e.pior)} · ${vezes(e.contagem)}×`);
    }
  }

  // SQLite lenta
  const sql = dados.etapas.find((e) => e.etapa === "sqlite.lenta");
  if (sql && sql.contagem > 0) {
    linhas.push("");
    linhas.push(
      `### Banco de dados (\`sqlite.lenta\`, consultas ≥ 50 ms): ${vezes(sql.contagem)}× (${taxaPorHora(sql.contagem, dados.de, dados.ate)}) · med ${tempo(sql.mediana)} · p95 ${tempo(sql.p95)} · pior ${tempo(sql.pior)}`,
    );
    if (sqlitePiores && sqlitePiores.length > 0) {
      for (const s of agruparAssinaturas("sqlite.lenta", sqlitePiores).slice(0, 4)) {
        linhas.push(`  - \`${s.rotulo}\` — ${s.contagem}× · até ${tempo(s.piorMs)}`);
      }
    }
  }

  // Top rotas por pressão acumulada
  const rotas = dados.etapas
    .filter((e) => e.etapa.startsWith("api "))
    .sort((a, b) => pressaoAcumuladaMs(b) - pressaoAcumuladaMs(a))
    .slice(0, 5);
  if (rotas.length > 0) {
    linhas.push("");
    linhas.push(`### Rotas da API (top por pressão acumulada = vezes × mediana)`);
    for (const e of rotas) {
      linhas.push(
        `- \`${e.etapa.slice(4)}\`: ${tempo(pressaoAcumuladaMs(e))} acum. (${vezes(e.contagem)}×, ${taxaPorHora(e.contagem, dados.de, dados.ate)}) · med ${tempo(e.mediana)} · p95 ${tempo(e.p95)}`,
      );
    }
  }

  // Agentes (informativo)
  const agentes = dados.etapas.filter((e) => grupoDaEtapa(e.etapa) === "agente");
  if (agentes.length > 0) {
    linhas.push("");
    linhas.push(`### Agentes`);
    for (const e of agentes) {
      linhas.push(`- ${nomeDaEtapa(e.etapa)} (\`${e.etapa}\`): med ${tempo(e.mediana)} · p95 ${tempo(e.p95)} · pior ${tempo(e.pior)} · ${vezes(e.contagem)}×`);
    }
  }

  // Pior caso opcional com EmVolta
  if (piorCaso) {
    const { caso, volta } = piorCaso;
    linhas.push("");
    linhas.push(`### Pior caso destacado`);
    linhas.push(
      `- \`${caso.etapa}\` em ${quandoFoi(caso.quando)}: **${tempo(caso.duracao_ms)}** (v${caso.versao}, ${caso.maquina})${caso.detalhe ? ` · \`${caso.detalhe}\`` : ""}`,
    );
    if (volta && volta.junto.length > 0) {
      const outros = volta.junto
        .filter((j) => !(j.quando === caso.quando && j.etapa === caso.etapa && j.duracao_ms === caso.duracao_ms) && j.maquina === caso.maquina)
        .slice(0, 4);
      if (outros.length) {
        linhas.push(`  - Na mesma janela (±1 s): ${outros.map((j) => `\`${j.etapa}\` (${tempo(j.duracao_ms)})`).join(", ")}`);
      }
    }
  }

  return linhas.join("\n");
}

export function gerarDiagnosticoEtapa(params: {
  etapa: string;
  resumo?: Etapa | null;
  serie: PontoDeSerie[];
  piores: Caso[];
  de: number;
  ate: number;
  versao?: string;
  maquina?: string;
}): string {
  const { etapa, resumo, serie, piores, de, ate, versao, maquina } = params;
  const linhas: string[] = [];
  linhas.push(`## Etapa: ${nomeDaEtapa(etapa)} (\`${etapa}\`)`);
  linhas.push(
    `- **Janela:** ${quandoFoi(de, "diaHora")} → ${quandoFoi(ate, "diaHora")}${versao ? ` · **Versão:** ${versao}` : ""}${maquina ? ` · **Computador:** ${maquina}` : ""}`,
  );
  if (resumo) {
    linhas.push(
      `- **Resumo:** med ${tempo(resumo.mediana)} · p95 ${tempo(resumo.p95)} · pior ${tempo(resumo.pior)} · ${vezes(resumo.contagem)}×`,
    );
    if (resumo.antes) {
      linhas.push(
        `- **Anterior:** med ${tempo(resumo.antes.mediana)} · p95 ${tempo(resumo.antes.p95)} · ${vezes(resumo.antes.contagem)}×`,
      );
    }
  }
  const assinaturas = agruparAssinaturas(etapa, piores);
  if (assinaturas.length > 0) {
    linhas.push("");
    linhas.push(`### Assinaturas nos ${piores.length} piores casos`);
    for (const s of assinaturas.slice(0, 6)) {
      linhas.push(`- \`${s.rotulo}\` — ${s.contagem}× · até ${tempo(s.piorMs)}`);
    }
  }
  if (piores.length > 0) {
    linhas.push("");
    linhas.push(`### Top 5 piores casos`);
    for (const c of piores.slice(0, 5)) {
      const det = c.detalhe ? ` · \`${etapa === "sqlite.lenta" ? c.detalhe : formatarDetalhe(etapa, c.detalhe)}\`` : "";
      linhas.push(`- ${quandoFoi(c.quando)} · **${tempo(c.duracao_ms)}** (v${c.versao}, ${c.maquina})${det}`);
    }
  }
  if (serie.length > 0) {
    const picoBucket = [...serie].sort((a, b) => b.p95 - a.p95)[0];
    linhas.push("");
    linhas.push(
      `- **Pior intervalo na série:** ${quandoFoi(picoBucket.t, "diaHora")} (med ${tempo(picoBucket.mediana)}, p95 ${tempo(picoBucket.p95)}, n=${vezes(picoBucket.contagem)})`,
    );
  }
  return linhas.join("\n");
}

export function gerarDiagnosticoCaso(caso: Caso, volta: Volta | null): string {
  const linhas: string[] = [];
  linhas.push(`## Caso: ${nomeDaEtapa(caso.etapa)} (\`${caso.etapa}\`)`);
  linhas.push(`- **Quando:** ${quandoFoi(caso.quando)} · **Duração:** ${tempo(caso.duracao_ms)}`);
  linhas.push(`- **Origem:** v${caso.versao} · ${caso.maquina}`);
  if (caso.detalhe) {
    linhas.push(`- **Detalhe:** \`${caso.detalhe}\``);
  }
  if (volta) {
    const r = volta.recursos;
    if (r.memoria != null || r.cpu != null) {
      const p: string[] = [];
      if (r.memoria != null) p.push(`RAM atelier ${megas(r.memoria)}${r.memoria_total != null ? ` (total ${megas(r.memoria_total)})` : ""}`);
      if (r.cpu != null) p.push(`CPU atelier ${porcento(r.cpu)}${r.cpu_total != null ? ` (total ${porcento(r.cpu_total)})` : ""}`);
      linhas.push(`- **Recursos próximos:** ${p.join(" · ")}`);
    }
    const junto = volta.junto.filter(
      (j) =>
        !(j.quando === caso.quando && j.etapa === caso.etapa && j.duracao_ms === caso.duracao_ms) &&
        j.maquina === caso.maquina,
    );
    if (junto.length > 0) {
      linhas.push("");
      linhas.push(`### Atividade na mesma janela (±1 s)`);
      for (const j of junto.slice(0, 12)) {
        const dt = j.quando - caso.quando;
        const offset = `${dt >= 0 ? "+" : "−"}${tempo(Math.abs(dt))}`;
        linhas.push(`- ${offset} · \`${j.etapa}\` (${tempo(j.duracao_ms)})${j.detalhe ? ` · \`${j.detalhe}\`` : ""}`);
      }
    }
  }
  return linhas.join("\n");
}
