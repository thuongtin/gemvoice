package com.thuongtin.gemvoice.link

import javax.net.ssl.SSLException
import kotlinx.coroutines.channels.Channel
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener

/** What a [Socket] reports, in order. */
sealed interface SocketEvent {
    data object Open : SocketEvent
    data class Text(val text: String) : SocketEvent

    /** The socket is gone: `status` is the HTTP status of a refused upgrade, `tls` a pin or handshake failure. */
    data class Closed(val status: Int?, val tls: Boolean) : SocketEvent
}

/** One WebSocket whose callbacks arrive as a channel, so a coroutine can wait on them. */
class Socket(client: OkHttpClient, endpoint: Endpoint, path: String, token: String? = null) {
    val events = Channel<SocketEvent>(Channel.UNLIMITED)
    private val socket: WebSocket

    init {
        val request = Request.Builder()
            .url("https://${endpoint.authority()}$path")
            .apply { if (token != null) header("Authorization", "Bearer $token") }
            .build()
        socket = client.newWebSocket(request, Listener())
    }

    fun send(text: String): Boolean = socket.send(text)

    fun send(audio: okio.ByteString): Boolean = socket.send(audio)

    /** Bytes queued but not yet written, to stop a stalled link from buffering forever. */
    fun queued(): Long = socket.queueSize()

    fun close() {
        if (!socket.close(1000, null)) socket.cancel()
        events.trySend(SocketEvent.Closed(null, false))
    }

    private inner class Listener : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            events.trySend(SocketEvent.Open)
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            events.trySend(SocketEvent.Text(text))
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(1000, null)
            events.trySend(SocketEvent.Closed(null, false))
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            events.trySend(SocketEvent.Closed(null, false))
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            events.trySend(SocketEvent.Closed(response?.code, t is SSLException))
        }
    }
}
