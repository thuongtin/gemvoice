//! Settings reads small snapshots, never model contents. File operations
//! run off the UI executor, including catalog inspection and removal.
use gemvoice_core::tiny::PACKS;
use nsh_core::prelude::*;

use crate::{engine, off_main};

#[derive(Debug, Clone, JsObject)]
pub struct TinyLanguage {
    pub code: String,
    pub name: String,
    pub native_name: String,
}

#[derive(Debug, Clone, JsObject)]
pub struct TinyPack {
    pub id: String,
    pub bytes: f64,
    pub languages: Vec<TinyLanguage>,
}

#[derive(Debug, Clone, JsObject)]
pub struct TinyStatus {
    pub active: Option<String>,
    pub error: Option<String>,
    pub done: f64,
    pub total: f64,
    pub disk: f64,
    pub installed: Vec<String>,
    pub incomplete: Vec<String>,
    pub recovery: bool,
}

/// Offline language packs and the latest failed recording.
#[module]
pub struct GemVoiceTiny;

#[module]
impl GemVoiceTiny {
    /// Available packs, without consulting the network.
    pub fn catalog() -> Vec<TinyPack> {
        PACKS
            .iter()
            .map(|p| TinyPack {
                id: p.id.clone(),
                bytes: p.bytes as f64,
                languages: p
                    .languages
                    .iter()
                    .map(|[code, name, native]| TinyLanguage {
                        code: code.clone(),
                        name: name.clone(),
                        native_name: native.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Local installed files, disk usage and download progress.
    pub async fn status() -> Result<TinyStatus, String> {
        off_main(|| {
            let state = engine().tiny().status();
            TinyStatus {
                active: state.progress.active,
                error: state.progress.error,
                done: state.progress.done as f64,
                total: state.progress.total as f64,
                disk: state.disk as f64,
                installed: state.installed,
                incomplete: state.incomplete,
                recovery: state.recovery,
            }
        })
        .await
    }

    /// Start an explicit download by catalog id.
    pub fn download(id: String) -> Result<(), String> {
        engine().tiny().download(&id)
    }

    /// Cancel the current transfer.
    pub fn cancel() {
        engine().tiny().cancel();
    }

    /// Delete a language pack and evict the in-memory model.
    pub async fn remove(id: String) -> Result<(), String> {
        off_main(move || engine().tiny().delete(&id)).await?
    }

    /// Show the saved WAV in its local folder.
    pub async fn show_recovery() -> Result<(), String> {
        off_main(|| {
            let path = engine().tiny().recovery_path();
            if !path.is_file() {
                return Err("No saved recording".into());
            }
            #[cfg(windows)]
            let opener = "explorer.exe";
            #[cfg(not(windows))]
            let opener = "/usr/bin/open";
            std::process::Command::new(opener)
                .arg(path.parent().expect("recovery directory"))
                .spawn()
                .map(|_| ())
                .map_err(|_| "Could not show the recording folder".to_owned())
        })
        .await?
    }
}
