package com.thuongtin.gemvoice.link

import kotlin.random.Random
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import okhttp3.Request
import org.junit.Test

class PairLinkTest {
    private val pin = "0123456789abcdef".repeat(4)

    /** Written the way `PairLink::to_uri` in gemvoice-core writes it. */
    private val fromMac =
        "gemvoice://pair?v=1&a=10.88.88.34%3A47832%2C%5Bfd7a%3A115c%3Aa1e0%3A%3Ae63b%3Ada7e%5D%3A47832" +
            "&c=ABCDE-FGHJK&f=$pin&n=M5%20Ultra%20%2B%20Studio"

    @Test
    fun readsTheMacsLink() {
        val link = PairLink.parse(fromMac)!!
        assertEquals(listOf(Endpoint("10.88.88.34", 47832), Endpoint("fd7a:115c:a1e0::e63b:da7e", 47832)), link.endpoints)
        assertEquals("ABCDE-FGHJK", link.code)
        assertEquals(pin, link.fingerprint)
        assertEquals("M5 Ultra + Studio", link.name)
        assertEquals("[fd7a:115c:a1e0::e63b:da7e]:47832", link.endpoints[1].authority())
    }

    @Test
    fun refusesIncompleteOrForeignLinks() {
        assertNull(PairLink.parse(null))
        assertNull(PairLink.parse("https://example.com/pair?v=1"))
        assertNull(PairLink.parse(fromMac.replace("v=1", "v=2")))
        assertNull(PairLink.parse(fromMac.replace("&c=ABCDE-FGHJK", "")))
        assertNull(PairLink.parse(fromMac.replace(pin, pin.dropLast(1))))
        assertNull(PairLink.parse(fromMac.replace(pin, "z".repeat(64))))
        // Host names are refused: the Mac is reached by address and pinned by certificate.
        assertNull(PairLink.parse(fromMac.replace("10.88.88.34", "evil.example")))
        assertNull(PairLink.parse(fromMac.replace("47832%2C", "70000%2C")))
    }

    @Test
    fun endpointsAreAddressLiterals() {
        assertEquals(Endpoint("100.68.218.124", 47832), Endpoint.parse("100.68.218.124:47832"))
        assertNull(Endpoint.parse("256.1.1.1:47832"))
        assertNull(Endpoint.parse("fd7a::1:47832"))
        assertNull(Endpoint.parse("[fd7a::1]"))
        assertNull(Endpoint.parse("10.0.0.1"))
        assertNull(Endpoint.parse("10.0.0.1:0"))
        assertEquals(Endpoint("fd7a:115c:a1e0::e63b:da7e", 47832), Endpoint.parse("[fd7a:115c:a1e0::e63b:da7e]:47832"))
        assertNull(Endpoint.parse("[a:b]:47832"))
        assertNull(Endpoint.parse("[1:2:3:4:5:6:7:8:9]:47832"))
        assertNull(Endpoint.parse("[::1::2]:47832"))
    }

    @Test
    fun prefersAKnownAddressAndKeepsTheRestInOrder() {
        val (a, b, c) = (1..3).map { Endpoint("10.0.0.$it", 47832) }
        assertEquals(listOf(c, a, b), listOf(a, b, c).preferring(c))
        assertEquals(listOf(a, b), listOf(a, b).preferring(a))
        assertEquals(listOf(a, b), listOf(a, b).preferring(c))
    }

    /** Property: no input, random or a mutation of a valid link, makes the parser, or the request it leads to, throw. */
    @Test
    fun neverThrowsOnMutatedInput() {
        val random = Random(47832)
        val alphabet = "gemvoice:/?&=%,[]:.0123456789abcdefABCDEF-_ +"
        repeat(5_000) {
            val chars = fromMac.toCharArray()
            repeat(random.nextInt(1, 6)) { chars[random.nextInt(chars.size)] = alphabet[random.nextInt(alphabet.length)] }
            val mutated = String(chars).take(random.nextInt(1, chars.size + 1))
            PairLink.parse(mutated)?.let { link ->
                check(link.endpoints.isNotEmpty() && link.fingerprint.length == 64 && link.code.isNotBlank())
                link.endpoints.forEach { Request.Builder().url("https://${it.authority()}${Protocol.PAIR_PATH}") }
            }
            PairLink.parse(String(CharArray(random.nextInt(0, 80)) { alphabet[random.nextInt(alphabet.length)] }))
            val bracketed = "[" + String(CharArray(random.nextInt(1, 40)) { "0123456789abcdef:."[random.nextInt(18)] }) + "]:47832"
            Endpoint.parse(bracketed)?.let { Request.Builder().url("https://${it.authority()}/") }
        }
    }
}
