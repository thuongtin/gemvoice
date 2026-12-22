package com.thuongtin.gemvoice.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import com.thuongtin.gemvoice.link.PairLink

/** What a pairing failure code means to the user. */
fun pairFailure(code: String): String = when (code) {
    "pairing-code-wrong" -> "The code is wrong or has expired. Show a new code on the Mac."
    "pairing-not-started" -> "The Mac is not showing a pairing code. Choose Pair a Phone on the Mac."
    "too-many-phones" -> "The Mac already has 8 phones. Forget one in its Settings."
    "certificate" -> "A different computer answered. Scan the code again."
    "timeout", "unreachable" -> "Could not reach the Mac. Use the same Wi-Fi or Tailscale network."
    else -> "Pairing failed ($code)."
}

/**
 * Pairs with a Mac from its QR code (GemVoice Settings, Phone link, Pair a Phone) or
 * from a pasted `gemvoice://pair` link. A link that arrived from outside is shown for
 * the user to confirm, never paired silently.
 */
@Composable
fun PairSheet(offered: PairLink?, state: PairState, onPair: (PairLink) -> Unit, onNewCode: () -> Unit, onDismiss: () -> Unit) {
    val context = LocalContext.current
    var text by remember { mutableStateOf("") }
    var scanned by remember(offered) { mutableStateOf<PairLink?>(null) }
    var note by remember { mutableStateOf<String?>(null) }
    val candidate = scanned ?: offered ?: PairLink.parse(text)
    val working = state == PairState.Working
    AppModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("Pair with a Mac", style = MaterialTheme.typography.titleLarge)
            Text(
                "On the Mac, open GemVoice Settings, turn on the phone link and choose Pair a Phone.",
                style = MaterialTheme.typography.bodyMedium,
                color = Palette.ink2,
            )
            OutlinedButton(
                onClick = {
                    note = null
                    val options = GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
                    GmsBarcodeScanning.getClient(context, options).startScan()
                        .addOnSuccessListener { barcode ->
                            onNewCode()
                            scanned = PairLink.parse(barcode.rawValue)
                            if (scanned == null) note = "That QR code is not a GemVoice pairing code."
                        }
                        .addOnFailureListener { note = "The scanner could not start. Paste the pairing link instead." }
                },
                enabled = !working,
                modifier = Modifier.fillMaxWidth(),
            ) { Text("Scan QR code") }
            OutlinedTextField(
                value = text,
                onValueChange = { text = it; scanned = null; onNewCode() },
                label = { Text("Or paste the pairing link") },
                singleLine = true,
                enabled = !working && offered == null,
                modifier = Modifier.fillMaxWidth(),
            )
            val status = when {
                working -> "Pairing..."
                state is PairState.Failed -> pairFailure(state.code)
                note != null -> note
                candidate != null -> "Ready to pair with ${candidate.name.ifBlank { "this Mac" }}."
                else -> ""
            }
            // One fixed-height line, so the sheet never changes height as the status changes.
            Text(
                status.orEmpty(),
                style = MaterialTheme.typography.bodySmall,
                color = if (state is PairState.Failed) Palette.warn else Palette.ink2,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().height(36.dp),
            )
            Button(
                onClick = { candidate?.let(onPair) },
                enabled = candidate != null && !working,
                modifier = Modifier.fillMaxWidth().height(48.dp),
            ) { Text(candidate?.name?.takeIf { it.isNotBlank() }?.let { "Pair with $it" } ?: "Pair") }
        }
    }
}
