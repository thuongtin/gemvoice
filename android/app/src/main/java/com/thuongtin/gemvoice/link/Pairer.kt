package com.thuongtin.gemvoice.link

import kotlinx.coroutines.withTimeoutOrNull

/** How a pairing attempt ended. */
sealed interface PairOutcome {
    data class Paired(val pairing: Pairing) : PairOutcome

    /** `code` is the Mac's error code, or `unreachable` / `certificate` / `timeout`. */
    data class Failed(val code: String) : PairOutcome
}

/** Trades the one-time code from a [PairLink] for a token, trying each of the Mac's addresses. */
object Pairer {
    private const val ATTEMPT_MS = 8_000L

    /** Failures of an address rather than answers of a Mac, least telling first. */
    private val TRANSPORT = listOf("unreachable", "timeout", "certificate")

    suspend fun pair(link: PairLink, phoneName: String): PairOutcome {
        val client = PinnedTrust.client(link.fingerprint)
        var failure = "unreachable"
        for (endpoint in link.endpoints) {
            val socket = Socket(client, endpoint, Protocol.PAIR_PATH)
            val outcome = withTimeoutOrNull(ATTEMPT_MS) { exchange(socket, link, endpoint, phoneName) } ?: PairOutcome.Failed("timeout")
            socket.close()
            when (outcome) {
                is PairOutcome.Paired -> return outcome
                is PairOutcome.Failed -> {
                    // A Mac that answered settles it; otherwise report the most telling failure.
                    if (outcome.code !in TRANSPORT) return outcome
                    if (TRANSPORT.indexOf(outcome.code) > TRANSPORT.indexOf(failure)) failure = outcome.code
                }
            }
        }
        return PairOutcome.Failed(failure)
    }

    private suspend fun exchange(socket: Socket, link: PairLink, endpoint: Endpoint, phoneName: String): PairOutcome {
        for (event in socket.events) {
            when (event) {
                SocketEvent.Open -> socket.send(Protocol.pair(link.code, phoneName))
                is SocketEvent.Text -> when (val message = ServerMessage.parse(event.text)) {
                    is ServerMessage.Paired -> {
                        val endpoints = listOf(endpoint) + (link.endpoints - endpoint)
                        val mac = message.mac.ifBlank { link.name }
                        return PairOutcome.Paired(Pairing(message.id, mac, endpoints, link.fingerprint, message.token))
                    }
                    is ServerMessage.Error -> return PairOutcome.Failed(message.code)
                    else -> {}
                }
                is SocketEvent.Closed -> return PairOutcome.Failed(if (event.tls) "certificate" else "unreachable")
            }
        }
        return PairOutcome.Failed("unreachable")
    }
}
