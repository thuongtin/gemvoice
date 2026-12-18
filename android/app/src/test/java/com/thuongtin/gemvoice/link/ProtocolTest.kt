package com.thuongtin.gemvoice.link

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ProtocolTest {
    @Test
    fun readsWhatTheMacSends() {
        assertEquals(ServerMessage.Paired("gvp_x", "p1", "M5"), ServerMessage.parse("""{"type":"paired","token":"gvp_x","id":"p1","mac":"M5"}"""))
        assertEquals(ServerMessage.Hello("M5", "live", 1), ServerMessage.parse("""{"type":"hello","mac":"M5","mode":"live","apiVersion":1}"""))
        assertEquals(
            ServerMessage.State("recording", true, "xin chào", null),
            ServerMessage.parse("""{"type":"state","phase":"recording","live":true,"text":"xin chào","message":null}"""),
        )
        assertEquals(ServerMessage.Result("Hi.", "Pasted", true), ServerMessage.parse("""{"type":"result","text":"Hi.","message":"Pasted","ok":true}"""))
        assertEquals(ServerMessage.Error("busy"), ServerMessage.parse("""{"type":"error","code":"busy"}"""))
        assertEquals(ServerMessage.Pong, ServerMessage.parse("""{"type":"pong"}"""))
    }

    @Test
    fun ignoresWhatItDoesNotKnow() {
        assertNull(ServerMessage.parse("not json"))
        assertNull(ServerMessage.parse("""{"type":"future"}"""))
        assertNull(ServerMessage.parse("""{"type":"paired","id":"p1"}"""))
        assertNull(ServerMessage.parse("""{"type":"error","code":7}"""))
        assertNull(ServerMessage.parse("[]"))
    }

    @Test
    fun writesWhatTheMacReads() {
        assertEquals("""{"type":"pair","code":"ABCDE-FGHJK","name":"Pixel \"10\""}""", Protocol.pair("ABCDE-FGHJK", "Pixel \"10\""))
        assertEquals("""{"type":"start"}""", Protocol.START)
        assertEquals("""{"type":"stop"}""", Protocol.STOP)
        assertEquals("""{"type":"cancel"}""", Protocol.CANCEL)
        assertEquals("""{"type":"ping"}""", Protocol.PING)
    }
}
