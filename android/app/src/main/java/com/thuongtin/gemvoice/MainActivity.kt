package com.thuongtin.gemvoice

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.thuongtin.gemvoice.ui.GemVoiceTheme
import com.thuongtin.gemvoice.ui.KeepScreenOn
import com.thuongtin.gemvoice.ui.LinkViewModel
import com.thuongtin.gemvoice.ui.MacSheet
import com.thuongtin.gemvoice.ui.MainScreen
import com.thuongtin.gemvoice.ui.PairSheet

class MainActivity : ComponentActivity() {
    private val model: LinkViewModel by viewModels()
    private val microphone = registerForActivityResult(ActivityResultContracts.RequestPermission()) {}

    /** Which sheet is open: none, pairing or the paired Mac. */
    private enum class Sheet { None, Pair, Mac }

    private var sheet by mutableStateOf(Sheet.None)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        if (savedInstanceState == null) receive(intent)
        setContent {
            GemVoiceTheme {
                val pairing by model.pairing.collectAsStateWithLifecycle()
                val connection by model.connection.collectAsStateWithLifecycle()
                val dictation by model.dictation.collectAsStateWithLifecycle()
                val level by model.level.collectAsStateWithLifecycle()
                val pairState by model.pairState.collectAsStateWithLifecycle()
                val offered by model.offered.collectAsStateWithLifecycle()
                KeepScreenOn(dictation.phase.running)
                MainScreen(
                    pairing = pairing,
                    connection = connection,
                    dictation = dictation,
                    level = level,
                    onTalkDown = ::talkDown,
                    onTalkUp = model::talkUp,
                    onCancel = model::cancel,
                    onPair = { sheet = Sheet.Pair },
                    onMac = { sheet = Sheet.Mac },
                )
                val paired = pairing
                when {
                    sheet == Sheet.Pair || offered != null -> PairSheet(
                        offered = offered,
                        state = pairState,
                        onPair = { link -> model.pair(link) { sheet = Sheet.None } },
                        onNewCode = model::clearPairFailure,
                        onDismiss = {
                            sheet = Sheet.None
                            model.dismissOffer()
                        },
                    )
                    sheet == Sheet.Mac && paired != null -> MacSheet(
                        pairing = paired,
                        connection = connection,
                        onPairAgain = { sheet = Sheet.Pair },
                        onForget = {
                            sheet = Sheet.None
                            model.forget()
                        },
                        onDismiss = { sheet = Sheet.None },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        receive(intent)
    }

    override fun onStart() {
        super.onStart()
        model.setForeground(true)
    }

    override fun onStop() {
        // A rotation only rebuilds the activity: the link and a running dictation go on.
        if (!isChangingConfigurations) model.setForeground(false)
        super.onStop()
    }

    private fun receive(intent: Intent?) {
        val data = intent?.data ?: return
        if (data.scheme == "gemvoice") model.offer(data.toString())
    }

    private fun talkDown() {
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
            model.talkDown()
        } else {
            microphone.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
}
