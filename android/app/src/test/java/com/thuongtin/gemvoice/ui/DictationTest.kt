package com.thuongtin.gemvoice.ui

import com.thuongtin.gemvoice.link.ServerMessage
import org.junit.Assert.assertEquals
import org.junit.Test

class DictationTest {
    private fun state(phase: String, text: String = "") = ServerMessage.State(phase, true, text, null)

    @Test
    fun followsADictationToItsResult() {
        var ui = Dictation.started(DictationUi(result = "old"))
        assertEquals(Phase.Recording, ui.phase)
        ui = Dictation.onServer(ui, state("recording", "xin"))
        assertEquals("xin", ui.words)
        ui = Dictation.stopped(ui)
        assertEquals(Phase.Transcribing, ui.phase)
        ui = Dictation.onServer(ui, state("pasting", "xin chào"))
        assertEquals(Phase.Pasting, ui.phase)
        ui = Dictation.onServer(ui, ServerMessage.Result("Xin chào.", "Pasted", true))
        assertEquals(DictationUi(phase = Phase.Idle, live = true, result = "Xin chào.", message = "Pasted", ok = true), ui)
    }

    @Test
    fun theMacNeverMovesADictationBack() {
        val stopped = Dictation.stopped(Dictation.started(DictationUi()))
        assertEquals(Phase.Transcribing, Dictation.onServer(stopped, state("recording")).phase)
        // A late report after a cancel does not bring the dictation back.
        val cancelled = Dictation.cancelled(stopped)
        assertEquals(cancelled, Dictation.onServer(cancelled, state("transcribing")))
        assertEquals(Phase.Transcribing, Dictation.onServer(stopped, state("cancelling")).phase)
    }

    @Test
    fun busyAndLostEndTheDictation() {
        val running = Dictation.started(DictationUi())
        val busy = Dictation.onServer(running, ServerMessage.Error("busy"))
        assertEquals(Phase.Idle, busy.phase)
        assertEquals(false, busy.ok)
        assertEquals(Phase.Idle, Dictation.lost(running).phase)
        assertEquals(DictationUi(), Dictation.lost(DictationUi()))
        val empty = Dictation.onServer(running, ServerMessage.Result("", null, false))
        assertEquals("Nothing was transcribed", empty.message)
    }
}
