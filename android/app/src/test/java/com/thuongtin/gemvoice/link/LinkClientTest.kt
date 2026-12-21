package com.thuongtin.gemvoice.link

import java.net.InetAddress
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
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

/** Links to real TLS WebSocket servers standing in for the Mac's addresses. */
class LinkClientTest {
    private val certificate = HeldCertificate.Builder().addSubjectAlternativeName("gemvoice.local").build()
    private val pin = PinnedTrust.hex(PinnedTrust.sha256(certificate.certificate.encoded))
    private val away = MockWebServer()
    private val home = MockWebServer()

    @Before
    fun start() {
        val handshake = HandshakeCertificates.Builder().heldCertificate(certificate).build()
        for (server in listOf(away, home)) {
            server.useHttps(handshake.sslSocketFactory(), false)
            server.start(InetAddress.getByName("127.0.0.1"), 0)
        }
    }

    @After
    fun stop() {
        away.shutdown()
        home.shutdown()
    }

    /** Says hello as the Mac `mac` and, when `drop`, ends the link right after it. */
    private fun hello(mac: String, drop: Boolean) = MockResponse().withWebSocketUpgrade(object : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            webSocket.send("""{"type":"hello","mac":"$mac","mode":"batch","apiVersion":1}""")
            if (drop) webSocket.close(1001, null)
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(1000, null)
        }
    })

    @Test
    fun reconnectsToTheAddressThatAnsweredLast() = runBlocking(Dispatchers.Default) {
        away.enqueue(MockResponse().setResponseCode(503))
        home.enqueue(hello("first", drop = true))
        home.enqueue(hello("second", drop = false))
        val endpoints = listOf(away, home).map { Endpoint("127.0.0.1", it.port) }
        val client = LinkClient(Pairing("p1", "Studio", endpoints, pin, "gvp_secret")) {}
        client.start(this)
        withTimeout(10_000) { client.connection.first { it == Connection.Online("second", "batch") } }
        client.stop()
        assertEquals(1, away.requestCount)
        assertEquals("Bearer gvp_secret", home.takeRequest().getHeader("Authorization"))
    }
}
