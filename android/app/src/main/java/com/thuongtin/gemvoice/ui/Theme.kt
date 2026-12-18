package com.thuongtin.gemvoice.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

/** "Quiet Graphite", like the Mac app: graphite surfaces and one teal accent. */
object Palette {
    val ground = Color(0xFF0E1014)
    val panel = Color(0xFF16181D)
    val line = Color(0xFF262A31)
    val ink = Color(0xFFE8EAED)
    val ink2 = Color(0xFF9AA0AA)
    val gem = Color(0xFF3CC8B4)
    val rec = Color(0xFFEF5350)
    val warn = Color(0xFFF59E0B)
}

@Composable
fun GemVoiceTheme(content: @Composable () -> Unit) {
    val scheme = darkColorScheme(
        primary = Palette.gem,
        onPrimary = Palette.ground,
        background = Palette.ground,
        onBackground = Palette.ink,
        surface = Palette.panel,
        onSurface = Palette.ink,
        surfaceContainerLow = Palette.panel,
        onSurfaceVariant = Palette.ink2,
        outline = Palette.line,
        error = Palette.warn,
    )
    MaterialTheme(colorScheme = scheme, content = content)
}
