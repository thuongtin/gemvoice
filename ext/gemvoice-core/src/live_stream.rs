//! One live dictation session: connect, send the setup, stream PCM as it
//! arrives (buffered in order while the socket is still connecting), end
//! the audio and wait for the final transcript. The app's dictation worker
//! and the `gemvoice live` command both run this loop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::debug_log;
use crate::gemini::live::{LiveTranscript, Progress, ServerEvent, audio_frame, end_frame, parse_message, setup_frame};
use crate::gemini::live_socket::{LiveSocket, Polled};
use crate::gemini::{Client, GeminiError};
use crate::live_pcm::{PcmQueue, VoiceGate};
use crate::wav::SilenceGate;

/// TCP, TLS and WebSocket upgrade together.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// From the start of the session to `setupComplete`.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
/// From the end of the audio to the final transcript.
pub const FINAL_TIMEOUT: Duration = Duration::from_secs(10);
/// The server ends a session at 10 minutes; leave before it does.
const SESSION_LIMIT: Duration = Duration::from_secs(570);

/// What a session receives, in capture order.
pub enum Input<T> {
    /// 16 kHz mono PCM.
    Pcm(Vec<i16>),
    /// The audio is over; `T` travels with it (the app's whole recording,
    /// kept for the batch fallback).
    End(T),
}

/// Why a session stopped short of a final transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Cancelled, or every sender went away before the end.
    Cancelled,
    /// The live path failed; the code says why (never any server text).
    Fallback(&'static str),
}

impl From<GeminiError> for Stop {
    fn from(e: GeminiError) -> Stop {
        match e {
            GeminiError::Cancelled => Stop::Cancelled,
            e => Stop::Fallback(e.code()),
        }
    }
}

/// A finished session.
#[derive(Debug)]
pub struct Final {
    pub transcript: LiveTranscript,
    /// From the end of the audio to the final transcript.
    pub latency_ms: u64,
}

pub struct LiveStream<T> {
    rx: Receiver<Input<T>>,
    queue: PcmQueue,
    voice: VoiceGate,
    end: Option<T>,
    progress: Progress,
    started: Instant,
    /// Audio frames sent.
    pub frames: u64,
    /// Interim hypotheses received.
    pub interims: u64,
    /// How long to wait for the final after the end of the audio.
    pub final_timeout: Duration,
}

impl<T> LiveStream<T> {
    /// A session that sends audio only once it passes `gate` (or the
    /// recording ends, accepted by the same gate).
    pub fn new(rx: Receiver<Input<T>>, gate: SilenceGate) -> LiveStream<T> {
        LiveStream {
            rx,
            queue: PcmQueue::default(),
            voice: VoiceGate::new(gate),
            end: None,
            progress: Progress::default(),
            started: Instant::now(),
            frames: 0,
            interims: 0,
            final_timeout: FINAL_TIMEOUT,
        }
    }

    /// Runs the session with `vocabulary` and smart formatting on or off;
    /// `on_text` sees the transcript whenever its visible text changes.
    pub fn run(
        &mut self,
        client: &Client,
        vocabulary: &[String],
        smart: bool,
        cancel: &AtomicBool,
        mut on_text: impl FnMut(&LiveTranscript),
    ) -> Result<Final, Stop> {
        self.progress = Progress::new(smart);
        let connecting = Instant::now();
        let socket = client.connect_live(CONNECT_TIMEOUT).and_then(|mut socket| {
            socket.send(setup_frame(vocabulary, smart))?;
            Ok(socket)
        });
        debug_log::event(
            "live.connect",
            json!({
                "ok": socket.is_ok(),
                "ms": connecting.elapsed().as_millis() as u64,
                "error": socket.as_ref().err().map(GeminiError::code),
            }),
        );
        let mut socket = socket?;
        let result = self.stream(&mut socket, cancel, &mut on_text);
        socket.close();
        let latency_ms = result?;
        let transcript = std::mem::take(&mut self.progress.transcript);
        if transcript.committed().is_empty() {
            return Err(Stop::Fallback("empty_final"));
        }
        Ok(Final { transcript, latency_ms })
    }

    /// What arrived with the end of the audio, waiting for it if needed
    /// (after a failure while the user is still speaking). `None` when
    /// cancelled or dropped.
    pub fn wait_end(&mut self, cancel: &AtomicBool) -> Option<T> {
        while self.end.is_none() {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Input::End(end)) => self.end = Some(end),
                Ok(Input::Pcm(_)) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        self.end.take()
    }

    /// Moves everything sent so far into the queue.
    fn pull(&mut self) -> Result<(), Stop> {
        loop {
            match self.rx.try_recv() {
                Ok(Input::Pcm(pcm)) => {
                    self.voice.push(&pcm);
                    self.queue.push(&pcm);
                }
                Ok(Input::End(end)) => self.end = Some(end),
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) if self.end.is_none() => return Err(Stop::Cancelled),
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Streams until the transcript is final; the time from the end of the
    /// audio to the final transcript.
    fn stream(
        &mut self,
        socket: &mut LiveSocket,
        cancel: &AtomicBool,
        on_text: &mut impl FnMut(&LiveTranscript),
    ) -> Result<u64, Stop> {
        let mut ended = false;
        let mut end_seen = None;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(Stop::Cancelled);
            }
            self.pull()?;
            if self.end.is_some() && end_seen.is_none() {
                end_seen = Some(Instant::now());
            }
            if self.queue.overflowed() {
                return Err(Stop::Fallback("queue_overflow"));
            }
            if self.progress.setup && (self.voice.open() || self.end.is_some()) {
                while let Some(frame) = self.queue.frame() {
                    self.send_audio(socket, &frame)?;
                }
                if self.end.is_some() && !ended {
                    if let Some(rest) = self.queue.rest() {
                        self.send_audio(socket, &rest)?;
                    }
                    socket.send(end_frame())?;
                    let sent = Instant::now();
                    self.progress.end(sent);
                    debug_log::event(
                        "live.end",
                        json!({
                            "flush_us": end_seen.map(|at| sent.duration_since(at).as_micros()),
                            "hold_ms": self.progress.hold().as_millis(),
                            "settle_ms": crate::gemini::live::SETTLE.as_millis(),
                        }),
                    );
                    ended = true;
                }
            }
            match socket.poll()? {
                Polled::Text(text) => self.receive(&text, on_text)?,
                Polled::Idle => {}
                Polled::Closed(code) => {
                    debug_log::event("live.closed", json!({ "code": code }));
                    return Err(Stop::Fallback("closed"));
                }
            }
            let now = Instant::now();
            if self.progress.finished(now) {
                return Ok(self.progress.since_end(now).unwrap_or_default().as_millis() as u64);
            }
            // Audio queued while connecting is still being transcribed.
            if self.progress.since_end(now).is_some_and(|d| d >= self.final_timeout + self.progress.hold()) {
                return Err(Stop::Fallback("final_timeout"));
            }
            if !self.progress.setup && self.started.elapsed() >= SETUP_TIMEOUT {
                return Err(Stop::Fallback("setup_timeout"));
            }
            if self.started.elapsed() >= SESSION_LIMIT {
                return Err(Stop::Fallback("session_limit"));
            }
        }
    }

    fn send_audio(&mut self, socket: &mut LiveSocket, pcm: &[i16]) -> Result<(), Stop> {
        socket.send(audio_frame(pcm))?;
        self.progress.sent(pcm.len(), Instant::now());
        self.frames += 1;
        Ok(())
    }

    fn receive(&mut self, text: &str, on_text: &mut impl FnMut(&LiveTranscript)) -> Result<(), Stop> {
        let now = Instant::now();
        for event in parse_message(text)? {
            match event {
                ServerEvent::Interim(_) => self.interims += 1,
                // The server closes soon; the recording is still whole.
                ServerEvent::GoAway => return Err(Stop::Fallback("go_away")),
                _ => {}
            }
            if self.progress.apply(&event, now) {
                on_text(&self.progress.transcript);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_maps_cancel_apart_from_failures() {
        assert_eq!(Stop::from(GeminiError::Cancelled), Stop::Cancelled);
        assert_eq!(Stop::from(GeminiError::Timeout), Stop::Fallback("timeout"));
    }

    #[test]
    fn wait_end_takes_the_end_after_pcm_and_stops_when_dropped() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut stream = LiveStream::new(rx, SilenceGate::default());
        let cancel = AtomicBool::new(false);
        tx.send(Input::Pcm(vec![1, 2])).unwrap();
        tx.send(Input::End(42)).unwrap();
        assert_eq!(stream.wait_end(&cancel), Some(42));
        drop(tx);
        assert_eq!(stream.wait_end(&cancel), None);
        cancel.store(true, Ordering::Release);
        assert_eq!(stream.wait_end(&cancel), None);
    }
}
