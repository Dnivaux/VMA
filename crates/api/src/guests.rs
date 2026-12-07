//! The guests' server (ADR 0019 § 2, 7, 8): the only port of VMA open on the network for
//! guests, apart from the control APIs. HTTPS only, and only while a guest has a link:
//!
//! - `POST /whip/<link>` (or `POST /whip` with `Authorization: Bearer <link>`), body
//!   `application/sdp`: the guest's offer, left at its door; `201 Created` with the answer and
//!   the session's `Location`. A session already live: `409`; an unknown or revoked link:
//!   `404`; an offer we cannot answer: `400` with why.
//! - `DELETE /whip/<link>/<session>`: the guest leaves.
//! - `POST /whep/<link>` (or `POST /whep` with a bearer link): the guest's offer to receive
//!   its return (the Program and its mix-minus, ADR 0019 § 4), the same answers; `DELETE
//!   /whep/<link>/<session>` ends it.
//! - No trickle ICE: `PATCH` gets `405` (RFC 9725 allows it).
//! - `GET /invite/<link>`: the guest's page (`guest_page/`, embedded): camera and microphone
//!   by WHIP, the show by WHEP. Strict headers: nothing but this server, no referrer (the
//!   link never leaves in one), nothing cached.
//!
//! A link is never logged nor written: requests are logged by their input only.
//! The certificate is the operator's, or one VMA makes once and keeps (self-signed: the
//! guest's browser warns once).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, State as Extract};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls;
use vma_engine::{GuestDoors, GuestRefusal, InputSpec, StateReader};

use crate::ServerStatus;

/// Default port of the guests' server.
pub const GUEST_PORT: u16 = 8443;
/// Longest offer accepted.
const MAX_OFFER: usize = 64 * 1024;
/// How long an offer waits for `vma-io`'s answer (gathering included).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(12);
/// A TLS handshake not done in this long is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Files of the certificate VMA makes for itself (in its folder).
pub const CERT_FILE: &str = "guest-cert.pem";
const KEY_FILE: &str = "guest-key.pem";

/// Where the guests' server listens and with which certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestServerConfig {
    pub address: SocketAddr,
    pub tls: GuestTls,
}

/// The certificate of the guests' server (ADR 0019, question A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestTls {
    /// Made by VMA on first use and kept in `dir` (the key readable by its owner only).
    SelfSigned { dir: PathBuf },
    /// The operator's: a certificate chain and its private key, in PEM.
    Provided { cert: PathBuf, key: PathBuf },
}

/// What the operator sets for the guests' server (Réglages → Invités à distance), kept in
/// VMA's `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GuestSettings {
    /// The operator's certificate rather than VMA's self-signed one.
    pub provided: bool,
    /// Its chain (the server's certificate first) and its private key, in PEM; kept when
    /// `provided` is off, for the next time.
    pub cert: PathBuf,
    pub key: PathBuf,
    /// The name the links give with a provided certificate: one it is made for
    /// (`vma.example.org`), that leads to this machine. Empty: this machine's address.
    pub host: String,
}

impl GuestSettings {
    /// The certificate to serve; VMA's own is kept in `dir`.
    pub fn tls(&self, dir: PathBuf) -> GuestTls {
        if self.provided {
            GuestTls::Provided {
                cert: self.cert.clone(),
                key: self.key.clone(),
            }
        } else {
            GuestTls::SelfSigned { dir }
        }
    }

    /// The name the links give instead of this machine's address, if any.
    pub fn link_host(&self) -> Option<&str> {
        let host = self.host.trim();
        (self.provided && !host.is_empty()).then_some(host)
    }

    /// Whether they can be applied: a provided certificate needs both of its files.
    pub fn is_complete(&self) -> bool {
        !self.provided || !(self.cert.as_os_str().is_empty() || self.key.as_os_str().is_empty())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GuestServerError {
    #[error("certificate {path}: {error}")]
    Certificate { path: PathBuf, error: String },
    #[error("TLS: {0}")]
    Tls(String),
}

/// The server's TLS settings from `tls` (a self-signed certificate made if there is none).
pub fn tls_config(tls: &GuestTls) -> Result<rustls::ServerConfig, GuestServerError> {
    let (cert, key) = match tls {
        GuestTls::SelfSigned { dir } => self_signed(dir)?,
        GuestTls::Provided { cert, key } => (cert.clone(), key.clone()),
    };
    use rustls_pki_types::pem::PemObject as _;
    let certificate_error =
        |path: &Path, error: &dyn std::fmt::Display| GuestServerError::Certificate {
            path: path.to_owned(),
            error: error.to_string(),
        };
    let chain = rustls_pki_types::CertificateDer::pem_file_iter(&cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|e| certificate_error(&cert, &e))?;
    if chain.is_empty() {
        return Err(certificate_error(&cert, &"no certificate in the file"));
    }
    let key_der = rustls_pki_types::PrivateKeyDer::from_pem_file(&key)
        .map_err(|e| certificate_error(&key, &e))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| GuestServerError::Tls(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key_der)
        .map_err(|e| GuestServerError::Tls(e.to_string()))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// The self-signed certificate kept in `dir`, made if it is not there.
fn self_signed(dir: &Path) -> Result<(PathBuf, PathBuf), GuestServerError> {
    let (cert, key) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
    if cert.exists() && key.exists() {
        return Ok((cert, key));
    }
    let error = |path: &Path, error: &dyn std::fmt::Display| GuestServerError::Certificate {
        path: path.to_owned(),
        error: error.to_string(),
    };
    let made =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "vma.local".to_owned()])
            .map_err(|e| error(&cert, &e))?;
    std::fs::create_dir_all(dir).map_err(|e| error(dir, &e))?;
    write_private(&key, made.signing_key.serialize_pem().as_bytes())
        .map_err(|e| error(&key, &e))?;
    std::fs::write(&cert, made.cert.pem()).map_err(|e| error(&cert, &e))?;
    tracing::info!(dir = %dir.display(), "self-signed certificate made for the guests' server");
    Ok((cert, key))
}

/// Writes `bytes` to `path`, readable by its owner only (Unix; on Windows the user's folder
/// already is).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// What the routes share.
#[derive(Clone)]
struct Guests {
    state: StateReader,
    doors: GuestDoors,
}

/// Whether some guest has a link: the server listens only then.
fn has_link(state: &StateReader) -> bool {
    state.load().inputs.iter().any(|i| {
        matches!(&i.spec, InputSpec::Guest { token } if token.expose().is_some_and(|t| !t.is_empty()))
    })
}

/// Runs the server while a guest has a link, on `address`, with `tls`; `status` tells what
/// it is. Ends with the runtime.
pub(crate) async fn run(
    address: SocketAddr,
    tls: Arc<rustls::ServerConfig>,
    state: StateReader,
    mut versions: tokio::sync::watch::Receiver<u64>,
    doors: GuestDoors,
    status: Arc<Mutex<ServerStatus>>,
) {
    let set = |s: ServerStatus| *status.lock().unwrap_or_else(PoisonError::into_inner) = s;
    let mut serving: Option<oneshot::Sender<()>> = None;
    loop {
        let wanted = has_link(&state);
        if wanted && serving.is_none() {
            match TcpListener::bind(address).await {
                Ok(listener) => {
                    let bound = listener.local_addr().unwrap_or(address);
                    let (stop, stopped) = oneshot::channel();
                    let router = router(Guests {
                        state: state.clone(),
                        doors: doors.clone(),
                    });
                    let listener =
                        TlsListener::start(listener, TlsAcceptor::from(Arc::clone(&tls)));
                    tokio::spawn(async move {
                        let shutdown = async {
                            let _ = stopped.await;
                        };
                        if let Err(e) = axum::serve(listener, router)
                            .with_graceful_shutdown(shutdown)
                            .await
                        {
                            tracing::warn!(error = %e, "guests' server stopped");
                        }
                    });
                    tracing::info!(%bound, "guests' server listening");
                    set(ServerStatus::Listening(bound));
                    serving = Some(stop);
                }
                Err(e) => {
                    tracing::warn!(%address, error = %e, "guests' port not opened");
                    set(ServerStatus::Failed(format!("{address} : {e}")));
                }
            }
        } else if !wanted && let Some(stop) = serving.take() {
            let _ = stop.send(());
            tracing::info!("guests' server closed: no guest link");
            set(ServerStatus::Off);
        }
        if versions.changed().await.is_err() {
            break;
        }
    }
}

/// The guest sending (WHIP) or receiving its return (WHEP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Whip,
    Whep,
}

impl Way {
    fn path(self) -> &'static str {
        match self {
            Self::Whip => "whip",
            Self::Whep => "whep",
        }
    }

    fn door(self, doors: &GuestDoors, input: vma_core::InputId) -> Option<vma_engine::GuestDoor> {
        match self {
            Self::Whip => doors.get(input),
            Self::Whep => doors.get_return(input),
        }
    }
}

const PAGE: &str = include_str!("guest_page/index.html");
const SCRIPT: &str = include_str!("guest_page/guest.js");
const STYLE: &str = include_str!("guest_page/style.css");

/// Headers of every file of the guest's page.
fn page_headers(content_type: &'static str) -> [(header::HeaderName, &'static str); 6] {
    [
        (header::CONTENT_TYPE, content_type),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             media-src 'self' blob: mediastream:; img-src 'self' data:; base-uri 'none'; \
             form-action 'none'; frame-ancestors 'none'",
        ),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::HeaderName::from_static("permissions-policy"),
            "camera=(self), microphone=(self)",
        ),
    ]
}

/// The guest's page, for a link that finds its guest.
async fn page(Extract(guests): Extract<Guests>, UrlPath(link): UrlPath<String>) -> Response {
    match guests.state.load().guest_by_token(&link) {
        Some(input) => {
            tracing::info!(%input, "guest page");
            (page_headers("text/html; charset=utf-8"), PAGE).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            page_headers("text/plain; charset=utf-8"),
            "Ce lien d'invité n'est pas (ou plus) valable.",
        )
            .into_response(),
    }
}

fn router(guests: Guests) -> Router {
    Router::new()
        .route("/invite/{link}", get(page))
        .route(
            "/guest/guest.js",
            get(|| async { (page_headers("text/javascript; charset=utf-8"), SCRIPT) }),
        )
        .route(
            "/guest/style.css",
            get(|| async { (page_headers("text/css; charset=utf-8"), STYLE) }),
        )
        .route(
            "/whip",
            post(|g, h, b| offer_with_bearer(g, h, b, Way::Whip)),
        )
        .route(
            "/whip/{link}",
            post(|g, l, h, b| offer_with_link(g, l, h, b, Way::Whip)),
        )
        .route(
            "/whip/{link}/{session}",
            delete(|g, p| leave(g, p, Way::Whip)),
        )
        .route(
            "/whep",
            post(|g, h, b| offer_with_bearer(g, h, b, Way::Whep)),
        )
        .route(
            "/whep/{link}",
            post(|g, l, h, b| offer_with_link(g, l, h, b, Way::Whep)),
        )
        .route(
            "/whep/{link}/{session}",
            delete(|g, p| leave(g, p, Way::Whep)),
        )
        .layer(DefaultBodyLimit::max(MAX_OFFER))
        .with_state(guests)
}

async fn offer_with_link(
    Extract(guests): Extract<Guests>,
    UrlPath(link): UrlPath<String>,
    headers: HeaderMap,
    body: String,
    way: Way,
) -> Response {
    offer(&guests, &link, &headers, body, way).await
}

async fn offer_with_bearer(
    Extract(guests): Extract<Guests>,
    headers: HeaderMap,
    body: String,
    way: Way,
) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    offer(&guests, &bearer, &headers, body, way).await
}

async fn offer(
    guests: &Guests,
    link: &str,
    headers: &HeaderMap,
    sdp: String,
    way: Way,
) -> Response {
    let is_sdp = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().starts_with("application/sdp"));
    if !is_sdp {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "application/sdp expected",
        )
            .into_response();
    }
    let Some(input) = guests.state.load().guest_by_token(link) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(door) = way.door(&guests.doors, input) else {
        tracing::debug!(%input, ?way, "guest offer before its input opened");
        return (StatusCode::SERVICE_UNAVAILABLE, "not ready").into_response();
    };
    tracing::info!(%input, ?way, "guest offer");
    let answered = tokio::task::spawn_blocking(move || door.offer(sdp, ANSWER_TIMEOUT)).await;
    match answered {
        Ok(Ok((session, answer))) => {
            tracing::info!(%input, session, "guest answered");
            let location = format!("/{}/{link}/{session}", way.path());
            (
                StatusCode::CREATED,
                [
                    (header::CONTENT_TYPE, "application/sdp".to_owned()),
                    (header::LOCATION, location),
                ],
                answer,
            )
                .into_response()
        }
        Ok(Err(refusal)) => {
            tracing::info!(%input, %refusal, "guest offer refused");
            let status = match refusal {
                GuestRefusal::Busy => StatusCode::CONFLICT,
                GuestRefusal::Closed => StatusCode::NOT_FOUND,
                GuestRefusal::Timeout => StatusCode::SERVICE_UNAVAILABLE,
                GuestRefusal::Refused(_) => StatusCode::BAD_REQUEST,
            };
            (status, refusal.to_string()).into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn leave(
    Extract(guests): Extract<Guests>,
    UrlPath((link, session)): UrlPath<(String, u64)>,
    way: Way,
) -> StatusCode {
    let left = guests
        .state
        .load()
        .guest_by_token(&link)
        .and_then(|input| way.door(&guests.doors, input).map(|door| (input, door)))
        .filter(|(_, door)| door.leave(session));
    match left {
        Some((input, _)) => {
            tracing::info!(%input, session, "guest left");
            StatusCode::OK
        }
        None => StatusCode::NOT_FOUND,
    }
}

/// TCP connections made TLS ones, the handshakes on their own tasks: a slow client never
/// holds the others back.
pub(crate) struct TlsListener {
    accepted: mpsc::Receiver<(tokio_rustls::server::TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
    accepting: tokio::task::JoinHandle<()>,
}

impl TlsListener {
    pub(crate) fn start(listener: TcpListener, acceptor: TlsAcceptor) -> Self {
        let local = listener
            .local_addr()
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
        let (tx, accepted) = mpsc::channel(16);
        let accepting = tokio::spawn(async move {
            loop {
                let (tcp, peer) = match listener.accept().await {
                    Ok(connection) => connection,
                    Err(e) => {
                        tracing::debug!(error = %e, "guests' server: accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                        Ok(Ok(tls)) => {
                            let _ = tx.send((tls, peer)).await;
                        }
                        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "TLS handshake failed"),
                        Err(_) => tracing::debug!(%peer, "TLS handshake too slow"),
                    }
                });
            }
        });
        Self {
            accepted,
            local,
            accepting,
        }
    }
}

impl Drop for TlsListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.accepted.recv().await {
            Some(connection) => connection,
            // The accepting task is gone (shut down): nothing more comes.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_say_which_certificate_and_which_name() {
        let dir = PathBuf::from("/config");
        let mut settings = GuestSettings {
            provided: false,
            cert: "chain.pem".into(),
            key: "key.pem".into(),
            host: " vma.example.org ".into(),
        };
        // Off: VMA's own, this machine's address, even with files and a name kept.
        assert_eq!(
            settings.tls(dir.clone()),
            GuestTls::SelfSigned { dir: dir.clone() }
        );
        assert_eq!(settings.link_host(), None);
        assert!(settings.is_complete());
        settings.provided = true;
        assert_eq!(
            settings.tls(dir.clone()),
            GuestTls::Provided {
                cert: "chain.pem".into(),
                key: "key.pem".into()
            }
        );
        assert_eq!(settings.link_host(), Some("vma.example.org"));
        settings.host = "  ".into();
        assert_eq!(settings.link_host(), None);
        settings.key = PathBuf::new();
        assert!(
            !settings.is_complete(),
            "a provided certificate needs its key"
        );
    }

    #[test]
    fn settings_without_the_guests_read_as_the_self_signed_certificate() {
        let read: GuestSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(read, GuestSettings::default());
        assert!(!read.provided);
    }
}
