package com.thuongtin.gemvoice.link

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okio.ByteString

/** The link to the paired Mac. */
sealed interface Connection {
    data object Connecting : Connection
    data class Online(val mac: String, val mode: String) : Connection

    /** Not reachable right now; retried with a growing pause. `certificate` means a different machine answered. */
    data class Offline(val certificate: Boolean) : Connection

    /** The Mac refused the token: it forgot this phone. Pair again. */
    data object Unauthorized : Connection
}

/**
 * Keeps one authenticated WebSocket to the Mac while the app is in front: tries the
 * Mac's addresses in order, reconnects with backoff, pings every 15 s and drops a link
 * that stopped answering.
 */
class LinkClient(private val pairing: Pairing, private val prefer: (Endpoint) -> Unit) {
    private val _connection = MutableStateFlow<Connection>(Connection.Connecting)
    val connection: StateFlow<Connection> = _connection
    private val _messages = MutableSharedFlow<ServerMessage>(extraBufferCapacity = 64)
    val messages: SharedFlow<ServerMessage> = _messages

    @Volatile private var socket: Socket? = null
    private var job: Job? = null
    private var endpoints = pairing.endpoints
    private val client = PinnedTrust.client(pairing.fingerprint)

    fun start(scope: CoroutineScope) {
        if (job?.isActive == true) return
        job = scope.launch { run() }
    }

    fun stop() {
        job?.cancel()
        job = null
        socket?.close()
        socket = null
        if (_connection.value != Connection.Unauthorized) _connection.value = Connection.Offline(false)
    }

    fun send(text: String): Boolean = socket?.send(text) == true

    /** Sends audio unless the link already holds more than [MAX_QUEUED] unsent bytes. */
    fun send(audio: ByteString): Boolean {
        val current = socket ?: return false
        return current.queued() < MAX_QUEUED && current.send(audio)
    }

    private suspend fun CoroutineScope.run() {
        var pause = 1_000L
        while (isActive) {
            _connection.value = Connection.Connecting
            var certificate = false
            for (endpoint in endpoints) {
                when (val end = session(endpoint)) {
                    Ended.Refused -> {
                        _connection.value = Connection.Unauthorized
                        return
                    }
                    Ended.Served -> {
                        pause = 1_000L
                        break
                    }
                    is Ended.Unreachable -> certificate = certificate || end.certificate
                }
            }
            if (_connection.value is Connection.Connecting) _connection.value = Connection.Offline(certificate)
            delay(pause)
            pause = (pause * 2).coerceAtMost(MAX_PAUSE_MS)
        }
    }

    private sealed interface Ended {
        data object Served : Ended
        data object Refused : Ended
        data class Unreachable(val certificate: Boolean) : Ended
    }

    private suspend fun CoroutineScope.session(endpoint: Endpoint): Ended {
        val current = Socket(client, endpoint, Protocol.LINK_PATH, pairing.token)
        socket = current
        var opened = false
        var heard = System.nanoTime()
        val pinger = launch {
            while (isActive) {
                delay(PING_MS)
                if (System.nanoTime() - heard > DEAD_NS) current.close() else current.send(Protocol.PING)
            }
        }
        try {
            while (isActive) {
                val event = (if (opened) current.events.receive() else withTimeoutOrNull(OPEN_MS) { current.events.receive() })
                    ?: return Ended.Unreachable(false)
                when (event) {
                    SocketEvent.Open -> {
                        opened = true
                        heard = System.nanoTime()
                        endpoints = endpoints.preferring(endpoint)
                        prefer(endpoint)
                    }
                    is SocketEvent.Text -> {
                        heard = System.nanoTime()
                        val message = ServerMessage.parse(event.text) ?: continue
                        if (message is ServerMessage.Hello) _connection.value = Connection.Online(message.mac, message.mode)
                        _messages.emit(message)
                    }
                    is SocketEvent.Closed -> return when {
                        event.status == 401 -> Ended.Refused
                        opened -> Ended.Served
                        else -> Ended.Unreachable(event.tls)
                    }
                }
            }
            return Ended.Served
        } finally {
            pinger.cancel()
            current.close()
            if (socket === current) socket = null
            if (opened && _connection.value is Connection.Online) _connection.value = Connection.Connecting
        }
    }

    private companion object {
        const val OPEN_MS = 5_000L
        const val PING_MS = 15_000L
        const val DEAD_NS = 40_000_000_000L
        const val MAX_PAUSE_MS = 15_000L

        /** 3 s of audio. */
        const val MAX_QUEUED = 96_000L
    }
}
