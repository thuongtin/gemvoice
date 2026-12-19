package com.thuongtin.gemvoice.audio

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import androidx.core.content.ContextCompat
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
 * [onFailure] runs (on a worker thread) when the microphone stops delivering audio
 * by itself, not when [stop] ended it.
 */
class MicStreamer(
    private val context: Context,
    private val onFrame: (ByteString) -> Unit,
    private val onLevel: (Float) -> Unit,
    private val onFailure: () -> Unit,
) {
    private var job: Job? = null
    @Volatile private var recorder: AudioRecord? = null
    @Volatile private var drained: (() -> Unit)? = null

    /** Starts recording; `false` without the RECORD_AUDIO permission or when the microphone could not be opened. */
    fun start(scope: CoroutineScope): Boolean {
        if (job?.isActive == true) return true
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) return false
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
        var failed = false
        try {
            while (isActive) {
                val read = record.read(frame, filled, frame.size - filled)
                if (read <= 0) {
                    // After stop() the recorder runs dry; before it, an error code or no data means the microphone failed.
                    failed = drained == null && isActive
                    break
                }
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
            if (failed) onFailure()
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
