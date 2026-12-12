//! The audio track of a video file on Windows, through Media Foundation's
//! Source Reader (part of Windows, the counterpart of macOS `afconvert`):
//! decoded, downmixed and resampled by Windows to 16 kHz mono 16-bit PCM and
//! streamed into a WAV file, so even an hour of video stays small in memory.

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION,
    MFAudioFormat_PCM, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFSTARTUP_NOSOCKET,
    MFShutdown, MFStartup,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

/// The rate the audio is converted to, as dictation uses.
pub const RATE: u32 = 16_000;

/// A 44-byte header of a 16-bit mono PCM WAV file holding `data_bytes`.
pub fn wav_header(rate: u32, data_bytes: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data_bytes.saturating_add(36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

/// Media Foundation, started for one conversion and shut down after it.
struct Session;

impl Session {
    fn start() -> windows::core::Result<Session> {
        // SAFETY: joining the MTA on this worker thread; S_FALSE (already
        // joined) is fine. MFStartup is paired with MFShutdown in Drop.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;
        }
        Ok(Session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: paired with the MFStartup above.
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn pcm_type() -> windows::core::Result<IMFMediaType> {
    // SAFETY: setting attributes on a fresh media type.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 2)?;
        Ok(t)
    }
}

/// Writes the first audio track of `input` to `output` as 16 kHz mono WAV.
/// Returns the number of samples; an error names the failing step only.
pub fn extract_wav(input: &Path, output: &Path, cancelled: &dyn Fn() -> bool) -> Result<u64, String> {
    let _session = Session::start().map_err(|e| format!("Media Foundation is unavailable ({})", e.code()))?;
    let mut file = std::fs::File::create(output).map_err(|e| format!("could not create the audio file: {e}"))?;
    file.write_all(&wav_header(RATE, 0)).map_err(|e| e.to_string())?;
    let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    let mut data_bytes: u64 = 0;
    // SAFETY: COM calls on interfaces this function owns; each buffer is
    // unlocked right after its bytes are copied.
    unsafe {
        // The Source Reader decodes and inserts Windows' resampler itself.
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(input.as_os_str()), None)
            .map_err(|_| "the file could not be opened as audio or video".to_owned())?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).map_err(|e| e.code().to_string())?;
        reader.SetStreamSelection(stream, true).map_err(|_| "the file has no audio track".to_owned())?;
        let wanted = pcm_type().map_err(|e| e.code().to_string())?;
        reader
            .SetCurrentMediaType(stream, None, &wanted)
            .map_err(|_| "the audio track could not be decoded".to_owned())?;
        loop {
            if cancelled() {
                return Err("cancelled".into());
            }
            let mut flags = 0u32;
            let mut sample = None;
            reader
                .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                .map_err(|_| "the audio track could not be read".to_owned())?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            let Some(sample) = sample else { continue };
            let buffer = sample.ConvertToContiguousBuffer().map_err(|e| e.code().to_string())?;
            let mut data = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut data, None, Some(&mut len)).map_err(|e| e.code().to_string())?;
            let bytes = std::slice::from_raw_parts(data, len as usize);
            let written = file.write_all(bytes);
            let _ = buffer.Unlock();
            written.map_err(|e| format!("could not write the audio file: {e}"))?;
            data_bytes += u64::from(len);
        }
    }
    let size = u32::try_from(data_bytes).map_err(|_| "the audio track is longer than a WAV file holds".to_owned())?;
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    file.write_all(&wav_header(RATE, size)).map_err(|e| e.to_string())?;
    if data_bytes == 0 {
        return Err("the file has no readable audio".into());
    }
    Ok(data_bytes / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_describes_16_bit_mono_pcm() {
        let h = wav_header(RATE, 32_000);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(h[4..8].try_into().unwrap()), 32_036);
        assert_eq!(u16::from_le_bytes(h[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(h[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(h[40..44].try_into().unwrap()), 32_000);
    }

    /// A one-second 44.1 kHz stereo tone goes through Media Foundation and
    /// comes out as one second of 16 kHz mono that the WAV decoder reads.
    #[test]
    fn a_stereo_file_becomes_16_khz_mono() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("tone.wav");
        let rate = 44_100u32;
        let mut pcm = Vec::new();
        for i in 0..rate {
            let v = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12_000.0) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let mut head = wav_header(rate, pcm.len() as u32);
        head[22..24].copy_from_slice(&2u16.to_le_bytes());
        head[28..32].copy_from_slice(&(rate * 4).to_le_bytes());
        head[32..34].copy_from_slice(&4u16.to_le_bytes());
        std::fs::write(&input, [head.as_slice(), &pcm].concat()).unwrap();
        let output = dir.path().join("out.wav");
        let samples = extract_wav(&input, &output, &|| false).unwrap();
        assert!((15_500..=16_500).contains(&samples), "{samples} samples");
        let (info, decoded) = crate::wav::decode_wav(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!((info.channels, info.sample_rate), (1, RATE));
        assert_eq!(decoded.len() as u64, samples);
        assert!(decoded.iter().any(|s| s.unsigned_abs() > 4_000), "the tone survived");
    }

    /// Encodes `pcm` (44.1 kHz mono) as AAC in an MP4 file with the Sink Writer.
    fn write_mp4(path: &Path, pcm: &[i16]) {
        use windows::Win32::Media::MediaFoundation::{
            MFAudioFormat_AAC, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
        };
        let _session = Session::start().unwrap();
        let rate = 44_100u32;
        // SAFETY: COM calls on interfaces this test owns.
        unsafe {
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, None).unwrap();
            let aac = MFCreateMediaType().unwrap();
            aac.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
            aac.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).unwrap();
            aac.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
            aac.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).unwrap();
            aac.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000).unwrap();
            let stream = writer.AddStream(&aac).unwrap();
            let input = MFCreateMediaType().unwrap();
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).unwrap();
            input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).unwrap();
            input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).unwrap();
            input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate).unwrap();
            input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1).unwrap();
            input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 2).unwrap();
            input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * 2).unwrap();
            writer.SetInputMediaType(stream, &input, None).unwrap();
            writer.BeginWriting().unwrap();
            let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32).unwrap();
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength(bytes.len() as u32).unwrap();
            let sample = MFCreateSample().unwrap();
            sample.AddBuffer(&buffer).unwrap();
            sample.SetSampleTime(0).unwrap();
            sample.SetSampleDuration(i64::from(pcm.len() as u32) * 10_000_000 / i64::from(rate)).unwrap();
            writer.WriteSample(stream, &sample).unwrap();
            writer.Finalize().unwrap();
        }
    }

    /// An AAC track in an MP4 container, as a phone video carries its sound.
    #[test]
    fn the_audio_of_an_mp4_is_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("clip.mp4");
        let pcm: Vec<i16> = (0..88_200u32)
            .map(|i| ((i as f32 * 300.0 * std::f32::consts::TAU / 44_100.0).sin() * 10_000.0) as i16)
            .collect();
        write_mp4(&input, &pcm);
        let output = dir.path().join("out.wav");
        let samples = extract_wav(&input, &output, &|| false).unwrap();
        assert!((31_000..=33_500).contains(&samples), "{samples} samples for two seconds");
        let (info, decoded) = crate::wav::decode_wav(&std::fs::read(&output).unwrap()).unwrap();
        assert_eq!((info.channels, info.sample_rate), (1, RATE));
        assert!(decoded.iter().any(|s| s.unsigned_abs() > 3_000), "the tone survived AAC");
    }

    #[test]
    fn a_file_without_audio_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("not-media.mp4");
        std::fs::write(&input, b"this is not a video").unwrap();
        assert!(extract_wav(&input, &dir.path().join("out.wav"), &|| false).is_err());
    }
}
