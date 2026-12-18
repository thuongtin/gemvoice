//! The phone link listener. A supervisor thread binds one TCP listener per
//! address [`network::listen_addresses`] gives (rescanned every
//! [`RESCAN`], so a Tailscale or Wi-Fi change is followed) and drops the
//! ones that went away. Each accepted peer must be in the listener's own
//! kind of network and not locked out; it gets a thread for its TLS
//! WebSocket ([`super::session`]), at most [`MAX_CONNECTIONS`] at once.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;

use super::limiter::Limiter;
use super::network::{self, classify};
use super::registry::Registry;
use super::{PhoneHost, lock};
use crate::debug_log;
use crate::storage::now_ms;

/// How often the listen addresses are looked up again.
const RESCAN: Duration = Duration::from_secs(5);
/// Connections served at once (phones and pairing attempts together).
pub const MAX_CONNECTIONS: usize = 16;
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// What the listener threads and connections share.
pub(super) struct Shared {
    pub registry: Arc<Mutex<Registry>>,
    pub host: Arc<dyn PhoneHost>,
    pub tls: Arc<rustls::ServerConfig>,
    pub limiter: Mutex<Limiter>,
    pub connections: AtomicUsize,
    /// Paired phones with an open link, by id (count of links).
    pub connected: Mutex<HashMap<String, usize>>,
    pub bound: Mutex<Vec<SocketAddr>>,
    pub error: Mutex<Option<String>>,
    pub stop: AtomicBool,
}

/// Where the listener looks for its addresses (tests listen on loopback).
pub type Addresses = Box<dyn Fn() -> Vec<IpAddr> + Send>;

/// The running listener; dropping it closes every listener and link.
pub struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub(super) fn start(
        registry: Arc<Mutex<Registry>>,
        host: Arc<dyn PhoneHost>,
        tls: Arc<rustls::ServerConfig>,
        port: u16,
        addresses: Addresses,
    ) -> Result<Server, String> {
        let shared = Arc::new(Shared {
            registry,
            host,
            tls,
            limiter: Mutex::new(Limiter::default()),
            connections: AtomicUsize::new(0),
            connected: Mutex::new(HashMap::new()),
            bound: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            stop: AtomicBool::new(false),
        });
        let thread_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("gemvoice-phones".into())
            .spawn(move || supervise(&thread_shared, port, &addresses))
            .map_err(|_| "could not start the phone link".to_string())?;
        Ok(Server { shared, thread: Some(thread) })
    }

    /// The addresses listened on now.
    pub fn bound(&self) -> Vec<SocketAddr> {
        lock(&self.shared.bound).clone()
    }

    /// Why an address could not be bound, if one could not.
    pub fn error(&self) -> Option<String> {
        lock(&self.shared.error).clone()
    }

    /// Whether phone `id` has a link open.
    pub fn is_connected(&self, id: &str) -> bool {
        lock(&self.shared.connected).contains_key(id)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Listener {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

fn supervise(shared: &Arc<Shared>, port: u16, addresses: &Addresses) {
    let mut listeners: HashMap<IpAddr, Listener> = HashMap::new();
    let mut next_scan = Instant::now();
    while !shared.stop.load(Ordering::Acquire) {
        if Instant::now() >= next_scan {
            next_scan = Instant::now() + RESCAN;
            let wanted = addresses();
            let gone: Vec<IpAddr> = listeners.keys().filter(|ip| !wanted.contains(ip)).copied().collect();
            for ip in gone {
                if let Some(listener) = listeners.remove(&ip) {
                    listener.stop.store(true, Ordering::Release);
                    let _ = listener.thread.join();
                }
            }
            let mut error = None;
            let missing: Vec<IpAddr> = wanted.into_iter().filter(|ip| !listeners.contains_key(ip)).collect();
            for ip in missing {
                match bind(shared, ip, port) {
                    Ok(listener) => {
                        debug_log::event("phones.listen", json!({ "network": classify(ip).as_str() }));
                        listeners.insert(ip, listener);
                    }
                    Err(e) => {
                        debug_log::event(
                            "phones.bind_failed",
                            json!({ "network": classify(ip).as_str(), "kind": e.kind().to_string() }),
                        );
                        error = Some(match e.kind() {
                            std::io::ErrorKind::AddrInUse => format!("Port {port} is in use by another app"),
                            kind => format!("Could not listen on port {port} ({kind})"),
                        });
                    }
                }
            }
            *lock(&shared.error) = error;
            let mut bound: Vec<SocketAddr> = listeners.values().map(|l| l.address).collect();
            bound.sort();
            *lock(&shared.bound) = bound;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for listener in listeners.into_values() {
        listener.stop.store(true, Ordering::Release);
        let _ = listener.thread.join();
    }
}

fn bind(shared: &Arc<Shared>, ip: IpAddr, port: u16) -> std::io::Result<Listener> {
    let socket = TcpListener::bind((ip, port))?;
    socket.set_nonblocking(true)?;
    let address = socket.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let thread_shared = shared.clone();
    let thread = std::thread::Builder::new()
        .name("gemvoice-phones-accept".into())
        .spawn(move || accept_loop(&thread_shared, &socket, ip, &thread_stop))?;
    Ok(Listener { address, stop, thread })
}

fn accept_loop(shared: &Arc<Shared>, socket: &TcpListener, local: IpAddr, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) && !shared.stop.load(Ordering::Acquire) {
        let (stream, peer) = match socket.accept() {
            Ok(accepted) => accepted,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
            Err(_) => {
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
        };
        let refused = if !network::peer_allowed(local, peer.ip()) {
            Some("network")
        } else if lock(&shared.limiter).locked(peer.ip(), now_ms()) {
            Some("locked")
        } else if shared.connections.load(Ordering::Acquire) >= MAX_CONNECTIONS {
            Some("busy")
        } else {
            None
        };
        if let Some(reason) = refused {
            debug_log::event("phones.refused", json!({ "reason": reason, "network": classify(peer.ip()).as_str() }));
            continue;
        }
        shared.connections.fetch_add(1, Ordering::AcqRel);
        let connection = shared.clone();
        let spawned = std::thread::Builder::new().name("gemvoice-phone".into()).spawn(move || {
            super::session::serve(&connection, stream, peer.ip());
            connection.connections.fetch_sub(1, Ordering::AcqRel);
        });
        if spawned.is_err() {
            shared.connections.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
