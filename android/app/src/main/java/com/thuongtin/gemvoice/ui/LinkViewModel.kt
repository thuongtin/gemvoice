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
import kotlinx.coroutines.Job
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
    private val mic = MicStreamer(onFrame = { frame -> link?.send(frame) }, onLevel = { _level.value = it })

    /** The app came to the front or went away: the link and the microphone live only in front. */
    fun setForeground(front: Boolean) {
        foreground = front
        if (front) connect() else disconnect()
    }

    fun offer(raw: String?) {
        _offered.value = PairLink.parse(raw)
        _pairState.value = PairState.None
    }

    fun dismissOffer() {
        _offered.value = null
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

    /** Starts a dictation on the Mac and streams the microphone to it. Needs RECORD_AUDIO. */
    private fun begin() {
        val client = link ?: return
        if (_connection.value !is Connection.Online || _dictation.value.phase != Phase.Idle) return
        if (!client.send(Protocol.START)) return
        _dictation.update(Dictation::started)
        if (!mic.start(viewModelScope)) {
            client.send(Protocol.CANCEL)
            _dictation.update { Dictation.failed(it, "The microphone could not be opened.") }
        }
    }

    /** Ends the recording; the Mac transcribes and pastes. */
    private fun finish() {
        if (_dictation.value.phase != Phase.Recording) return
        _dictation.update(Dictation::stopped)
        val client = link
        mic.stop { client?.send(Protocol.STOP) }
    }

    fun cancel() {
        if (_dictation.value.phase == Phase.Idle) return
        val client = link
        mic.stop { client?.send(Protocol.CANCEL) }
        _dictation.update(Dictation::cancelled)
    }

    private fun connect() {
        val pairing = _pairing.value ?: return
        if (link != null) return
        val client = LinkClient(pairing, store::prefer)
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
                    // The Mac ended or refused the dictation while the phone was still recording.
                    if (before.phase == Phase.Recording && _dictation.value.phase == Phase.Idle) mic.stop {}
                }
            },
        )
        client.start(viewModelScope)
    }

    private fun disconnect() {
        cancel()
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
}
