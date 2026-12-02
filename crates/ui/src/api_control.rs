//! The control APIs as the window runs them (ADR 0012): started with VMA, started again when
//! their settings change (Réglages → API de contrôle), and the guests' server likewise
//! (Réglages → Invités à distance, ADR 0019); settings kept in `settings.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use vma_api::guests::GuestSettings;
use vma_api::{Api, ApiSettings, ApiStatus};
use vma_engine::{CommandSender, StateReader};

use crate::switcher::ApiView;

/// What `settings.json` holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    api: ApiSettings,
    guests: GuestSettings,
    /// The global keyboard shortcuts (`raccourcis.md`); absent: VMA's own of a first start.
    #[serde(skip_serializing_if = "Option::is_none")]
    shortcuts: Option<Vec<vma_engine::Shortcut>>,
}

/// The APIs and their settings.
pub struct ApiControl {
    api: Option<Api>,
    settings: ApiSettings,
    guest_settings: GuestSettings,
    shortcuts: Option<Vec<vma_engine::Shortcut>>,
    /// `settings.json` of VMA's folder.
    path: PathBuf,
    /// `false`: `--no-api`.
    enabled: bool,
    commands: CommandSender,
    state: StateReader,
    status: ApiStatus,
    /// The doors of the guests (ADR 0019): the guests' server runs on the APIs' runtime,
    /// even with `--no-api` (it is no control API).
    guests: Option<vma_engine::GuestDoors>,
    /// What the guests' server is, read at each view.
    guest_status: vma_api::ServerStatus,
    /// This machine's address on its network, for the guests' links (unless the provided
    /// certificate's name is set).
    local_host: String,
    /// The mixer's meters and the engine's pictures, for the automates (ADR 0020 § 5–6).
    levels: Option<vma_api::Levels>,
    pictures: Option<std::sync::Arc<dyn vma_api::pictures::PictureSource>>,
}

impl std::fmt::Debug for ApiControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiControl")
            .field("settings", &self.settings)
            .field("guest_settings", &self.guest_settings)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl ApiControl {
    /// Reads the settings of `path` and starts the APIs (unless `enabled` is `false`), and
    /// the guests' server if `guests` (its self-signed certificate kept next to `path`); the
    /// automates may follow `levels` and `pictures`.
    pub fn start(
        path: PathBuf,
        enabled: bool,
        commands: CommandSender,
        state: StateReader,
        guests: Option<vma_engine::GuestDoors>,
        levels: Option<vma_api::Levels>,
        pictures: Option<std::sync::Arc<dyn vma_api::pictures::PictureSource>>,
    ) -> Self {
        let settings = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            .unwrap_or_default();
        let mut control = Self {
            api: None,
            settings: settings.api,
            guest_settings: settings.guests,
            shortcuts: settings.shortcuts.map(|list| {
                list.into_iter()
                    .filter(vma_engine::Shortcut::is_valid)
                    .take(vma_engine::MAX_SHORTCUTS)
                    .collect()
            }),
            path,
            enabled,
            commands,
            state,
            status: ApiStatus::default(),
            guests,
            guest_status: vma_api::ServerStatus::Off,
            local_host: local_address(),
            levels,
            pictures,
        };
        control.restart();
        control
    }

    fn restart(&mut self) {
        // The old servers close their ports before the new ones open them.
        drop(self.api.take());
        self.status = ApiStatus::default();
        if !self.enabled && self.guests.is_none() {
            return;
        }
        let config = if self.enabled {
            self.settings.config()
        } else {
            vma_api::ApiConfig {
                native: None,
                compat_http: None,
                compat_tcp: None,
            }
        };
        match Api::start(&config, self.commands.clone(), self.state.clone()) {
            Ok(mut api) => {
                self.status = api.status().clone();
                if let Some(levels) = &self.levels {
                    api.set_levels(std::sync::Arc::clone(levels));
                }
                if let Some(pictures) = &self.pictures {
                    api.set_pictures(std::sync::Arc::clone(pictures));
                }
                if let Some(doors) = &self.guests {
                    let dir = self.path.parent().map(PathBuf::from).unwrap_or_default();
                    let config = vma_api::guests::GuestServerConfig {
                        address: std::net::SocketAddr::from((
                            std::net::Ipv4Addr::UNSPECIFIED,
                            vma_api::guests::GUEST_PORT,
                        )),
                        tls: self.guest_settings.tls(dir),
                    };
                    if let Err(e) = api.start_guests(&config, doors.clone()) {
                        tracing::error!(error = %e, "guests' server not started");
                    }
                }
                self.api = Some(api);
            }
            Err(e) => tracing::error!(error = %e, "control APIs not started"),
        }
    }

    /// New settings: saved, then the APIs started again with them.
    pub fn apply(&mut self, settings: ApiSettings) {
        self.settings = settings;
        self.save();
        self.restart();
    }

    /// New settings for the guests' server: saved, then it is started again with them (the
    /// control APIs too: they share its runtime). Guests already live stay: their media do
    /// not go through this server.
    pub fn apply_guests(&mut self, settings: GuestSettings) {
        self.guest_settings = settings;
        self.save();
        self.restart();
    }

    /// The global keyboard shortcuts (a first start: VMA's own).
    pub fn shortcuts(&self) -> Vec<vma_engine::Shortcut> {
        self.shortcuts
            .clone()
            .unwrap_or_else(vma_engine::default_shortcuts)
    }

    /// The global shortcuts changed: saved (nothing restarts).
    pub fn apply_shortcuts(&mut self, shortcuts: Vec<vma_engine::Shortcut>) {
        self.shortcuts = Some(shortcuts);
        self.save();
    }

    fn save(&self) {
        let text = serde_json::to_vec_pretty(&Settings {
            api: self.settings,
            guests: self.guest_settings.clone(),
            shortcuts: self.shortcuts.clone(),
        });
        let saved = text
            .map_err(std::io::Error::other)
            .and_then(|bytes| vma_project::write_atomic(&self.path, &bytes, false));
        if let Err(e) = saved {
            tracing::warn!(error = %e, "API settings not saved");
        }
    }

    /// Where the native API listens, if it does.
    pub fn native_address(&self) -> Option<std::net::SocketAddr> {
        match &self.status.native {
            vma_api::ServerStatus::Listening(address) => Some(*address),
            _ => None,
        }
    }

    pub fn view(&mut self) -> ApiView<'_> {
        self.guest_status = self
            .api
            .as_ref()
            .map_or(vma_api::ServerStatus::Off, Api::guest_status);
        ApiView {
            settings: self.settings,
            status: &self.status,
            enabled: self.enabled,
            guests: &self.guest_status,
            guest_settings: &self.guest_settings,
            guest_host: self.guest_settings.link_host().unwrap_or(&self.local_host),
        }
    }
}

/// This machine's address on the network it reaches others by: the local end of a UDP socket
/// "connected" to a public address (nothing is sent). `localhost` without a network.
fn local_address() -> String {
    std::net::UdpSocket::bind(("0.0.0.0", 0))
        .and_then(|socket| {
            socket.connect(("192.0.2.1", 9))?;
            socket.local_addr()
        })
        .map(|a| a.ip())
        .ok()
        .filter(|ip| !ip.is_unspecified())
        .map_or_else(|| "localhost".to_owned(), |ip| ip.to_string())
}
