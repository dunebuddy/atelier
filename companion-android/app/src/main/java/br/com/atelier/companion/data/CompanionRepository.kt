package br.com.atelier.companion.data

import br.com.atelier.companion.model.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

private val SEM_CARGA = MutableStateFlow(false)
private val SEM_FILA = MutableStateFlow<List<ItemFila>>(emptyList())
private val SEM_PARES = MutableStateFlow<List<ParRede>>(emptyList())
private val SEM_DETALHES = MutableStateFlow<List<EscopoDetalhe>>(emptyList())
private val SEM_WORKSPACES = MutableStateFlow<List<String>>(emptyList())
private val SEM_ATIVO = MutableStateFlow<String?>(null)
private val SEM_MESAS = MutableStateFlow<List<MesaResumo>>(emptyList())
private val SEM_DOCUMENTOS = MutableStateFlow<Map<String, DocumentoDetalhe>>(emptyMap())
private val SEM_PEDIDOS = MutableStateFlow<Map<String, String>>(emptyMap())
private val SEM_CAPACIDADES = MutableStateFlow<List<String>?>(null)
private val SEM_TERMINAIS = MutableStateFlow<List<TerminalResumo>>(emptyList())
private val SEM_SAIDA = MutableStateFlow("")
private val SEM_CONTADOR = MutableStateFlow(0L)
private val SESSAO_PRONTA = MutableStateFlow(true)

interface CompanionRepository {
    val tema: StateFlow<Tema>

    /** Tema nativo ativo no desktop (`tema_ativo`), quando conhecido; vale para [Tema.DESKTOP]. */
    val temaDesktop: StateFlow<Tema?>
    val conexao: StateFlow<EstadoConexao?>
    val conversas: StateFlow<List<ConversaResumo>>
    val eventos: StateFlow<List<EventoConversa>>
    val emResposta: StateFlow<String?>
    val pergunta: StateFlow<CartaoPergunta>
    val permissao: StateFlow<CartaoPermissao>
    val pendencias: StateFlow<List<PendenciaAtencao>>
    val alterados: StateFlow<List<ArquivoAlterado>>
    val transferencia: StateFlow<TransferenciaP0?>
    val plano: StateFlow<List<PlanoItem>>
    val tarefas: StateFlow<List<TarefaOrquestrador>>
    val canais: StateFlow<List<CanalSwarm>>
    val mensagens: StateFlow<List<MensagemSwarm>>

    /** Computadores `Par` da Rede Pessoal vistos por este celular (Multi-PC); o atual traz `atual = true`. */
    val paresRede: StateFlow<List<ParRede>>
        get() = SEM_PARES

    /** Ids dos Workspaces que o PC liberou a este celular; muda ao vivo, sem reconectar. */
    val workspacesAutorizados: StateFlow<List<String>>
        get() = SEM_WORKSPACES

    val escoposDetalhe: StateFlow<List<EscopoDetalhe>>
        get() = SEM_DETALHES

    /** Workspace em exibição; `null` enquanto nenhum foi liberado ("Aguardando Workspaces"). */
    val workspaceAtivo: StateFlow<String?>
        get() = SEM_ATIVO

    /** `true` quando o PC restringiu este celular a somente leitura. */
    val somenteLeitura: StateFlow<Boolean>
        get() = SEM_CARGA

    /** Mensagens enviadas com o agente já trabalhando, aguardando a vez ("Na fila"). */
    val fila: StateFlow<List<ItemFila>>
        get() = SEM_FILA

    /** `true` enquanto a lista inicial de conversas ainda está a caminho (tela vazia ≠ workspace vazio). */
    val carregandoConversas: StateFlow<Boolean>
        get() = SEM_CARGA

    /** `true` quando há mensagens anteriores às já carregadas na conversa aberta (lazy ao rolar para cima). */
    val temMaisAnteriores: StateFlow<Boolean>
        get() = SEM_CARGA

    /** `true` enquanto uma página de mensagens anteriores está a caminho. */
    val carregandoAnteriores: StateFlow<Boolean>
        get() = SEM_CARGA

    /** `true` quando a última página anterior falhou: pausa o disparo automático por scroll (o botão manual segue). */
    val erroAnteriores: StateFlow<Boolean>
        get() = SEM_CARGA

    /** Bancadas (documentos/mesas) do Workspace ativo. */
    val mesas: StateFlow<List<MesaResumo>>
        get() = SEM_MESAS

    /** Chave da Bancada selecionada (`"geral"`, `"item:42"`, …). */
    val mesaAtiva: StateFlow<String?>
        get() = SEM_ATIVO

    /** Ausente antes do hello ou quando o PC não informou a lista. */
    val capacidades: StateFlow<List<String>?>
        get() = SEM_CAPACIDADES

    val documentos: StateFlow<Map<String, DocumentoDetalhe>>
        get() = SEM_DOCUMENTOS

    /** Código para UUID da leitura em andamento neste Workspace. */
    val pedidosDocumento: StateFlow<Map<String, String>>
        get() = SEM_PEDIDOS

    /** Terminais PTY abertos na Bancada atual (ou no Workspace). */
    val terminais: StateFlow<List<TerminalResumo>>
        get() = SEM_TERMINAIS

    /** Id do terminal atualmente selecionado/assinado. */
    val terminalAtivo: StateFlow<String?>
        get() = SEM_ATIVO

    /** Saída acumulada (limpa de ANSI) do terminal assinado. */
    val saidaTerminal: StateFlow<String>
        get() = SEM_SAIDA

    /** `true` quando a sessão PTY do terminal assinado encerrou no PC. */
    val terminalEncerrado: StateFlow<Boolean>
        get() = SEM_CARGA

    /** Mensagem curta do último erro RPC/transporte para aviso na UI (`null` se nenhum). */
    val erroRecente: StateFlow<String?>
        get() = SEM_ATIVO

    /** Incrementa ao voltar ao primeiro plano para recarregar o documento aberto em cache. */
    val gatilhoRefreshDocumento: StateFlow<Long>
        get() = SEM_CONTADOR

    /**
     * Troca o Workspace ativo: limpa fio, fila e plano do anterior e carrega conversas e Swarm do novo.
     * Ignora ids que o PC não liberou a este celular.
     */
    suspend fun selecionarWorkspace(workspaceId: String) {}

    /** Multi-PC: reconecta no computador [deviceId] da Rede Pessoal (o atual segue valendo se ele não responde). */
    suspend fun conectarNoPc(deviceId: String) {}

    suspend fun parearDemo()

    suspend fun reconectar()

    suspend fun mudarTema(tema: Tema)

    suspend fun responderPergunta(evento: Long, valor: String)

    suspend fun responderPergunta(cartao: CartaoPergunta, valor: String) =
        responderPergunta(cartao.evento, valor)

    /** [assinatura] é a `assinatura_permissao_v2` (ECDSA P-256 DER) quando houve biometria real. */
    suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray? = null)

    suspend fun recusarPermissao(cartao: CartaoPermissao)

    /** Indica que o par concluiu o hello no canal atualmente aberto. */
    val helloConfirmado: StateFlow<Boolean>
        get() = SESSAO_PRONTA

    val suportaUploadAnexo: StateFlow<Boolean>
    val progressoUploadAnexo: StateFlow<ProgressoUploadAnexo?>

    /** `true` quando o par conectado anunciou `"companion_ditado_nativo"` em `capacidades`. */
    val suportaDitadoNativoPc: StateFlow<Boolean>
        get() = SEM_CARGA

    /** `true` quando o par conectado anunciou `"conversa_arquivo_midia"` em `capacidades`. */
    val suportaArquivoMidia: StateFlow<Boolean>
        get() = SEM_CARGA

    suspend fun iniciarDitadoPc(idioma: String = "pt"): Result<SessaoDitadoPc> =
        Result.failure(ErroDitadoPc("ditado_indisponivel", "Ditado nativo do PC indisponível."))

    suspend fun enviarAudioDitadoPc(
        sessaoId: String,
        seq: Long,
        pcm16: ByteArray,
    ): Result<String> =
        Result.failure(ErroDitadoPc("ditado_indisponivel", "Ditado nativo do PC indisponível."))

    suspend fun finalizarDitadoPc(sessaoId: String): Result<String> =
        Result.failure(ErroDitadoPc("ditado_indisponivel", "Ditado nativo do PC indisponível."))

    /** Melhor esforço: cancela a sessão de ditado no PC sem lançar erro para a UI. */
    suspend fun cancelarDitadoPc(sessaoId: String) {}

    fun cancelarUploadAnexos(conversa: String) {}

    suspend fun enviarMensagem(
        conversa: String,
        texto: String,
        anexos: List<AnexoRascunho> = emptyList(),
    )

    suspend fun pararTurno(conversa: String)

    /** Tira a mensagem [id] da fila de [conversa] (Cancelar / Editar). */
    suspend fun tirarDaFila(conversa: String, id: Long) {}

    /** Reenvia um item da fila que falhou anteriormente (`falhou == true`). */
    suspend fun reenviarItemFalho(conversa: String, id: Long) {}

    /** Dispensa o banner de erro recente exibido na tela. */
    fun dispensarErroRecente() {}

    /** Sincroniza bancadas, conversas, conversa ativa, plano e documento ao voltar ao primeiro plano. */
    suspend fun sincronizarAoVoltarAoPrimeiroPlano() {}

    /** Polling silencioso em primeiro plano (sem indicador bloqueante de carregamento). */
    suspend fun atualizarListasEmSegundoPlano() {}

    suspend fun listarPasta(caminho: String): List<EntradaPastaTrabalho>

    suspend fun abrirArquivo(caminho: String): EntradaPastaTrabalho?

    suspend fun abrirArquivo(
        caminho: String,
        origem: String = ORIGEM_PASTA_TRABALHO,
        caminhoCitado: String? = null,
        abaId: String? = null,
        documentoCodigo: String? = null,
        permitirFallbackP0: Boolean = true,
        aoProgredir: ((Float) -> Unit)? = null,
    ): EntradaPastaTrabalho? = abrirArquivo(caminho)

    suspend fun abrirDiff(caminho: String): DiffUnificado?

    suspend fun baixar(caminho: String)

    suspend fun cancelarTransferencia()

    /**
     * A conversa passou a ser a exibida: assina o streaming ao vivo e carrega plano e tarefas.
     * Na prévia os dados já estão em memória, então não faz nada.
     */
    suspend fun abrirConversa(conversa: String) {}

    /** Pede a página de mensagens anteriores às já carregadas de [conversa] e a funde no fio. */
    suspend fun carregarAnteriores(conversa: String) {}

    /** Recarrega a lista de conversas do workspace (botão "Atualizar" do estado vazio). */
    suspend fun recarregarConversas() {}

    /** Carrega os canais do Swarm (gaveta e tela do Swarm). */
    suspend fun atualizarSwarm() {}

    /** Carrega as mensagens do [canal] ao abri-lo. */
    suspend fun abrirCanalSwarm(canal: String) {}

    suspend fun marcarLido(canal: String)

    suspend fun responderAjudaSwarm(canal: String, texto: String)

    suspend fun atualizarMesas() {}

    suspend fun selecionarMesa(mesaChave: String) {}

    suspend fun listarDocumentos(
        busca: String? = null,
        visaoId: String? = null,
        somenteFavoritos: Boolean = false,
        deslocamento: Int = 0,
    ): CatalogoDocumentos? = null

    suspend fun listarHistorico(busca: String? = null, deslocamento: Int = 0): PaginaConversas? = null

    suspend fun abrirDocumentoComoAba(mesaChave: String, documento: DocumentoResumo) {}

    suspend fun carregarDocumento(codigo: String) {}

    suspend fun atualizarTerminais(mesaChave: String? = null) {}

    suspend fun abrirTerminal(mesaChave: String, cols: Int = 80, rows: Int = 24) {}

    suspend fun assinarTerminal(terminalId: String) {}

    suspend fun desassinarTerminal() {}

    suspend fun escreverTerminal(dados: ByteArray) {}

    suspend fun redimensionarTerminal(cols: Int, rows: Int) {}

    suspend fun fecharTerminal(terminalId: String) {}
}


/** Sem lista anunciada, mantemos a negociação por RPC dos PCs anteriores. */
internal fun List<String>?.suportaMesas(): Boolean =
    this == null || "mesas_v2" in this || "mesas_listar" in this
