package com.thuongtin.gemvoice.ui

import com.thuongtin.gemvoice.link.ServerMessage

/** Where a dictation started from this phone is, as far as the phone knows. */
enum class Phase { Idle, Recording, Transcribing, Pasting }

/** What the main screen shows about the current or last dictation. */
data class DictationUi(
    val phase: Phase = Phase.Idle,
    val live: Boolean = false,
    /** Live words so far while a dictation runs. */
    val words: String = "",
    /** The last dictation's text, as it was pasted on the Mac. */
    val result: String = "",
    val message: String? = null,
    val ok: Boolean = true,
)

/**
 * Pure transitions of [DictationUi]. The phone's own actions lead (the microphone is
 * the phone's), and the Mac's reports only move a dictation forward, never back to
 * recording after the phone stopped.
 */
object Dictation {
    fun started(ui: DictationUi): DictationUi = ui.copy(phase = Phase.Recording, live = false, words = "", message = null, ok = true)

    fun stopped(ui: DictationUi): DictationUi = if (ui.phase == Phase.Recording) ui.copy(phase = Phase.Transcribing) else ui

    fun cancelled(ui: DictationUi): DictationUi = ui.copy(phase = Phase.Idle, words = "", message = "Cancelled", ok = true)

    fun failed(ui: DictationUi, message: String): DictationUi = ui.copy(phase = Phase.Idle, words = "", message = message, ok = false)

    /** The link dropped: a running dictation is over (the Mac cancels it too). */
    fun lost(ui: DictationUi): DictationUi =
        if (ui.phase == Phase.Idle) ui else failed(ui, "The connection to the Mac dropped.")

    fun onServer(ui: DictationUi, message: ServerMessage): DictationUi = when (message) {
        is ServerMessage.State -> {
            val reported = phaseOf(message.phase)
            if (ui.phase == Phase.Idle || reported == null) {
                ui
            } else {
                val phase = if (reported.ordinal > ui.phase.ordinal) reported else ui.phase
                ui.copy(phase = phase, live = message.live, words = message.text, message = message.message)
            }
        }
        is ServerMessage.Result -> DictationUi(
            phase = Phase.Idle,
            live = ui.live,
            result = message.text,
            message = message.message ?: if (message.ok) "Pasted" else "Nothing was transcribed",
            ok = message.ok,
        )
        is ServerMessage.Error -> when (message.code) {
            "busy" -> failed(ui, "The Mac is already dictating.")
            else -> if (ui.phase == Phase.Idle) ui else failed(ui, "The Mac refused the dictation (${message.code}).")
        }
        else -> ui
    }

    private fun phaseOf(name: String): Phase? = when (name) {
        "recording" -> Phase.Recording
        "transcribing" -> Phase.Transcribing
        "pasting" -> Phase.Pasting
        else -> null
    }
}
