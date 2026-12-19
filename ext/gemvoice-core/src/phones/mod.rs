//! The phone link: a paired Android phone is a microphone and a remote
//! dictation button for this computer. The phone streams PCM over a TLS
//! WebSocket (certificate pinned by the phone, token checked by us); the
//! computer runs its own dictation (Batch or Live, vocabulary, History,
//! paste into the focused field) and sends the state and the text back.
//! Off by default; it listens only on Tailscale and private LAN addresses.
//! See `docs/android/DESIGN.md`.

pub mod code;
pub mod limiter;
pub mod network;
pub mod protocol;
pub mod registry;
mod server;
mod session;
pub mod tls;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use qrcode::{EcLevel, QrCode};

use crate::engine::{Engine, PhoneView};
use crate::platform::audio::RemoteMic;
use crate::settings::DictationMode;
use crate::storage::now_ms;
use protocol::PairLink;
use registry::Registry;
use server::Server;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Writes `bytes` to `path` atomically, readable by the owner only.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let commit = || {
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        if let Ok(handle) = fs::File::open(dir) {
            let _ = handle.sync_all();
        }
        Ok(())
    };
    let result = commit();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// What the phone link needs from the dictation engine.
pub trait PhoneHost: Send + Sync {
    /// The computer's name, shown on the phone.
    fn mac_name(&self) -> String;
    /// `batch` or `live`.
    fn mode(&self) -> String;
    /// Starts a dictation fed by `mic`; its session, or `None` when busy.
    fn start(&self, mic: RemoteMic) -> Option<u64>;
    fn stop(&self, session: u64);
    fn cancel(&self, session: u64);
    fn view(&self, session: u64) -> PhoneView;
}

impl PhoneHost for &'static Engine {
    fn mac_name(&self) -> String {
        static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        NAME.get_or_init(computer_name).clone()
    }

    fn mode(&self) -> String {
        match self.settings().dictation_mode {
            DictationMode::Live => "live",
            DictationMode::Batch => "batch",
        }
        .to_owned()
    }

    fn start(&self, mic: RemoteMic) -> Option<u64> {
        self.phone_start(mic)
    }

    fn stop(&self, session: u64) {
        self.phone_stop(session);
    }

    fn cancel(&self, session: u64) {
        self.phone_cancel(session);
    }

    fn view(&self, session: u64) -> PhoneView {
        self.phone_view(session)
    }
}

/// The computer's user-facing name ("Ethan's MacBook"), else its host name.
pub fn computer_name() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    #[cfg(windows)]
    if let Some(name) = std::env::var_os("COMPUTERNAME").filter(|n| !n.is_empty()) {
        return name.to_string_lossy().into_owned();
    }
    "GemVoice".to_owned()
}

/// A paired phone as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneEntry {
    pub id: String,
    pub name: String,
    pub created_ms: i64,
    pub last_seen_ms: i64,
    pub connected: bool,
}

/// A QR code's modules, row by row (`true` is dark).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    pub fn encode(text: &str) -> Result<QrMatrix, String> {
        let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).map_err(|e| e.to_string())?;
        let modules = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
        Ok(QrMatrix { size: code.width(), modules })
    }
}

/// An open pairing window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingView {
    /// `ABCDE-FGHJK`.
    pub code: String,
    pub expires_ms: i64,
    /// The `gemvoice://pair` link the QR code carries.
    pub link: String,
    pub qr: QrMatrix,
}

/// The phone link as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonesStatus {
    pub enabled: bool,
    pub port: u16,
    /// Where phones can reach this computer now.
    pub addresses: Vec<SocketAddr>,
    pub error: Option<String>,
    pub phones: Vec<PhoneEntry>,
    pub pairing: Option<PairingView>,
}

/// The phone link service: the paired phones and, while on, the listener.
pub struct PhoneLink {
    dir: PathBuf,
    registry: Arc<Mutex<Registry>>,
    host: Arc<dyn PhoneHost>,
    server: Mutex<Option<Server>>,
    fingerprint: Mutex<Option<String>>,
    addresses: fn() -> Vec<IpAddr>,
}

impl PhoneLink {
    /// Loads the phones saved in `dir` and starts listening when on.
    pub fn new(dir: &Path, host: Arc<dyn PhoneHost>) -> PhoneLink {
        PhoneLink::with_addresses(dir, host, network::listen_addresses)
    }

    /// As [`PhoneLink::new`], listening on `addresses` (tests use loopback).
    pub fn with_addresses(dir: &Path, host: Arc<dyn PhoneHost>, addresses: fn() -> Vec<IpAddr>) -> PhoneLink {
        let link = PhoneLink {
            dir: dir.to_path_buf(),
            registry: Arc::new(Mutex::new(Registry::load(dir))),
            host,
            server: Mutex::new(None),
            fingerprint: Mutex::new(None),
            addresses,
        };
        if lock(&link.registry).file().enabled {
            let error = link.start_server().err();
            if let Some(error) = error {
                crate::debug_log::event("phones.start_failed", serde_json::json!({ "error": error }));
            }
        }
        link
    }

    fn start_server(&self) -> Result<(), String> {
        let mut server = lock(&self.server);
        if server.is_some() {
            return Ok(());
        }
        let identity = tls::Identity::load_or_create(&self.dir)?;
        let config = identity.server_config()?;
        let port = lock(&self.registry).file().port;
        let addresses = self.addresses;
        *server = Some(Server::start(self.registry.clone(), self.host.clone(), config, port, Box::new(addresses))?);
        *lock(&self.fingerprint) = Some(identity.fingerprint.clone());
        Ok(())
    }

    /// Turns the link on or off (saved).
    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        lock(&self.registry).set_enabled(enabled)?;
        if enabled {
            self.start_server()
        } else {
            lock(&self.server).take();
            Ok(())
        }
    }

    /// Where phones can reach this computer: the bound listeners, or, just
    /// after a start, the addresses about to be bound.
    fn reachable(&self, port: u16) -> Vec<SocketAddr> {
        let bound = lock(&self.server).as_ref().map(Server::bound).unwrap_or_default();
        if !bound.is_empty() {
            return bound;
        }
        (self.addresses)().into_iter().map(|ip| SocketAddr::new(ip, port)).collect()
    }

    fn pairing_view(&self, code: &str, expires_ms: i64) -> Result<PairingView, String> {
        let port = lock(&self.registry).file().port;
        let fingerprint = lock(&self.fingerprint).clone().ok_or("The phone link is off")?;
        let addresses = self.reachable(port);
        if addresses.is_empty() {
            return Err("No Wi-Fi, Ethernet or Tailscale address to listen on".to_owned());
        }
        let link = PairLink { addresses, code: code.to_owned(), fingerprint, name: self.host.mac_name() }.to_uri();
        let qr = QrMatrix::encode(&link)?;
        Ok(PairingView { code: code::display_code(code), expires_ms, link, qr })
    }

    /// Opens a pairing window (the link must be on).
    pub fn start_pairing(&self) -> Result<PairingView, String> {
        if lock(&self.server).is_none() {
            return Err("Turn the phone link on first".to_owned());
        }
        let pairing = lock(&self.registry).start_pairing(now_ms())?;
        self.pairing_view(&pairing.code, pairing.expires_ms)
    }

    pub fn cancel_pairing(&self) {
        lock(&self.registry).cancel_pairing();
    }

    /// Forgets a phone; its open link closes within a second.
    pub fn revoke(&self, id: &str) -> Result<bool, String> {
        lock(&self.registry).revoke(id)
    }

    pub fn status(&self) -> PhonesStatus {
        let (file, pairing) = {
            let mut registry = lock(&self.registry);
            let pairing = registry.pairing(now_ms()).map(|p| (p.code.clone(), p.expires_ms));
            (registry.file().clone(), pairing)
        };
        let server = lock(&self.server);
        let running = server.as_ref();
        let phones = file
            .phones
            .iter()
            .map(|p| PhoneEntry {
                id: p.id.clone(),
                name: p.name.clone(),
                created_ms: p.created_ms,
                last_seen_ms: p.last_seen_ms,
                connected: running.is_some_and(|s| s.is_connected(&p.id)),
            })
            .collect();
        let addresses = running.map(Server::bound).unwrap_or_default();
        let error = running.and_then(Server::error);
        drop(server);
        let pairing = pairing.and_then(|(code, expires)| self.pairing_view(&code, expires).ok());
        PhonesStatus { enabled: file.enabled, port: file.port, addresses, error, phones, pairing }
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
