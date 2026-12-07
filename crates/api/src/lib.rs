//! Control APIs (ADR 0012): the native API (HTTP + WebSocket, JSON) and, later in Phase 5,
//! the compat API (HTTP and TCP of the reference, `docs/specs/api-compat.md`).
//!
//! Everything runs on a tokio runtime of its own (`vma-api`, two threads). The APIs never
//! touch the state: they send [`Command`](vma_engine::Command)s (source `Api`, journaled like
//! the UI's) and read the snapshot `vma-control` publishes. A port that cannot be opened is
//! reported in [`ApiStatus`]; VMA runs on without it.

mod automate;
pub mod compat;
pub mod guests;
mod native;
pub mod pictures;
mod tally;
pub mod web;
pub mod web_state;

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::sync::{oneshot, watch};
use vma_engine::{Command, CommandId, CommandSender, Outcome, SendError, Source, StateReader};

pub use tally::{TallyLight, tally};

/// Reads a meter of the mixer: before and after fader, `None` for an input without sound
/// ([`vma_engine::AudioMeters::read`]). Given to the API by [`Api::set_levels`].
pub type Levels = std::sync::Arc<
    dyn Fn(vma_engine::Level) -> Option<[vma_engine::MeterReading; 2]> + Send + Sync,
>;

/// How often the state is looked at for changes (events, tally).
const STATE_POLL: Duration = Duration::from_millis(10);

/// Where the APIs listen (`None`: off). ADR 0012 § 3: this machine only by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiConfig {
    pub native: Option<SocketAddr>,
    pub compat_http: Option<SocketAddr>,
    pub compat_tcp: Option<SocketAddr>,
}

/// Ports (`phase-5.md` Q5): native, and the reference's HTTP.
pub const NATIVE_PORT: u16 = 8090;
pub const COMPAT_HTTP_PORT: u16 = 8088;
pub const COMPAT_TCP_PORT: u16 = 8099;

impl Default for ApiConfig {
    fn default() -> Self {
        ApiSettings::default().config()
    }
}

/// What the operator sets (Réglages → API de contrôle), kept in VMA's `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ApiSettings {
    /// Reachable from other machines (0.0.0.0): no password in the compat protocol.
    pub network: bool,
    pub native_port: u16,
    pub compat_http_port: u16,
    pub compat_tcp_port: u16,
}

impl Default for ApiSettings {
    fn default() -> Self {
        Self {
            network: false,
            native_port: NATIVE_PORT,
            compat_http_port: COMPAT_HTTP_PORT,
            compat_tcp_port: COMPAT_TCP_PORT,
        }
    }
}

impl ApiSettings {
    /// Where the servers listen.
    pub fn config(&self) -> ApiConfig {
        let host = if self.network {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        let at = |port| Some(SocketAddr::from((host, port)));
        ApiConfig {
            native: at(self.native_port),
            compat_http: at(self.compat_http_port),
            compat_tcp: at(self.compat_tcp_port),
        }
    }
}

/// What became of a server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ServerStatus {
    #[default]
    Off,
    Listening(SocketAddr),
    /// Its port could not be opened: why.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApiStatus {
    pub native: ServerStatus,
    pub compat_http: ServerStatus,
    pub compat_tcp: ServerStatus,
}

impl ApiStatus {
    /// Each server with what it is, as the Réglages show them.
    pub fn servers(&self) -> [(&'static str, &ServerStatus); 3] {
        [
            ("API compat TCP", &self.compat_tcp),
            ("API compat HTTP", &self.compat_http),
            ("API native", &self.native),
        ]
    }

    /// A port could not be opened.
    pub fn any_failed(&self) -> bool {
        self.servers()
            .iter()
            .any(|(_, s)| matches!(s, ServerStatus::Failed(_)))
    }
}

/// Why the APIs could not start at all.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("the API runtime could not start: {0}")]
    Runtime(#[from] std::io::Error),
}

/// What every connection shares.
#[derive(Clone)]
pub(crate) struct Shared {
    pub(crate) commands: CommandSender,
    pub(crate) state: StateReader,
    /// The state's version, as soon as it changes.
    pub(crate) versions: watch::Receiver<u64>,
    /// Number of the next automate's connection (ADR 0020).
    pub(crate) automate_ids: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// The mixer's meters, for the automates (none without sound).
    pub(crate) levels: std::sync::Arc<std::sync::OnceLock<Levels>>,
    /// The automates' pictures (none without a render engine).
    pub(crate) pictures: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<pictures::Pictures>>>,
    /// The stream clock the engine dates the match's clocks on (the web controller shows
    /// them).
    pub(crate) stream: std::sync::Arc<std::sync::OnceLock<vma_clock::StreamClock>>,
}

impl Shared {
    /// The stream clock now (0 without one).
    pub(crate) fn stream_ns(&self) -> u64 {
        self.stream.get().map_or(0, vma_clock::StreamClock::now)
    }
}

/// The running APIs; dropped, they stop.
pub struct Api {
    runtime: Option<tokio::runtime::Runtime>,
    status: ApiStatus,
    shared: Shared,
    /// The guests' server (ADR 0019), if started.
    guests: Option<std::sync::Arc<std::sync::Mutex<ServerStatus>>>,
    /// The web controller (ADR 0022), if started.
    web: Option<std::sync::Arc<std::sync::Mutex<ServerStatus>>>,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api").field("status", &self.status).finish()
    }
}

impl Api {
    pub fn start(
        config: &ApiConfig,
        commands: CommandSender,
        state: StateReader,
    ) -> Result<Self, ApiError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vma-api")
            .enable_io()
            .enable_time()
            .build()?;
        let (version_tx, versions) = watch::channel(state.load().version);
        let watched = state.clone();
        runtime.spawn(async move {
            let mut every = tokio::time::interval(STATE_POLL);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                every.tick().await;
                let version = watched.load().version;
                version_tx.send_if_modified(|v| std::mem::replace(v, version) != version);
                if version_tx.is_closed() {
                    // Nobody listens: keep the task cheap, the runtime stops with VMA.
                    every.reset_after(Duration::from_millis(250));
                }
            }
        });
        let shared = Shared {
            commands,
            state,
            versions,
            automate_ids: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1)),
            levels: std::sync::Arc::new(std::sync::OnceLock::new()),
            pictures: std::sync::Arc::new(std::sync::OnceLock::new()),
            stream: std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        let mut status = ApiStatus::default();
        if let Some(address) = config.native {
            status.native = serve(&runtime, address, native::router(shared.clone()));
        }
        if let Some(address) = config.compat_http {
            status.compat_http = serve(&runtime, address, compat::router(shared.clone()));
        }
        if let Some(address) = config.compat_tcp {
            status.compat_tcp = match runtime.block_on(compat::tcp::bind(address)) {
                Ok(listener) => {
                    let bound = listener.local_addr().unwrap_or(address);
                    runtime.spawn(compat::tcp::serve(listener, shared.clone()));
                    tracing::info!(%bound, "compat TCP API listening");
                    ServerStatus::Listening(bound)
                }
                Err(e) => {
                    tracing::warn!(%address, error = %e, "compat TCP port not opened");
                    ServerStatus::Failed(format!("{address} : {e}"))
                }
            };
        }
        Ok(Self {
            runtime: Some(runtime),
            status,
            shared,
            guests: None,
            web: None,
        })
    }

    /// The stream clock of the engine (the match's clocks). Once: later calls are ignored.
    pub fn set_stream_clock(&self, clock: vma_clock::StreamClock) {
        let _ = self.shared.stream.set(clock);
    }

    /// Starts the web controller (ADR 0022) if `settings` serve; `tls`: its certificate when
    /// HTTPS is asked (the guests' one). What became of it: [`Self::web_status`].
    pub fn start_web(
        &mut self,
        settings: &web::WebSettings,
        tls: Option<std::sync::Arc<tokio_rustls::rustls::ServerConfig>>,
    ) {
        let status = std::sync::Arc::new(std::sync::Mutex::new(ServerStatus::Off));
        self.web = Some(std::sync::Arc::clone(&status));
        if !settings.serves() {
            return;
        }
        let images = std::sync::Arc::new(web_state::Images::default());
        if let Some(pictures) = self.shared.pictures.get() {
            pictures::Pictures::serve_web(pictures, std::sync::Arc::clone(&images));
        }
        let shared = web::WebShared {
            shared: self.shared.clone(),
            settings: std::sync::Arc::new(settings.clone()),
            images,
        };
        let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, settings.port));
        if let Some(runtime) = &self.runtime {
            runtime.spawn(web::run(address, shared, tls, status));
        }
    }

    /// What the web controller is (`Off` while closed).
    pub fn web_status(&self) -> ServerStatus {
        self.web.as_ref().map_or(ServerStatus::Off, |s| {
            s.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    pub fn status(&self) -> &ApiStatus {
        &self.status
    }

    /// The mixer's meters, which the automates may follow (ADR 0020 § 6). Once: later calls
    /// are ignored.
    pub fn set_levels(&self, levels: Levels) {
        let _ = self.shared.levels.set(levels);
    }

    /// The engine's readings of the Program and the inputs, which the automates may follow in
    /// a shared file (ADR 0020 § 5). Once: later calls are ignored.
    pub fn set_pictures(&self, source: std::sync::Arc<dyn pictures::PictureSource>) {
        let _ = self
            .shared
            .pictures
            .set(pictures::Pictures::new(source, self.shared.state.clone()));
    }

    /// Starts the guests' server (ADR 0019 § 2): it listens on `config.address` while a guest
    /// has a link, and hands the guests' offers to their `doors`. Its certificate is read (or
    /// made) now: if it cannot be, the server stays `Failed` with why.
    pub fn start_guests(
        &mut self,
        config: &guests::GuestServerConfig,
        doors: vma_engine::GuestDoors,
    ) -> Result<(), guests::GuestServerError> {
        let tls = match guests::tls_config(&config.tls) {
            Ok(tls) => std::sync::Arc::new(tls),
            Err(e) => {
                let failed = ServerStatus::Failed(e.to_string());
                self.guests = Some(std::sync::Arc::new(std::sync::Mutex::new(failed)));
                return Err(e);
            }
        };
        let status = std::sync::Arc::new(std::sync::Mutex::new(ServerStatus::Off));
        if let Some(runtime) = &self.runtime {
            runtime.spawn(guests::run(
                config.address,
                tls,
                self.shared.state.clone(),
                self.shared.versions.clone(),
                doors,
                std::sync::Arc::clone(&status),
            ));
        }
        self.guests = Some(status);
        Ok(())
    }

    /// What the guests' server is (`Off` while no guest has a link, or not started).
    pub fn guest_status(&self) -> ServerStatus {
        self.guests.as_ref().map_or(ServerStatus::Off, |s| {
            s.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        if let Some(pictures) = self.shared.pictures.get() {
            pictures.stop();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

/// How long a command may take to be applied before its caller is told so.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// Why a command sent by an API was not applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RunError {
    #[error("{0}")]
    Send(SendError),
    #[error("{0}")]
    Rejected(String),
    #[error("the engine did not answer in time")]
    Timeout,
    #[error("the engine stopped")]
    Stopped,
}

/// Sends `command` (source `Api`) and waits for the engine's outcome.
pub(crate) async fn run(shared: &Shared, command: Command) -> Result<CommandId, RunError> {
    run_as(shared, Source::Api, command).await
}

/// Sends `command` from `source` and waits for the engine's outcome.
pub(crate) async fn run_as(
    shared: &Shared,
    source: Source,
    command: Command,
) -> Result<CommandId, RunError> {
    let (tx, rx) = oneshot::channel();
    shared
        .commands
        .send_then(source, command, move |id, outcome: &Outcome| {
            let _ = tx.send((id, outcome.clone()));
        })
        .map_err(RunError::Send)?;
    match tokio::time::timeout(REPLY_TIMEOUT, rx).await {
        Ok(Ok((id, Outcome::Ok))) => Ok(id),
        Ok(Ok((_, Outcome::Rejected(reason)))) => Err(RunError::Rejected(reason)),
        Ok(Err(_)) => Err(RunError::Stopped),
        Err(_) => Err(RunError::Timeout),
    }
}

/// Opens `address` and serves `router` on it.
fn serve(
    runtime: &tokio::runtime::Runtime,
    address: SocketAddr,
    router: axum::Router,
) -> ServerStatus {
    match runtime.block_on(tokio::net::TcpListener::bind(address)) {
        Ok(listener) => {
            let bound = listener.local_addr().unwrap_or(address);
            runtime.spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    tracing::error!(%bound, error = %e, "API server stopped");
                }
            });
            tracing::info!(%bound, "API listening");
            ServerStatus::Listening(bound)
        }
        Err(e) => {
            tracing::warn!(%address, error = %e, "API port not opened");
            ServerStatus::Failed(format!("{address} : {e}"))
        }
    }
}
