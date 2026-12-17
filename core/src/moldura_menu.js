// O botão direito dentro de uma moldura (Markdown, texto, Word, HTML): a moldura não alcança o app, então ela barra o
// menu do navegador, conta o que há no ponto clicado e o app mostra o menu dele por cima. Recortar, colar e selecionar
// numa caixa de texto daqui de dentro (ex.: a de comentar) voltam como pedido, para a moldura fazer.
//   → { atelier: "menu", x, y, selecao, link, imagem, campo }   botão direito
//   → { atelier: "menu-fechar" }                                clicou aqui dentro: fecha o menu do app
//   ← { atelier: "menu-acao", acao: "focar" | "recortar" | "selecionar" | "inserir", texto }
(function () {
  if (window.__atelierMenu) return;
  window.__atelierMenu = 1;
  var P = window.parent;
  var campo = null;
  var TEXTO = /^(text|search|url|tel|password|email|number)$/;

  function campoDe(t) {
    for (; t && t.nodeType === 1; t = t.parentElement) {
      if (t.tagName === "TEXTAREA" || (t.tagName === "INPUT" && TEXTO.test(t.type))) return t.disabled ? null : t;
      if (t.isContentEditable && !(t.parentElement && t.parentElement.isContentEditable)) return t;
    }
    return null;
  }

  function selecionado(t, c, x, y) {
    if (c && typeof c.selectionStart === "number") return c.type === "password" ? "" : c.value.slice(c.selectionStart, c.selectionEnd);
    // selecionar um trecho aqui abre a caixinha de comentar, que troca a seleção por este grifo: vale o grifo
    if (!c && t.closest("mark.atelier-c.pendente")) {
      return Array.prototype.map.call(document.querySelectorAll("mark.atelier-c.pendente"), function (m) { return m.textContent; }).join("");
    }
    var s = window.getSelection();
    if (!s || s.isCollapsed) return "";
    if (c) return s.toString();
    // fora de caixa de texto, só se o clique caiu em cima da seleção
    for (var i = 0; i < s.rangeCount; i++) {
      var rs = s.getRangeAt(i).getClientRects();
      for (var k = 0; k < rs.length; k++) {
        var r = rs[k];
        if (x >= r.left - 2 && x <= r.right + 2 && y >= r.top - 2 && y <= r.bottom + 2) return s.toString();
      }
    }
    return "";
  }

  // na janela (e não no document): quem tem menu próprio na página já chamou preventDefault antes
  window.addEventListener("contextmenu", function (e) {
    if (e.defaultPrevented) return;
    e.preventDefault();
    var t = e.target && e.target.nodeType === 1 ? e.target : e.target && e.target.parentElement;
    if (!t) return;
    campo = campoDe(t);
    var a = t.closest("a[href]");
    var bruto = a && a.getAttribute("href");
    var img = t.closest("img");
    P.postMessage({
      atelier: "menu", x: e.clientX, y: e.clientY,
      selecao: selecionado(t, campo, e.clientX, e.clientY),
      link: bruto && bruto.charAt(0) !== "#" ? { bruto: bruto, inteiro: a.href } : null,
      imagem: img && img.src && img.width >= 40 && img.height >= 40 ? img.src : null,
      campo: campo ? { leitura: !!campo.readOnly, senha: campo.type === "password" } : null,
    }, "*");
  });

  window.addEventListener("mousedown", function (e) { if (e.button !== 2) P.postMessage({ atelier: "menu-fechar" }, "*"); }, true);

  window.addEventListener("message", function (ev) {
    var d = ev.data;
    if (ev.source !== P || !d || d.atelier !== "menu-acao" || !campo) return;
    window.focus();
    campo.focus();
    if (d.acao === "recortar") document.execCommand("delete");
    else if (d.acao === "selecionar") { if (campo.select) campo.select(); else document.execCommand("selectAll"); }
    else if (d.acao === "inserir") document.execCommand("insertText", false, d.texto);
  });
})();
