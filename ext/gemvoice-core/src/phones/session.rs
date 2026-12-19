//! One phone connection: TLS, the WebSocket upgrade (path and token are
//! checked before it is accepted) and then either a pairing exchange or a
//! link that drives dictations. Only codes and counts are logged: never
//! a token, a code, a name, an address or a transcript.

use std::io;
use std::net::{IpAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::{ServerConnection, StreamOwned};
use serde_json::json;
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use super::lock;
use super::protocol::{API_VERSION, ClientMessage, LINK_PATH, MAX_AUDIO, PAIR_PATH, ServerMessage, parse_client};
use super::registry::{PairError, PairedPhone};
use super::server::Shared;
use crate::debug_log;
use crate::engine::PhoneView;
use crate::platform::audio::RemoteMic;
use crate::state_machine::Phase;
use crate::storage::now_ms;

/// TLS plus the upgrade, and the pairing message, must arrive this fast.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a socket read waits before the loop gets control back.
const POLL: Duration = Duration::from_millis(20);
/// A link with nothing heard for this long is closed (phones ping every 15 s).
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// How often a link checks that its phone is still paired.
const REVOKE_CHECK: Duration = Duration::from_secs(1);

type Socket = WebSocket<StreamOwned<ServerConnection, TcpStream>>;

enum Route {
    Unknown,
    Pair,
    Link(PairedPhone),
}

fn refuse(status: StatusCode) -> ErrorResponse {
    let mut response = ErrorResponse::new(None);
    *response.status_mut() = status;
    response
}

fn bearer(request: &Request) -> Option<&str> {
    let value = request.headers().get("authorization")?.to_str().ok()?;
    value.strip_prefix("Bearer ").map(str::trim)
}

pub(super) fn serve(shared: &Arc<Shared>, tcp: TcpStream, peer: IpAddr) {
    let prepared = tcp.set_nonblocking(false).and_then(|()| {
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        tcp.set_write_timeout(Some(HANDSHAKE_TIMEOUT))
    });
    let Ok(connection) = ServerConnection::new(shared.tls.clone()) else {
        return;
    };
    if prepared.is_err() {
        return;
    }
    let mut route = Route::Unknown;
    let config = WebSocketConfig::default().max_message_size(Some(MAX_AUDIO * 2)).max_frame_size(Some(MAX_AUDIO * 2));
    let accepted = tungstenite::accept_hdr_with_config(
        StreamOwned::new(connection, tcp),
        |request: &Request, response: Response| match request.uri().path() {
            PAIR_PATH => {
                route = Route::Pair;
                Ok(response)
            }
            LINK_PATH => match bearer(request).and_then(|token| lock(&shared.registry).verify(token, now_ms())) {
                Some(phone) => {
                    route = Route::Link(phone);
                    Ok(response)
                }
                None => {
                    lock(&shared.limiter).fail(peer, now_ms());
                    debug_log::event("phones.refused", json!({ "reason": "token" }));
                    Err(refuse(StatusCode::UNAUTHORIZED))
                }
            },
            _ => Err(refuse(StatusCode::NOT_FOUND)),
        },
        Some(config),
    );
    let Ok(mut socket) = accepted else {
        return;
    };
    match route {
        Route::Pair => pair(shared, &mut socket, peer),
        Route::Link(phone) => {
            if socket.get_ref().sock.set_read_timeout(Some(POLL)).is_ok() {
                link(shared, &mut socket, &phone);
            }
        }
        Route::Unknown => {}
    }
    let _ = socket.close(None);
    let _ = socket.flush();
}

fn send(socket: &mut Socket, message: &ServerMessage) -> bool {
    socket.send(Message::text(message.to_json())).is_ok()
}

/// One `pair` message, one answer.
fn pair(shared: &Shared, socket: &mut Socket, peer: IpAddr) {
    let Ok(Message::Text(text)) = socket.read() else {
        return;
    };
    let Some(ClientMessage::Pair { code, name }) = parse_client(text.as_str()) else {
        send(socket, &ServerMessage::error("bad-request"));
        return;
    };
    let result = lock(&shared.registry).pair(&code, &name, now_ms());
    let answer = match result {
        Ok(paired) => {
            debug_log::event("phones.pair", json!({ "outcome": "paired", "id": paired.id }));
            ServerMessage::Paired { token: paired.token, id: paired.id, mac: shared.host.mac_name() }
        }
        Err(error) => {
            if error == PairError::WrongCode {
                lock(&shared.limiter).fail(peer, now_ms());
            }
            debug_log::event("phones.pair", json!({ "outcome": error.code() }));
            ServerMessage::error(error.code())
        }
    };
    send(socket, &answer);
}

/// A dictation this link started.
struct Dictation {
    session: u64,
    mic: RemoteMic,
    sent: Option<ServerMessage>,
}

enum Polled {
    Message(Message),
    Idle,
    Closed,
}

fn poll(socket: &mut Socket) -> Polled {
    match socket.read() {
        Ok(message) => Polled::Message(message),
        Err(tungstenite::Error::Io(e)) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
            Polled::Idle
        }
        Err(_) => Polled::Closed,
    }
}

/// The message for where the dictation stands, and whether it ended.
fn report(view: &PhoneView) -> (ServerMessage, bool) {
    let ended = !view.current || matches!(view.phase, Phase::Idle | Phase::Error);
    if ended {
        let error = view.error.clone();
        let ok = error.is_none() && view.result.is_some();
        let message = error.or_else(|| view.message.clone());
        (ServerMessage::Result { text: view.result.clone().unwrap_or_default(), message, ok }, true)
    } else {
        let state = ServerMessage::State {
            phase: view.phase.as_str().to_owned(),
            live: view.live,
            text: view.live_text.clone(),
            message: view.message.clone(),
        };
        (state, false)
    }
}

fn link(shared: &Shared, socket: &mut Socket, phone: &PairedPhone) {
    *lock(&shared.connected).entry(phone.id.clone()).or_default() += 1;
    debug_log::event("phones.link", json!({ "id": phone.id, "state": "open" }));
    let hello =
        ServerMessage::Hello { mac: shared.host.mac_name(), mode: shared.host.mode(), api_version: API_VERSION };
    let mut reason = "closed";
    let mut dictation: Option<Dictation> = None;
    let mut heard = Instant::now();
    let mut checked = Instant::now();
    let mut open = send(socket, &hello);
    while open {
        if shared.stop.load(std::sync::atomic::Ordering::Acquire) {
            reason = "stopped";
            break;
        }
        match poll(socket) {
            Polled::Closed => break,
            Polled::Idle => {}
            Polled::Message(message) => {
                heard = Instant::now();
                open = handle(shared, socket, message, &mut dictation);
            }
        }
        if heard.elapsed() >= IDLE_TIMEOUT {
            reason = "idle";
            break;
        }
        if checked.elapsed() >= REVOKE_CHECK {
            checked = Instant::now();
            if !lock(&shared.registry).contains(&phone.id) {
                reason = "revoked";
                break;
            }
        }
        if let Some(current) = dictation.as_mut() {
            let (message, ended) = report(&shared.host.view(current.session));
            if current.sent.as_ref() != Some(&message) {
                open &= send(socket, &message);
                current.sent = Some(message);
            }
            if ended {
                current.mic.close();
                dictation = None;
            }
        }
    }
    if let Some(current) = dictation {
        // A phone that went away mid-recording leaves nothing behind; a
        // transcription it already started still finishes on the Mac.
        if shared.host.view(current.session).phase == Phase::Recording {
            shared.host.cancel(current.session);
        }
        current.mic.close();
    }
    let mut connected = lock(&shared.connected);
    if let Some(count) = connected.get_mut(&phone.id) {
        *count -= 1;
        if *count == 0 {
            connected.remove(&phone.id);
        }
    }
    debug_log::event("phones.link", json!({ "id": phone.id, "state": "closed", "reason": reason }));
}

/// Handles one message; false when the link should close.
fn handle(shared: &Shared, socket: &mut Socket, message: Message, dictation: &mut Option<Dictation>) -> bool {
    match message {
        Message::Binary(bytes) => {
            if let Some(current) = dictation.as_ref() {
                current.mic.push_pcm16(&bytes);
            }
            true
        }
        Message::Text(text) => match parse_client(text.as_str()) {
            Some(ClientMessage::Ping) => send(socket, &ServerMessage::Pong),
            Some(ClientMessage::Start) if dictation.is_none() => {
                let mic = RemoteMic::new();
                match shared.host.start(mic.clone()) {
                    Some(session) => {
                        debug_log::event("phones.dictation", json!({ "session": session }));
                        *dictation = Some(Dictation { session, mic, sent: None });
                        true
                    }
                    None => send(socket, &ServerMessage::error("busy")),
                }
            }
            Some(ClientMessage::Start) => send(socket, &ServerMessage::error("busy")),
            Some(ClientMessage::Stop) => {
                if let Some(current) = dictation.as_ref() {
                    shared.host.stop(current.session);
                }
                true
            }
            Some(ClientMessage::Cancel) => {
                if let Some(current) = dictation.as_ref() {
                    shared.host.cancel(current.session);
                }
                true
            }
            Some(ClientMessage::Pair { .. }) | None => send(socket, &ServerMessage::error("bad-request")),
        },
        Message::Close(_) => false,
        _ => true,
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
