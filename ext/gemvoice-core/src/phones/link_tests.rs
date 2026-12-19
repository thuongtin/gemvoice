//! End to end over loopback: a real listener, TLS pinned by fingerprint,
//! pairing, a link driving a dictation on a stand-in engine, a wrong token
//! and a revoked phone.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};

use super::code::sha256_hex;
use super::protocol::{LINK_PATH, PAIR_PATH, PairLink, ServerMessage};
use super::registry::PhonesFile;
use super::*;
use crate::state_machine::Phase;

/// A dictation engine that records what the link asked of it.
#[derive(Default)]
struct FakeHost {
    state: Mutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    session: u64,
    phase: Option<Phase>,
    result: Option<String>,
    message: Option<String>,
    mic: Option<RemoteMic>,
    stops: u32,
    cancels: u32,
}

impl PhoneHost for FakeHost {
    fn mac_name(&self) -> String {
        "Test Mac".into()
    }

    fn mode(&self) -> String {
        "batch".into()
    }

    fn start(&self, mic: RemoteMic) -> Option<u64> {
        let mut state = lock(&self.state);
        if state.phase == Some(Phase::Recording) {
            return None;
        }
        state.session += 1;
        state.phase = Some(Phase::Recording);
        state.result = None;
        state.message = None;
        state.mic = Some(mic);
        Some(state.session)
    }

    fn stop(&self, _: u64) {
        let mut state = lock(&self.state);
        state.stops += 1;
        state.phase = Some(Phase::Idle);
        state.result = Some("xin chao GemVoice".into());
        state.message = Some("Pasted".into());
    }

    fn cancel(&self, _: u64) {
        let mut state = lock(&self.state);
        state.cancels += 1;
        state.phase = Some(Phase::Idle);
        state.message = Some("Cancelled".into());
    }

    fn view(&self, session: u64) -> PhoneView {
        let state = lock(&self.state);
        PhoneView {
            current: state.session == session,
            phase: state.phase.unwrap_or(Phase::Idle),
            live: false,
            live_text: String::new(),
            message: state.message.clone(),
            error: None,
            result: state.result.clone(),
        }
    }
}

fn loopback() -> Vec<IpAddr> {
    vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]
}

/// Accepts only the certificate whose SHA-256 the pairing link carried.
#[derive(Debug)]
struct Pinned(String);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if sha256_hex(end_entity.as_ref()) == self.0 {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("pin".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, &algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, &algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

type Client = WebSocket<StreamOwned<ClientConnection, TcpStream>>;

fn connect(at: SocketAddr, pin: &str, path: &str, token: Option<&str>) -> Result<Client, tungstenite::Error> {
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(pin.to_owned())))
        .with_no_client_auth();
    let tcp = TcpStream::connect(at).expect("connect");
    tcp.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    let tls =
        ClientConnection::new(Arc::new(config), ServerName::try_from("gemvoice.local").expect("name")).expect("tls");
    let mut request = format!("wss://gemvoice.local:{}{path}", at.port()).into_client_request().expect("request");
    if let Some(token) = token {
        request.headers_mut().insert("authorization", format!("Bearer {token}").parse().expect("header"));
    }
    tungstenite::client::client(request, StreamOwned::new(tls, tcp)).map(|(socket, _)| socket).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => tungstenite::Error::ConnectionClosed,
    })
}

fn receive(client: &mut Client) -> ServerMessage {
    loop {
        match client.read().expect("message") {
            Message::Text(text) => return serde_json::from_str(text.as_str()).expect("server message"),
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn send(client: &mut Client, json: &str) {
    client.send(Message::text(json.to_owned())).expect("send");
}

fn wait_for(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn started(dir: &Path) -> (PhoneLink, Arc<FakeHost>) {
    let file = PhonesFile { enabled: true, port: 0, phones: Vec::new() };
    write_private(&dir.join("phones.json"), &serde_json::to_vec(&file).unwrap()).unwrap();
    let host = Arc::new(FakeHost::default());
    let link = PhoneLink::with_addresses(dir, host.clone(), loopback);
    wait_for(|| !link.status().addresses.is_empty());
    (link, host)
}

fn pair(link: &PhoneLink) -> (SocketAddr, String, String) {
    let pairing = link.start_pairing().expect("pairing");
    let parsed = PairLink::parse(&pairing.link).expect("link");
    assert_eq!(parsed.name, "Test Mac");
    let at = parsed.addresses[0];
    let mut client = connect(at, &parsed.fingerprint, PAIR_PATH, None).expect("pair socket");
    send(&mut client, &format!(r#"{{"type":"pair","code":"{}","name":"Pixel"}}"#, pairing.code.to_lowercase()));
    let ServerMessage::Paired { token, mac, .. } = receive(&mut client) else { panic!("not paired") };
    assert_eq!(mac, "Test Mac");
    assert!(token.starts_with("gvp_"));
    (at, parsed.fingerprint, token)
}

#[test]
fn a_paired_phone_dictates_and_gets_the_text_back() {
    let dir = tempfile::tempdir().unwrap();
    let (link, host) = started(dir.path());
    let (at, pin, token) = pair(&link);
    let status = link.status();
    assert_eq!(status.phones.len(), 1);
    assert!(status.pairing.is_none(), "a code is used once");
    let saved = std::fs::read_to_string(dir.path().join("phones.json")).unwrap();
    assert!(!saved.contains(&token), "only the token's hash is saved");

    let mut client = connect(at, &pin, LINK_PATH, Some(&token)).expect("link");
    assert!(matches!(receive(&mut client), ServerMessage::Hello { api_version: 1, .. }));
    wait_for(|| link.status().phones[0].connected);
    send(&mut client, r#"{"type":"ping"}"#);
    assert_eq!(receive(&mut client), ServerMessage::Pong);
    send(&mut client, r#"{"type":"start"}"#);
    assert!(matches!(receive(&mut client), ServerMessage::State { ref phase, .. } if phase == "recording"));
    client.send(Message::binary(vec![0u8; 3200])).expect("audio");
    send(&mut client, r#"{"type":"start"}"#);
    assert_eq!(receive(&mut client), ServerMessage::error("busy"));
    send(&mut client, r#"{"type":"stop"}"#);
    let result = receive(&mut client);
    assert_eq!(
        result,
        ServerMessage::Result { text: "xin chao GemVoice".into(), message: Some("Pasted".into()), ok: true }
    );
    {
        let state = lock(&host.state);
        assert_eq!(state.stops, 1);
        assert!(state.mic.as_ref().is_some_and(RemoteMic::is_closed), "the phone mic closes with the result");
    }

    // A phone that drops mid-recording cancels its dictation.
    send(&mut client, r#"{"type":"start"}"#);
    assert!(matches!(receive(&mut client), ServerMessage::State { .. }));
    drop(client);
    wait_for(|| lock(&host.state).cancels == 1);
}

#[test]
fn wrong_tokens_wrong_codes_and_revoked_phones_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (link, _host) = started(dir.path());
    let (at, pin, token) = pair(&link);

    let refused = connect(at, &pin, LINK_PATH, Some("gvp_wrong"));
    assert!(matches!(refused, Err(tungstenite::Error::Http(ref r)) if r.status() == 401));
    assert!(matches!(connect(at, &pin, "/other", None), Err(tungstenite::Error::Http(ref r)) if r.status() == 404));
    assert!(connect(at, &"0".repeat(64), LINK_PATH, Some(&token)).is_err(), "another certificate is refused");

    link.start_pairing().expect("pairing");
    let mut client = connect(at, &pin, PAIR_PATH, None).expect("pair socket");
    send(&mut client, r#"{"type":"pair","code":"00000-00000","name":"Intruder"}"#);
    assert_eq!(receive(&mut client), ServerMessage::error("pairing-code-wrong"));
    link.cancel_pairing();

    let mut client = connect(at, &pin, LINK_PATH, Some(&token)).expect("link");
    assert!(matches!(receive(&mut client), ServerMessage::Hello { .. }));
    let id = link.status().phones[0].id.clone();
    assert!(link.revoke(&id).unwrap());
    client.get_ref().sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let closed = loop {
        match client.read() {
            Ok(Message::Close(_)) | Err(_) => break true,
            Ok(_) => {}
        }
    };
    assert!(closed, "a revoked phone's link closes");
    assert!(matches!(connect(at, &pin, LINK_PATH, Some(&token)), Err(tungstenite::Error::Http(_))));
}

#[test]
fn the_link_stays_off_until_turned_on_and_restarts_with_the_same_certificate() {
    let dir = tempfile::tempdir().unwrap();
    let file = PhonesFile { port: 0, ..PhonesFile::default() };
    write_private(&dir.path().join("phones.json"), &serde_json::to_vec(&file).unwrap()).unwrap();
    let host = Arc::new(FakeHost::default());
    let link = PhoneLink::with_addresses(dir.path(), host.clone(), loopback);
    assert!(!link.status().enabled, "off by default");
    assert!(link.start_pairing().is_err());
    link.set_enabled(true).unwrap();
    wait_for(|| !link.status().addresses.is_empty());
    let first = lock(&link.fingerprint).clone();
    assert!(first.is_some());
    drop(link);
    let again = PhoneLink::with_addresses(dir.path(), host, loopback);
    assert!(again.status().enabled, "the switch is saved");
    assert_eq!(*lock(&again.fingerprint), first, "phones keep their pin across restarts");
    again.set_enabled(false).unwrap();
    assert!(again.status().addresses.is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["phones.json", "phone-link-key.der"] {
            let mode = std::fs::metadata(dir.path().join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }
}

#[test]
fn qr_codes_hold_the_link() {
    let qr = QrMatrix::encode("gemvoice://pair?v=1").unwrap();
    assert_eq!(qr.modules.len(), qr.size * qr.size);
    assert!(qr.modules.iter().any(|&m| m) && qr.modules.iter().any(|&m| !m));
}

#[test]
fn fingerprints_match_the_certificate() {
    let identity = tls::Identity::generate().unwrap();
    assert_eq!(identity.fingerprint, sha256_hex(identity.cert_der()));
}
