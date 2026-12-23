package br.com.atelier.companion.data

import br.com.atelier.companion.model.*

internal class PastaTrabalhoDemo(imagem: List<Byte>?) {
    private val inicio =
        listOf(
            " WITH custos AS (",
            "-  SELECT dia, total",
            "-  FROM lancamentos",
            "-  WHERE pago",
            "+  SELECT",
            "+    dia,",
            "+    equipe,",
            "+    categoria,",
            "+    SUM(valor) AS total",
            "+  FROM lancamentos",
            "+  WHERE pago IS TRUE",
            "+    AND estorno IS FALSE",
            "+  GROUP BY dia, equipe, categoria",
            " )",
        )
    private val intervalo =
        listOf(
            "-- Valores líquidos em reais",
            "-- Período definido no painel",
            "-- Uma linha por equipe e mês",
            "-- Inclui apenas meses com despesa",
        )
    private val fim =
        listOf(
            "-SELECT dia, total",
            "-FROM custos",
            "-ORDER BY dia;",
            "+SELECT",
            "+  date_trunc('month', dia) AS mes,",
            "+  equipe,",
            "+  SUM(total) AS despesa,",
            "+  COUNT(DISTINCT categoria) AS categorias",
            "+FROM custos",
            "+GROUP BY mes, equipe",
            "+HAVING SUM(total) > 0",
            "+ORDER BY mes DESC, despesa DESC;",
        )
    private val sql = "artefatos/custos.sql"
    val diff = DiffUnificado(sql, listOf(TrechoDiff(1, 1, inicio), TrechoDiff(10, 16, fim)))
    val alterados = listOf(ArquivoAlterado(sql, 18, 6, "14:32"))
    private val relatorio =
        """
        # Custos de novembro
        Os gastos caíram 12% em relação a outubro. A maior economia veio do processamento em lote.

        ## Onde economizamos
        - Processamento · R$ 1.820
        - Armazenamento · R$ 740
        - Rede · R$ 310

        ## Como conferir
        A consulta considera apenas despesas pagas e desconta os estornos.
        ```sql
        SELECT SUM(valor)
        FROM lancamentos
        WHERE pago AND NOT estorno;
        ```
    """
            .trimIndent()

    private fun atuais(linhas: List<String>) =
        linhas.filterNot { it.startsWith("-") }.map { it.drop(1) }

    private val entradas =
        listOf(
            EntradaPastaTrabalho("artefatos", pasta = true),
            EntradaPastaTrabalho("insumos", pasta = true),
            EntradaPastaTrabalho("rascunho", pasta = true),
            EntradaPastaTrabalho(
                sql,
                tamanho = "1 KB",
                conteudo = (atuais(inicio) + intervalo + atuais(fim)).joinToString("\n"),
            ),
            EntradaPastaTrabalho("relatorio.md", tamanho = "1 KB", conteudo = relatorio),
            EntradaPastaTrabalho("relatorio.pdf", tamanho = "38 MB"),
            EntradaPastaTrabalho(
                "insumos/novembro.csv",
                tamanho = "1 KB",
                conteudo = "equipe,valor\nDados,3480\nProduto,2860",
            ),
            EntradaPastaTrabalho(
                "rascunho/notas.txt",
                tamanho = "1 KB",
                conteudo = "Conferir a competência dos estornos antes de publicar.",
            ),
            EntradaPastaTrabalho("artefatos/despesas.png", tamanho = "Imagem", imagem = imagem),
        )

    // Apenas chaves exatas da pasta de trabalho. Nenhum caminho recebido chega ao disco.
    fun listar(pasta: String): List<EntradaPastaTrabalho> {
        if (pasta.isNotEmpty() && entradas.none { it.pasta && it.caminho == pasta })
            return emptyList()
        return entradas.filter { it.caminho.substringBeforeLast('/', "") == pasta }
    }

    fun abrir(caminho: String) = entradas.find { !it.pasta && it.caminho == caminho }
}
