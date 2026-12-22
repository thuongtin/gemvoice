package com.thuongtin.gemvoice.ui

import android.app.Application
import android.os.Build
import android.provider.Settings
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.thuongtin.gemvoice.audio.MicStreamer
import com.thuongtin.gemvoice.link.Connection
import com.thuongtin.gemvoice.link.LinkClient
import com.thuongtin.gemvoice.link.PairLink
import com.thuongtin.gemvoice.link.PairOutcome
import com.thuongtin.gemvoice.link.Pairer
import com.thuongtin.gemvoice.link.Pairing
import com.thuongtin.gemvoice.link.PairingStore
import com.thuongtin.gemvoice.link.Protocol
import com.thuongtin.gemvoice.link.preferring
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** Where pairing with a Mac is. */
sealed interface PairState {
    data object None : PairState
    data object Working : PairState
    data class Failed(val code: String) : PairState
}

/** Owns the pairing, the link to the Mac and the microphone for the main screen. */
class LinkViewModel(application: Application) : AndroidViewModel(application) {
    private val store = PairingStore(application)
    private val _pairing = MutableStateFlow(store.load())
    val pairing: StateFlow<Pairing?> = _pairing
    private val _connection = MutableStateFlow<Connection>(Connection.Offline(false))
    val connection: StateFlow<Connection> = _connection
    private val _dictation = MutableStateFlow(DictationUi())
    val dictation: StateFlow<DictationUi> = _dictation
    private val _level = MutableStateFlow(0f)
    val level: StateFlow<Float> = _level
    private val _pairState = MutableStateFlow<PairState>(PairState.None)
    val pairState: StateFlow<PairState> = _pairState

    /** A pairing link that arrived from outside (a `gemvoice://pair` link) and waits for the user's yes. */
    private val _offered = MutableStateFlow<PairLink?>(null)
    val offered: StateFlow<PairLink?> = _offered

    private var link: LinkClient? = null
    private var watchers: List<Job> = emptyList()
    private var foreground = false
    private var pressStarted = false
    private var cancelWait: Job? = null

    /** A frame of the current dictation could not be queued: the Mac would paste a transcript with a gap. */
    private val dropped = AtomicBoolean(false)
    private val mic = MicStreamer(
        context = application,
        onFrame = { frame ->
            if (link?.send(frame) != true && dropped.compareAndSet(false, true)) {
                viewModelScope.launch { abandon("The connection is too slow. The dictation was cancelled.") }
            }
        },
        onLevel = { _level.value = it },
        onFailure = {
            viewModelScope.launch {
                if (_dictation.value.phase == Phase.Recording) abandon("The microphone stopped. The dictation was cancelled.")
            }
        },
    )

    /** The app came to the front or went away: the link and the microphone live only in front. */
    fun setForeground(front: Boolean) {
        foreground = front
        if (front) connect() else disconnect()
    }

    fun offer(raw: String?) {
        _offered.value = PairLink.parse(raw)
        clearPairFailure()
    }

    fun dismissOffer() {
        _offered.value = null
        clearPairFailure()
    }

    /** Another code or a closed sheet: the last failure no longer applies. A running attempt goes on. */
    fun clearPairFailure() {
        if (_pairState.value is PairState.Failed) _pairState.value = PairState.None
    }

    /** Pairs with the Mac in [link]; [done] runs when it worked. */
    fun pair(link: PairLink, done: () -> Unit) {
        if (_pairState.value == PairState.Working) return
        _pairState.value = PairState.Working
        viewModelScope.launch {
            when (val outcome = Pairer.pair(link, phoneName())) {
                is PairOutcome.Paired -> {
                    disconnect()
                    store.save(outcome.pairing)
                    _pairing.value = outcome.pairing
                    _offered.value = null
                    _pairState.value = PairState.None
                    _dictation.value = DictationUi()
                    if (foreground) connect()
                    done()
                }
                is PairOutcome.Failed -> _pairState.value = PairState.Failed(outcome.code)
            }
        }
    }

    /** Forgets the Mac on this phone. The Mac lists the phone until it is forgotten there too. */
    fun forget() {
        disconnect()
        store.clear()
        _pairing.value = null
        _connection.value = Connection.Offline(false)
        _dictation.value = DictationUi()
    }

    /** The talk button went down: a press from idle starts a dictation, one during it ends it. */
    fun talkDown() {
        pressStarted = _dictation.value.phase == Phase.Idle
        if (pressStarted) begin()
    }

    /** The talk button came up: a held press ends what it started, a short tap leaves it running. */
    fun talkUp(held: Boolean) {
        if (!pressStarted || held) finish()
        pressStarted = false
    }

    /** Starts a dictation on the Mac and streams the microphone to it. */
    private fun begin() {
        val client = link ?: return
        if (_connection.value !is Connection.Online || _dictation.value.phase != Phase.Idle) return
        if (!client.send(Protocol.START)) return
        dropped.set(false)
        _dictation.update(Dictation::started)
        if (!mic.start(viewModelScope)) abandon("The microphone could not be opened.")
    }

    /** Ends the recording; the Mac transcribes and pastes. */
    private fun finish() {
        if (_dictation.value.phase != Phase.Recording) return
        _dictation.update(Dictation::stopped)
        val client = link
        // A frame that could not be queued is a gap in the audio: cancel instead of pasting it.
        mic.stop { client?.send(if (dropped.get()) Protocol.CANCEL else Protocol.STOP) }
    }

    fun cancel() {
        if (!_dictation.value.phase.running) return
        sendCancel()
        _dictation.update(Dictation::cancelled)
    }

    /** Gives up on the running dictation because of [message]; the Mac is told to cancel it. */
    private fun abandon(message: String) {
        if (!_dictation.value.phase.running) return
        sendCancel()
        _dictation.update { Dictation.abandoned(it, message) }
    }

    /**
     * Stops the microphone and cancels on the Mac. The phone stays in [Phase.Cancelling] until
     * the Mac's result arrives; if it never does, the link is opened afresh, which ends the
     * Mac's dictation as a dropped link does.
     */
    private fun sendCancel() {
        val client = link
        mic.stop { client?.send(Protocol.CANCEL) }
        cancelWait?.cancel()
        cancelWait = viewModelScope.launch {
            delay(CANCEL_WAIT_MS)
            if (_dictation.value.phase == Phase.Cancelling && link === client) {
                disconnect()
                if (foreground) connect()
            }
        }
    }

    private fun connect() {
        val pairing = _pairing.value ?: return
        if (link != null) return
        val client = LinkClient(pairing) { endpoint ->
            store.prefer(endpoint)
            _pairing.update { it?.copy(endpoints = it.endpoints.preferring(endpoint)) }
        }
        link = client
        watchers = listOf(
            viewModelScope.launch {
                client.connection.collect { state ->
                    if (state !is Connection.Online) {
                        mic.stop {}
                        _dictation.update(Dictation::lost)
                    }
                    _connection.value = state
                }
            },
            viewModelScope.launch {
                client.messages.collect { message ->
                    val before = _dictation.value
                    _dictation.update { Dictation.onServer(it, message) }
                    // The Mac ended, refused or moved on from the recording while the phone was still recording.
                    if (before.phase == Phase.Recording && _dictation.value.phase != Phase.Recording) mic.stop {}
                }
            },
        )
        client.start(viewModelScope)
    }

    /** Closes the link; the Mac cancels a dictation whose link closed, so nothing is left waiting. */
    private fun disconnect() {
        cancel()
        cancelWait?.cancel()
        cancelWait = null
        _dictation.update(Dictation::lost)
        watchers.forEach(Job::cancel)
        watchers = emptyList()
        link?.stop()
        link = null
        if (_connection.value != Connection.Unauthorized) _connection.value = Connection.Offline(false)
    }

    private fun phoneName(): String {
        val app = getApplication<Application>()
        val name = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME)
        return (name?.takeIf { it.isNotBlank() } ?: Build.MODEL).take(48)
    }

    override fun onCleared() {
        disconnect()
    }

    private companion object {
        const val CANCEL_WAIT_MS = 10_000L
    }
}
