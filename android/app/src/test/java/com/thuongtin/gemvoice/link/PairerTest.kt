package com.thuongtin.gemvoice.link

import java.net.InetAddress
import kotlinx.coroutines.runBlocking
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.tls.HandshakeCertificates
import okhttp3.tls.HeldCertificate
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test

/** Pairs against a real TLS WebSocket server standing in for the Mac. */
class PairerTest {
    private val server = MockWebServer()
    private val certificate = HeldCertificate.Builder().addSubjectAlternativeName("gemvoice.local").build()
    private val pin = PinnedTrust.hex(PinnedTrust.sha256(certificate.certificate.encoded))
    private var received: String? = null

    @Before
    fun start() {
        val handshake = HandshakeCertificates.Builder().heldCertificate(certificate).build()
        server.useHttps(handshake.sslSocketFactory(), false)
        server.start(InetAddress.getByName("127.0.0.1"), 0)
    }

    @After
    fun stop() {
        server.shutdown()
    }

    private fun answer(reply: String) {
        server.enqueue(
            MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {}

                override fun onMessage(webSocket: WebSocket, text: String) {
                    received = text
                    webSocket.send(reply)
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                }
            }),
        )
    }

    private fun link(fingerprint: String, vararg extra: Endpoint) =
        PairLink(extra.toList() + Endpoint("127.0.0.1", server.port), "ABCDE-FGHJK", fingerprint, "Studio")

    @Test
    fun tradesTheCodeForAToken() = runBlocking {
        answer("""{"type":"paired","token":"gvp_secret","id":"p1","mac":"M5 Ultra"}""")
        // The first address answers nothing; the pairing moves on to the next one.
        val outcome = Pairer.pair(link(pin, Endpoint("127.0.0.1", 1)), "Pixel")
        val pairing = (outcome as PairOutcome.Paired).pairing
        assertEquals("gvp_secret", pairing.token)
        assertEquals("M5 Ultra", pairing.mac)
        assertEquals(Endpoint("127.0.0.1", server.port), pairing.endpoints.first())
        assertEquals("""{"type":"pair","code":"ABCDE-FGHJK","name":"Pixel"}""", received)
        assertEquals("/v1/pair", server.takeRequest().path)
    }

    @Test
    fun reportsTheMacsRefusal() = runBlocking {
        answer("""{"type":"error","code":"pairing-code-wrong"}""")
        assertEquals(PairOutcome.Failed("pairing-code-wrong"), Pairer.pair(link(pin), "Pixel"))
    }

    @Test
    fun refusesAServerWithAnotherCertificate() = runBlocking {
        answer("""{"type":"paired","token":"gvp_secret","id":"p1","mac":"M5"}""")
        assertEquals(PairOutcome.Failed("certificate"), Pairer.pair(link("ab".repeat(32)), "Pixel"))
        assertEquals(null, received)
    }
}
