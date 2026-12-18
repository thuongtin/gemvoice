package com.thuongtin.gemvoice.audio

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import com.thuongtin.gemvoice.link.Protocol
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okio.ByteString
import okio.ByteString.Companion.toByteString

/**
 * Records the microphone as PCM16 mono 16 kHz and hands it over in 100 ms frames,
 * the format the Mac's phone link takes. Only runs while the app is in front.
 */
class MicStreamer(private val onFrame: (ByteString) -> Unit, private val onLevel: (Float) -> Unit) {
    private var job: Job? = null
    @Volatile private var recorder: AudioRecord? = null
    @Volatile private var drained: (() -> Unit)? = null

    /** Starts recording; `false` when the microphone could not be opened. Needs RECORD_AUDIO. */
    @SuppressLint("MissingPermission")
    fun start(scope: CoroutineScope): Boolean {
        if (job?.isActive == true) return true
        val minimum = AudioRecord.getMinBufferSize(Protocol.SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        if (minimum <= 0) return false
        val record = runCatching {
            AudioRecord(
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                Protocol.SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
                maxOf(minimum, Protocol.FRAME_BYTES * 4),
            )
        }.getOrNull() ?: return false
        if (record.state != AudioRecord.STATE_INITIALIZED) {
            record.release()
            return false
        }
        runCatching { record.startRecording() }.onFailure {
            record.release()
            return false
        }
        recorder = record
        job = scope.launch(Dispatchers.IO) { pump(record) }
        return true
    }

    /** Stops recording; [then] runs once the last frame has been handed over. */
    fun stop(then: () -> Unit) {
        val record = recorder
        if (record == null) {
            then()
            return
        }
        drained = then
        runCatching { record.stop() }
        job = null
    }

    private fun CoroutineScope.pump(record: AudioRecord) {
        val frame = ByteArray(Protocol.FRAME_BYTES)
        var filled = 0
        try {
            while (isActive) {
                val read = record.read(frame, filled, frame.size - filled)
                if (read <= 0) break
                filled += read
                if (filled == frame.size) {
                    onLevel(Levels.peak(frame, filled))
                    onFrame(frame.toByteString(0, filled))
                    filled = 0
                }
            }
            if (filled > 0) onFrame(frame.toByteString(0, filled))
        } finally {
            record.release()
            if (recorder === record) recorder = null
            onLevel(0f)
            drained?.invoke()
            drained = null
        }
    }
}

/** Pure helpers for the level meter. */
object Levels {
    /** The loudest sample of PCM16 little-endian bytes, from 0 to 1. */
    fun peak(bytes: ByteArray, length: Int): Float {
        var peak = 0
        var index = 0
        while (index + 1 < length) {
            val sample = (bytes[index].toInt() and 0xFF) or (bytes[index + 1].toInt() shl 8)
            peak = maxOf(peak, kotlin.math.abs(sample.toShort().toInt()))
            index += 2
        }
        return (peak / 32768f).coerceIn(0f, 1f)
    }
}
