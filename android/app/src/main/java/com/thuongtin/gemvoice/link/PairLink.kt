package com.thuongtin.gemvoice.link

import java.net.URLDecoder
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull

/** One address the Mac listens on: an IPv4 or IPv6 literal and a port. */
data class Endpoint(val host: String, val port: Int) {
    /** The host as a URL authority needs it: IPv6 in brackets. */
    fun authority(): String = if (host.contains(':')) "[$host]:$port" else "$host:$port"

    override fun toString(): String = authority()

    companion object {
        /** Reads `10.0.0.2:47832` or `[fd7a::1]:47832`; `null` for anything else. */
        fun parse(text: String): Endpoint? {
            val (host, port) = if (text.startsWith("[")) {
                val end = text.indexOf("]:")
                if (end < 0) return null
                text.substring(1, end) to text.substring(end + 2)
            } else {
                val colon = text.lastIndexOf(':')
                if (colon <= 0 || text.indexOf(':') != colon) return null
                text.substring(0, colon) to text.substring(colon + 1)
            }
            val number = port.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
            if (!isIpLiteral(host)) return null
            val endpoint = Endpoint(host, number)
            // The full check of the literal (`[a:b]` has the right letters but is no IPv6 address) is the URL the link opens.
            return endpoint.takeIf { "https://${it.authority()}/".toHttpUrlOrNull() != null }
        }

        private fun isIpLiteral(host: String): Boolean {
            if (host.isEmpty()) return false
            if (host.contains(':')) return host.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' }
            val parts = host.split('.')
            return parts.size == 4 && parts.all { part -> part.isNotEmpty() && part.length <= 3 && part.all(Char::isDigit) && part.toInt() <= 255 }
        }
    }
}

/** The same addresses with the one that answered first, so the next connection tries it first. */
fun List<Endpoint>.preferring(endpoint: Endpoint): List<Endpoint> = if (endpoint in this) listOf(endpoint) + (this - endpoint) else this

/**
 * What the Mac's pairing QR code carries:
 * `gemvoice://pair?v=1&a=<addresses>&c=<code>&f=<sha256>&n=<name>`.
 */
data class PairLink(val endpoints: List<Endpoint>, val code: String, val fingerprint: String, val name: String) {
    companion object {
        const val VERSION = "1"
        private const val SCHEME = "gemvoice://pair?"
        private val HEX = Regex("^[0-9a-fA-F]{64}$")

        /** `null` unless the text is a complete version 1 pairing link. */
        fun parse(raw: String?): PairLink? {
            val text = raw?.trim() ?: return null
            if (!text.startsWith(SCHEME)) return null
            val query = text.substring(SCHEME.length)
            val fields = HashMap<String, String>()
            for (pair in query.split('&')) {
                val equals = pair.indexOf('=')
                if (equals <= 0) return null
                val value = runCatching { URLDecoder.decode(pair.substring(equals + 1).replace("+", "%2B"), "UTF-8") }.getOrNull() ?: return null
                fields[pair.substring(0, equals)] = value
            }
            if (fields["v"] != VERSION) return null
            val endpoints = fields["a"]?.split(',')?.map { Endpoint.parse(it) ?: return null } ?: return null
            val code = fields["c"]?.takeIf { it.isNotBlank() } ?: return null
            val fingerprint = fields["f"]?.takeIf { HEX.matches(it) }?.lowercase() ?: return null
            if (endpoints.isEmpty()) return null
            return PairLink(endpoints, code, fingerprint, fields["n"].orEmpty().take(64))
        }
    }
}
