package com.thuongtin.gemvoice.link

import android.annotation.SuppressLint
import java.security.MessageDigest
import java.security.cert.Certificate
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.X509TrustManager
import okhttp3.OkHttpClient

/**
 * Trusts exactly one certificate: the Mac's self-signed one, by the SHA-256 of its
 * DER bytes from the pairing QR code. The pin is the identity, so host names are not
 * compared (the Mac is reached by IP address and its address may change).
 *
 * Lint reports every class that implements X509TrustManager. This one is the pin
 * itself: the Mac's certificate is self-signed and known only by the fingerprint in
 * the QR code, which neither the platform trust manager nor a network security
 * config can express, and both checks below refuse anything but that certificate.
 */
@SuppressLint("CustomX509TrustManager")
class PinnedTrust(fingerprint: String) : X509TrustManager {
    private val pin: ByteArray = fingerprint.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        val leaf = chain?.firstOrNull() ?: throw CertificateException("no certificate")
        if (!matches(leaf)) throw CertificateException("certificate does not match the pairing")
    }

    fun matches(certificate: Certificate): Boolean = MessageDigest.isEqual(sha256(certificate.encoded), pin)

    override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) =
        throw CertificateException("client certificates are not used")

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()

    companion object {
        fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)

        fun hex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }

        /** A client that only talks to the Mac whose certificate has this fingerprint. */
        fun client(fingerprint: String, connectSeconds: Long = 4): OkHttpClient {
            val trust = PinnedTrust(fingerprint)
            val context = SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }
            return OkHttpClient.Builder()
                .sslSocketFactory(context.socketFactory, trust)
                // The Mac is reached by IP and named by nothing but its pin: check the pin again.
                .hostnameVerifier { _, session -> session.peerCertificates.firstOrNull()?.let(trust::matches) == true }
                .connectTimeout(connectSeconds, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.SECONDS)
                .build()
        }
    }
}
