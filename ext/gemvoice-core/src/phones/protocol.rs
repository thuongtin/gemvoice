//! The phone link's wire format: JSON text messages tagged by `type`,
//! binary messages carrying PCM16 little-endian mono 16 kHz audio, and the
//! pairing link the Mac shows as a QR code.
//!
//! `/v1/pair` takes one `pair` message and answers `paired` or `error`.
//! `/v1/link` needs `Authorization: Bearer <token>`; the Mac greets with
//! `hello`, then the phone sends `start`, audio, `stop` (or `cancel`) and
//! the Mac reports `state` while it works and one `result` at the end.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

/// Bumped on an incompatible change of the messages below.
pub const API_VERSION: u32 = 1;
/// The listener's default port.
pub const DEFAULT_PORT: u16 = 47832;
pub const PAIR_PATH: &str = "/v1/pair";
pub const LINK_PATH: &str = "/v1/link";
/// Longest text message a phone may send.
pub const MAX_TEXT: usize = 1024;
/// Longest audio message a phone may send (1 s of PCM16 at 16 kHz).
pub const MAX_AUDIO: usize = 32_000;

/// What a phone sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Pair { code: String, name: String },
    Start,
    Stop,
    Cancel,
    Ping,
}

/// What the Mac sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ServerMessage {
    /// The phone is paired; the token is shown this once.
    Paired {
        token: String,
        id: String,
        mac: String,
    },
    Hello {
        mac: String,
        mode: String,
        api_version: u32,
    },
    /// The dictation's phase (`recording`, `transcribing`, `pasting`), the
    /// Live words so far and a message to show.
    State {
        phase: String,
        live: bool,
        text: String,
        message: Option<String>,
    },
    /// The dictation ended: its text (empty when nothing was transcribed)
    /// and what happened, as the Mac's HUD says it.
    Result {
        text: String,
        message: Option<String>,
        ok: bool,
    },
    Error {
        code: String,
    },
    Pong,
}

impl ServerMessage {
    pub fn error(code: &str) -> ServerMessage {
        ServerMessage::Error { code: code.to_owned() }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| r#"{"type":"error","code":"internal"}"#.into())
    }
}

/// Reads a phone's text message.
pub fn parse_client(text: &str) -> Option<ClientMessage> {
    if text.len() > MAX_TEXT {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// What the QR code carries: where to reach the Mac, the one-time code and
/// the SHA-256 of the listener's certificate, which the phone pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairLink {
    pub addresses: Vec<SocketAddr>,
    pub code: String,
    pub fingerprint: String,
    pub name: String,
}

const SCHEME: &str = "gemvoice://pair?";

impl PairLink {
    /// `gemvoice://pair?v=1&a=<addresses>&c=<code>&f=<sha256>&n=<name>`.
    pub fn to_uri(&self) -> String {
        let addresses = self.addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(",");
        format!(
            "{SCHEME}v={API_VERSION}&a={}&c={}&f={}&n={}",
            encode(&addresses),
            encode(&self.code),
            encode(&self.fingerprint),
            encode(&self.name)
        )
    }

    /// Reads a link back; `None` when it is not a complete version 1 link.
    pub fn parse(uri: &str) -> Option<PairLink> {
        let query = uri.strip_prefix(SCHEME)?;
        let (mut version, mut addresses, mut code, mut fingerprint, mut name) = (None, None, None, None, None);
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=')?;
            let value = decode(value)?;
            match key {
                "v" => version = Some(value),
                "a" => addresses = Some(value),
                "c" => code = Some(value),
                "f" => fingerprint = Some(value),
                "n" => name = Some(value),
                _ => {}
            }
        }
        if version? != API_VERSION.to_string() {
            return None;
        }
        let addresses = addresses?.split(',').map(|a| a.parse().ok()).collect::<Option<Vec<SocketAddr>>>()?;
        let fingerprint = fingerprint?;
        let valid_fingerprint = fingerprint.len() == 64 && fingerprint.bytes().all(|b| b.is_ascii_hexdigit());
        (!addresses.is_empty() && valid_fingerprint).then_some(PairLink {
            addresses,
            code: code?,
            fingerprint,
            name: name.unwrap_or_default(),
        })
    }
}

/// Percent-encodes everything but RFC 3986's unreserved characters.
fn encode(value: &str) -> String {
    use std::fmt::Write as _;
    value.bytes().fold(String::with_capacity(value.len()), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

fn decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn messages_use_the_documented_shape() {
        assert_eq!(
            parse_client(r#"{"type":"pair","code":"ABCDE-FGHJK","name":"Pixel"}"#),
            Some(ClientMessage::Pair { code: "ABCDE-FGHJK".into(), name: "Pixel".into() })
        );
        assert_eq!(parse_client(r#"{"type":"start"}"#), Some(ClientMessage::Start));
        assert_eq!(parse_client(r#"{"type":"launch"}"#), None);
        assert_eq!(parse_client(&format!(r#"{{"type":"ping","pad":"{}"}}"#, "x".repeat(MAX_TEXT))), None);
        assert_eq!(
            ServerMessage::Hello { mac: "M5".into(), mode: "live".into(), api_version: 1 }.to_json(),
            r#"{"type":"hello","mac":"M5","mode":"live","apiVersion":1}"#
        );
        assert_eq!(
            ServerMessage::Result { text: "Xin chào".into(), message: Some("Pasted".into()), ok: true }.to_json(),
            r#"{"type":"result","text":"Xin chào","message":"Pasted","ok":true}"#
        );
        assert_eq!(ServerMessage::error("busy").to_json(), r#"{"type":"error","code":"busy"}"#);
    }

    #[test]
    fn a_link_reads_back() {
        let link = PairLink {
            addresses: vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 68, 1, 2)), DEFAULT_PORT),
                SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 1)), DEFAULT_PORT),
            ],
            code: "ABCDEFGHJK".into(),
            fingerprint: "ab".repeat(32),
            name: "Ethan's Mac & co".into(),
        };
        let uri = link.to_uri();
        assert!(uri.starts_with("gemvoice://pair?v=1&a=100.68.1.2%3A47832%2C%5Bfd7a%3A115c"));
        assert_eq!(PairLink::parse(&uri), Some(link));
        assert_eq!(PairLink::parse("gemvoice://pair?v=2&a=1.2.3.4%3A1&c=A&f=00"), None);
        assert_eq!(PairLink::parse("https://example.com/?v=1"), None);
    }

    proptest! {
        #[test]
        fn links_round_trip(
            ips in proptest::collection::vec(any::<[u8; 4]>(), 1..4),
            port in 1u16..,
            code in "[0-9A-Z]{10}",
            fingerprint in "[0-9a-f]{64}",
            name in "\\PC{0,40}",
        ) {
            let link = PairLink {
                addresses: ips.into_iter().map(|ip| SocketAddr::new(IpAddr::V4(ip.into()), port)).collect(),
                code, fingerprint, name,
            };
            prop_assert_eq!(PairLink::parse(&link.to_uri()), Some(link));
        }

        #[test]
        fn any_text_parses_or_is_refused(text in "\\PC{0,200}") {
            let _ = parse_client(&text);
            let _ = PairLink::parse(&format!("{SCHEME}{text}"));
        }
    }
}
