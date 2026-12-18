//! The `GemVoicePhones` module: Settings turns the phone link on or off,
//! shows the pairing QR code and lists, and forgets, paired phones. The
//! link itself lives in `gemvoice_core::phones`.

use std::sync::{Arc, OnceLock};

use gemvoice_core::phones::{PairingView, PhoneEntry, PhoneHost, PhoneLink, PhonesStatus};
use gemvoice_core::storage::Store;
use nsh_core::prelude::*;

use crate::{engine, off_main};

static LINK: OnceLock<PhoneLink> = OnceLock::new();

/// The phone link, loaded (and listening, when on) on first use.
fn link() -> &'static PhoneLink {
    LINK.get_or_init(|| {
        let host: Arc<dyn PhoneHost> = Arc::new(engine());
        PhoneLink::new(&Store::default_dir(), host)
    })
}

/// Starts the listener at launch when the link was left on.
pub(crate) fn start() {
    link();
}

/// A paired phone.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// Paired at, in milliseconds since 1970.
    pub paired_ms: f64,
    /// Last connected at, in milliseconds since 1970 (0 when never).
    pub seen_ms: f64,
    /// It has a link open now.
    pub connected: bool,
}

impl From<&PhoneEntry> for Phone {
    fn from(p: &PhoneEntry) -> Self {
        Phone {
            id: p.id.clone(),
            name: p.name.clone(),
            paired_ms: p.created_ms as f64,
            seen_ms: p.last_seen_ms as f64,
            connected: p.connected,
        }
    }
}

/// An open pairing window and its QR code.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct Pairing {
    /// `ABCDE-FGHJK`, for typing on the phone.
    pub code: String,
    pub expires_ms: f64,
    /// The `gemvoice://pair` link the QR code holds.
    pub link: String,
    /// Modules per side.
    pub qr_size: u32,
    /// The modules row by row, `1` dark and `0` light.
    pub qr: String,
}

impl From<&PairingView> for Pairing {
    fn from(p: &PairingView) -> Self {
        Pairing {
            code: p.code.clone(),
            expires_ms: p.expires_ms as f64,
            link: p.link.clone(),
            qr_size: p.qr.size as u32,
            qr: p.qr.modules.iter().map(|&dark| if dark { '1' } else { '0' }).collect(),
        }
    }
}

/// The phone link as Settings shows it.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct PhonesInfo {
    pub enabled: bool,
    pub port: u32,
    /// `address:port` phones can reach, Tailscale first.
    pub addresses: Vec<String>,
    pub error: Option<String>,
    pub phones: Vec<Phone>,
    pub pairing: Option<Pairing>,
}

impl From<&PhonesStatus> for PhonesInfo {
    fn from(s: &PhonesStatus) -> Self {
        PhonesInfo {
            enabled: s.enabled,
            port: u32::from(s.port),
            addresses: s.addresses.iter().map(ToString::to_string).collect(),
            error: s.error.clone(),
            phones: s.phones.iter().map(Phone::from).collect(),
            pairing: s.pairing.as_ref().map(Pairing::from),
        }
    }
}

/// Pairs Android phones that dictate through this computer.
#[module]
pub struct GemVoicePhones;

#[module]
impl GemVoicePhones {
    /// The link's state, paired phones and the open pairing window.
    pub async fn status() -> Result<PhonesInfo, String> {
        off_main(|| PhonesInfo::from(&link().status())).await
    }

    /// Turns the link on (listening on Tailscale and private LAN addresses
    /// only) or off.
    pub async fn set_enabled(on: bool) -> Result<PhonesInfo, String> {
        off_main(move || {
            link().set_enabled(on)?;
            Ok(PhonesInfo::from(&link().status()))
        })
        .await?
    }

    /// Opens a five-minute pairing window with a new one-time code.
    pub async fn start_pairing() -> Result<Pairing, String> {
        off_main(|| link().start_pairing().map(|p| Pairing::from(&p))).await?
    }

    /// Closes the pairing window; the code stops working.
    pub fn cancel_pairing() {
        link().cancel_pairing();
    }

    /// Forgets a phone; its open link closes.
    pub async fn forget(id: String) -> Result<(), String> {
        off_main(move || link().revoke(&id).map(|_| ())).await?
    }
}
