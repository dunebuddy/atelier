package br.com.atelier.companion.data

import br.com.atelier.companion.model.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

private val SEM_CARGA = MutableStateFlow(false)
private val SEM_FILA = MutableStateFlow<List<ItemFila>>(emptyList())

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

    suspend fun parearDemo()

    suspend fun reconectar()

    suspend fun mudarTema(tema: Tema)

    suspend fun responderPergunta(evento: Long, valor: String)

    /** [assinatura] é a `assinatura_permissao_v2` (ECDSA P-256 DER) quando houve biometria real. */
    suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray? = null)

    suspend fun recusarPermissao(cartao: CartaoPermissao)

    suspend fun enviarMensagem(conversa: String, texto: String)

    suspend fun pararTurno(conversa: String)

    /** Tira a mensagem [id] da fila de [conversa] (Cancelar / Editar). */
    suspend fun tirarDaFila(conversa: String, id: Long) {}

    suspend fun listarPasta(caminho: String): List<EntradaPastaTrabalho>

    suspend fun abrirArquivo(caminho: String): EntradaPastaTrabalho?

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
}
