package com.thuongtin.gemvoice.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.thuongtin.gemvoice.link.Connection
import com.thuongtin.gemvoice.link.Pairing

/** A press held this long is push to talk; a shorter tap toggles. */
private const val HOLD_MS = 350L

/** Holds the screen on while [active]: a screen that times out stops the app, which would cancel the dictation. */
@Composable
fun KeepScreenOn(active: Boolean) {
    val view = LocalView.current
    DisposableEffect(view, active) {
        view.keepScreenOn = active
        onDispose { view.keepScreenOn = false }
    }
}

/**
 * The one screen: who the phone talks to, the words of the current or last dictation
 * and the talk button. Every region has a fixed height, so nothing moves as states change.
 */
@Composable
fun MainScreen(
    pairing: Pairing?,
    connection: Connection,
    dictation: DictationUi,
    level: Float,
    onTalkDown: () -> Unit,
    onTalkUp: (held: Boolean) -> Unit,
    onCancel: () -> Unit,
    onPair: () -> Unit,
    onMac: () -> Unit,
) {
    Column(
        modifier = Modifier.fillMaxSize().background(Palette.ground).windowInsetsPadding(WindowInsets.safeDrawing).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Header(pairing, connection, onMac, onPair)
        Transcript(pairing, connection, dictation, onPair, Modifier.weight(1f))
        Text(
            hint(pairing, connection, dictation),
            style = MaterialTheme.typography.bodyMedium,
            color = Palette.ink2,
            textAlign = TextAlign.Center,
            maxLines = 1,
            modifier = Modifier.fillMaxWidth().height(24.dp),
        )
        val ready = pairing != null && connection is Connection.Online
        TalkButton(dictation.phase, level, ready, onTalkDown, onTalkUp, Modifier.align(Alignment.CenterHorizontally))
        Box(Modifier.fillMaxWidth().height(48.dp), contentAlignment = Alignment.Center) {
            val running = dictation.phase.running
            TextButton(onClick = onCancel, enabled = running, modifier = Modifier.alpha(if (running) 1f else 0f)) {
                Text("Cancel", color = Palette.ink2)
            }
        }
    }
}

@Composable
private fun Header(pairing: Pairing?, connection: Connection, onMac: () -> Unit, onPair: () -> Unit) {
    Row(Modifier.fillMaxWidth().height(48.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("GemVoice", style = MaterialTheme.typography.titleLarge, color = Palette.ink)
        Spacer(Modifier.weight(1f))
        val (tone, label) = status(pairing, connection)
        TextButton(onClick = if (pairing == null) onPair else onMac) {
            Box(Modifier.size(8.dp).background(tone, CircleShape))
            Spacer(Modifier.size(8.dp))
            Text(label, color = Palette.ink2, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

private fun status(pairing: Pairing?, connection: Connection): Pair<Color, String> = when {
    pairing == null -> Palette.ink2 to "Not paired"
    connection is Connection.Online -> Palette.gem to connection.mac.ifBlank { pairing.mac }
    connection is Connection.Unauthorized -> Palette.warn to "Pair again"
    connection is Connection.Offline -> Palette.warn to "Offline"
    else -> Palette.ink2 to "Connecting"
}

private fun hint(pairing: Pairing?, connection: Connection, dictation: DictationUi): String = when {
    pairing == null -> "Pair with GemVoice on your Mac to start"
    connection is Connection.Unauthorized -> "The Mac forgot this phone. Pair again."
    connection is Connection.Offline && connection.certificate -> "A different computer answered. Pair again."
    connection !is Connection.Online -> "Waiting for ${pairing.mac.ifBlank { "the Mac" }}"
    dictation.phase == Phase.Recording -> "Listening. Release or tap to paste on the Mac"
    dictation.phase == Phase.Transcribing -> "Transcribing on the Mac"
    dictation.phase == Phase.Pasting -> "Pasting on the Mac"
    dictation.phase == Phase.Cancelling -> "Cancelling on the Mac"
    else -> "Hold to talk, or tap to start"
}

@Composable
private fun Transcript(pairing: Pairing?, connection: Connection, dictation: DictationUi, onPair: () -> Unit, modifier: Modifier) {
    Column(
        modifier = modifier.fillMaxWidth().background(Palette.panel, RoundedCornerShape(12.dp))
            .border(1.dp, Palette.line, RoundedCornerShape(12.dp)).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (pairing == null || connection is Connection.Unauthorized) {
            Text(
                "Speak on this phone and the words go into the text field that has focus on your Mac. " +
                    "GemVoice on the Mac transcribes them with your vocabulary and pastes them.",
                style = MaterialTheme.typography.bodyLarge,
                color = Palette.ink2,
            )
            Button(onClick = onPair) { Text("Pair with a Mac") }
            return@Column
        }
        val running = dictation.phase.running
        val words = if (running) dictation.words else dictation.result
        val placeholder = when {
            running && dictation.live -> "Listening..."
            running -> "Recording. The words appear when the Mac has transcribed them."
            else -> "Your last dictation shows here."
        }
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState())) {
            Text(
                words.ifBlank { placeholder },
                style = MaterialTheme.typography.headlineSmall,
                color = if (words.isBlank()) Palette.ink2 else Palette.ink,
            )
        }
        Text(
            dictation.message.orEmpty(),
            style = MaterialTheme.typography.bodySmall,
            color = if (dictation.ok) Palette.ink2 else Palette.warn,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.fillMaxWidth().height(18.dp),
        )
    }
}

@Composable
private fun TalkButton(
    phase: Phase,
    level: Float,
    ready: Boolean,
    onDown: () -> Unit,
    onUp: (held: Boolean) -> Unit,
    modifier: Modifier,
) {
    val down by rememberUpdatedState(onDown)
    val up by rememberUpdatedState(onUp)
    val recording = phase == Phase.Recording
    val ring by animateFloatAsState(if (recording) 1f + level * 0.35f else 1f, tween(90), label = "level")
    val fill = when {
        recording -> Palette.rec
        phase != Phase.Idle -> Palette.line
        ready -> Palette.gem
        else -> Palette.line
    }
    Box(modifier.size(152.dp), contentAlignment = Alignment.Center) {
        Box(Modifier.size(132.dp).scale(ring).alpha(if (recording) 0.25f else 0f).background(Palette.rec, CircleShape))
        Box(
            Modifier.size(120.dp).background(fill, CircleShape)
                .semantics { contentDescription = if (recording) "Stop dictation" else "Start dictation" }
                .pointerInput(ready) {
                    if (!ready) return@pointerInput
                    awaitEachGesture {
                        val press = awaitFirstDown()
                        down()
                        // A press whose release never comes (the screen was rebuilt under it) ends like a held one.
                        var held = true
                        try {
                            val release = waitForUpOrCancellation()
                            held = release == null || release.uptimeMillis - press.uptimeMillis >= HOLD_MS
                        } finally {
                            up(held)
                        }
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            Text(
                if (recording) "Stop" else "Talk",
                style = MaterialTheme.typography.titleMedium,
                color = if (ready || recording) Palette.ground else Palette.ink2,
            )
        }
    }
}
