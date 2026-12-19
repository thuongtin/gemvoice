package com.thuongtin.gemvoice.audio

import org.junit.Assert.assertEquals
import org.junit.Test

class LevelsTest {
    @Test
    fun peakOfLittleEndianSamples() {
        assertEquals(0f, Levels.peak(ByteArray(8), 8))
        // 0x4000 = 16384 and 0x8000 = -32768 (full scale).
        assertEquals(0.5f, Levels.peak(byteArrayOf(0x00, 0x40, 0x00, 0x00), 4))
        assertEquals(1f, Levels.peak(byteArrayOf(0x00, 0x40, 0x00, 0x80.toByte()), 4))
        // A trailing odd byte is not half a sample.
        assertEquals(0f, Levels.peak(byteArrayOf(0x00, 0x00, 0x7F), 3))
    }
}
