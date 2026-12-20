package br.com.atelier.companion.data

import br.com.atelier.companion.model.*
import kotlinx.coroutines.flow.StateFlow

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

    suspend fun parearDemo()

    suspend fun reconectar()

    suspend fun mudarTema(tema: Tema)

    suspend fun responderPergunta(evento: Long, valor: String)

    /** [assinatura] é a `assinatura_permissao_v2` (ECDSA P-256 DER) quando houve biometria real. */
    suspend fun aprovarPermissao(cartao: CartaoPermissao, assinatura: ByteArray? = null)

    suspend fun recusarPermissao(cartao: CartaoPermissao)

    suspend fun enviarMensagem(conversa: String, texto: String)

    suspend fun pararTurno(conversa: String)

    suspend fun listarPasta(caminho: String): List<EntradaWorkspace>

    suspend fun abrirArquivo(caminho: String): EntradaWorkspace?

    suspend fun abrirDiff(caminho: String): DiffUnificado?

    suspend fun baixar(caminho: String)

    suspend fun cancelarTransferencia()

    suspend fun marcarLido(canal: String)

    suspend fun responderAjudaSwarm(canal: String, texto: String)
}
