package com.thuongtin.gemvoice.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.thuongtin.gemvoice.link.Connection
import com.thuongtin.gemvoice.link.Pairing

/** The paired Mac: how it is reached, pairing again and forgetting it. */
@Composable
fun MacSheet(pairing: Pairing, connection: Connection, onPairAgain: () -> Unit, onForget: () -> Unit, onDismiss: () -> Unit) {
    AppModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(pairing.mac.ifBlank { "Mac" }, style = MaterialTheme.typography.titleLarge)
            val mode = (connection as? Connection.Online)?.mode?.let { if (it == "live") "Live" else "Batch" }
            Text(
                if (mode != null) "Connected. The Mac dictates in $mode mode." else "Not connected.",
                style = MaterialTheme.typography.bodyMedium,
                color = Palette.ink2,
            )
            Text(
                pairing.endpoints.joinToString("  ") { it.authority() },
                style = MaterialTheme.typography.bodySmall,
                color = Palette.ink2,
            )
            Text(
                "Pinned certificate ${pairing.fingerprint.take(16)}...",
                style = MaterialTheme.typography.bodySmall,
                color = Palette.ink2,
            )
            OutlinedButton(onClick = onPairAgain, modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("Pair again") }
            TextButton(onClick = onForget, modifier = Modifier.fillMaxWidth()) { Text("Forget this Mac", color = Palette.warn) }
        }
    }
}
