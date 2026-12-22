//! The Live API transport: one WebSocket per dictation over TCP (loopback
//! test servers) or rustls (the real API). The key travels only in the
//! `x-goog-api-key` header: no URL carries it, so no log line can.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::WebSocket;
use tungstenite::{HandshakeError, Message};

use super::error::{GeminiError, from_http};
use super::live::LIVE_PATH;

/// How long a socket read waits before the session loop gets control back.
pub const POLL: Duration = Duration::from_millis(20);

/// A TCP or TLS byte stream.
pub enum Transport {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Transport {
    fn tcp(&self) -> &TcpStream {
        match self {
            Transport::Plain(tcp) => tcp,
            Transport::Tls(tls) => &tls.sock,
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(tcp) => tcp.read(buf),
            Transport::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(tcp) => tcp.write(buf),
            Transport::Tls(tls) => tls.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(tcp) => tcp.flush(),
            Transport::Tls(tls) => tls.flush(),
        }
    }
}

/// What one poll of the socket gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Polled {
    /// A text (or UTF-8 binary) message.
    Text(String),
    /// Nothing within [`POLL`].
    Idle,
    /// The server closed the socket, with its close code when it sent one.
    Closed(Option<u16>),
}

/// An open Live WebSocket.
pub struct LiveSocket {
    socket: WebSocket<Transport>,
}

fn tls_config() -> Result<Arc<ClientConfig>, GeminiError> {
    static CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
                .with_safe_default_protocol_versions()
                .map(|builder| Arc::new(builder.with_root_certificates(roots).with_no_client_auth()))
                .map_err(|e| e.to_string())
        })
        .clone()
        .map_err(GeminiError::Network)
}

/// The WebSocket URL of `base_url` (`https://host` gives `wss://host/...`).
pub fn live_url(base_url: &str) -> Result<String, GeminiError> {
    let (scheme, rest) = base_url
        .split_once("://")
        .ok_or_else(|| GeminiError::InvalidRequest("the API base URL has no scheme".into()))?;
    let ws = match scheme {
        "https" => "wss",
        "http" => "ws",
        _ => return Err(GeminiError::InvalidRequest("the API base URL is neither http nor https".into())),
    };
    Ok(format!("{ws}://{}{LIVE_PATH}", rest.trim_end_matches('/')))
}

fn io_error(e: io::Error) -> GeminiError {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => GeminiError::Timeout,
        _ => GeminiError::Network(e.kind().to_string()),
    }
}

fn ws_error(e: tungstenite::Error) -> GeminiError {
    match e {
        tungstenite::Error::Io(e) => io_error(e),
        tungstenite::Error::Http(response) => {
            let body = response.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            from_http(response.status().as_u16(), &body)
        }
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => {
            GeminiError::Network("connection closed".into())
        }
        tungstenite::Error::Tls(_) => GeminiError::Network("TLS failure".into()),
        other => GeminiError::Network(format!("websocket: {}", ws_kind(&other))),
    }
}

/// A short, text-free name for a WebSocket error.
fn ws_kind(e: &tungstenite::Error) -> &'static str {
    match e {
        tungstenite::Error::Capacity(_) => "capacity",
        tungstenite::Error::Protocol(_) => "protocol",
        tungstenite::Error::WriteBufferFull(_) => "write buffer full",
        tungstenite::Error::Utf8(_) => "utf8",
        tungstenite::Error::Url(_) => "url",
        tungstenite::Error::HttpFormat(_) => "http format",
        _ => "other",
    }
}

/// The time left until `deadline`; `None` once it has passed.
fn remaining(deadline: Instant) -> Option<Duration> {
    Some(deadline.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero())
}

/// Connects to the first address that answers. Each one gets an equal share
/// of the time left, so a dead route (often IPv6) cannot use all of it.
fn connect_any(addresses: &[SocketAddr], deadline: Instant) -> Result<TcpStream, GeminiError> {
    let mut error = GeminiError::Network("no address for the API host".into());
    for (index, address) in addresses.iter().enumerate() {
        let left = remaining(deadline).ok_or(GeminiError::Timeout)?;
        let share = left / u32::try_from(addresses.len() - index).unwrap_or(u32::MAX);
        match TcpStream::connect_timeout(address, share.max(Duration::from_millis(1))) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => error = io_error(e),
        }
    }
    Err(error)
}

impl LiveSocket {
    /// Connects and upgrades within `timeout`. Reads then poll every [`POLL`].
    pub fn connect(base_url: &str, key: &str, timeout: Duration) -> Result<LiveSocket, GeminiError> {
        let url = live_url(base_url)?;
        let mut request = url.as_str().into_client_request().map_err(ws_error)?;
        let header = HeaderValue::from_str(key).map_err(|_| GeminiError::InvalidKey("malformed key".into()))?;
        request.headers_mut().insert("x-goog-api-key", header);
        let uri = request.uri().clone();
        let host = uri.host().ok_or_else(|| GeminiError::InvalidRequest("the API URL has no host".into()))?;
        let secure = uri.scheme_str() == Some("wss");
        let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
        let deadline = Instant::now() + timeout;
        let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(io_error)?.collect();
        let tcp = connect_any(&addresses, deadline)?;
        let left = remaining(deadline).ok_or(GeminiError::Timeout)?;
        tcp.set_nodelay(true).map_err(io_error)?;
        tcp.set_read_timeout(Some(left)).map_err(io_error)?;
        tcp.set_write_timeout(Some(left)).map_err(io_error)?;
        let transport = if secure {
            let name = ServerName::try_from(host.to_owned())
                .map_err(|_| GeminiError::InvalidRequest("the API host is not a valid name".into()))?;
            let connection = ClientConnection::new(tls_config()?, name)
                .map_err(|_| GeminiError::Network("TLS setup failed".into()))?;
            Transport::Tls(Box::new(StreamOwned::new(connection, tcp)))
        } else {
            Transport::Plain(tcp)
        };
        let (socket, _) = tungstenite::client::client_with_config(request, transport, None).map_err(|e| match e {
            HandshakeError::Failure(e) => ws_error(e),
            HandshakeError::Interrupted(_) => GeminiError::Timeout,
        })?;
        socket.get_ref().tcp().set_read_timeout(Some(POLL)).map_err(io_error)?;
        Ok(LiveSocket { socket })
    }

    /// Sends one text message.
    pub fn send(&mut self, text: String) -> Result<(), GeminiError> {
        self.socket.send(Message::text(text)).map_err(ws_error)
    }

    /// Waits up to [`POLL`] for the next message.
    pub fn poll(&mut self) -> Result<Polled, GeminiError> {
        match self.socket.read() {
            Ok(Message::Text(text)) => Ok(Polled::Text(text.as_str().to_owned())),
            Ok(Message::Binary(bytes)) => {
                Ok(String::from_utf8(bytes.to_vec()).map(Polled::Text).unwrap_or(Polled::Idle))
            }
            Ok(Message::Close(frame)) => Ok(Polled::Closed(frame.map(|f| u16::from(f.code)))),
            Ok(_) => Ok(Polled::Idle),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                Ok(Polled::Idle)
            }
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => Ok(Polled::Closed(None)),
            Err(e) => Err(ws_error(e)),
        }
    }

    /// Best-effort close; errors only mean the peer is already gone.
    pub fn close(mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_dead_first_address_does_not_stop_the_connection() {
        let live = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead = {
            let closed = TcpListener::bind("127.0.0.1:0").unwrap();
            closed.local_addr().unwrap()
        };
        let good = live.local_addr().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        assert_eq!(connect_any(&[dead, good], deadline).unwrap().peer_addr().unwrap(), good);
        assert!(connect_any(&[dead], deadline).is_err());
        assert!(connect_any(&[], deadline).is_err());
        assert!(matches!(connect_any(&[good], Instant::now()), Err(GeminiError::Timeout)));
    }
}
