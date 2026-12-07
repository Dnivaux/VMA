//! The web controller (Phase 8C, ADR 0022): a page for tablets and phones of the local network,
//! served on its own port, closed until « Réglages → Contrôleur web → Ouvert ».
//!
//! Access: the link (`/?k=<token>`, a 128-bit secret shown as a QR code) sets a cookie and
//! sends to `/`; with a password, the link first asks for it. Without a valid cookie
//! everything answers 401. A new token or password makes every cookie wrong: every tablet is
//! disconnected.
//!
//! One WebSocket per page (`/ws`): the parts of the state that change go out as JSON, compat
//! calls come back (source `Web`), thumbnails go out as binary messages while a page wants
//! them (see [`crate::web_state`]).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Form, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;

use crate::{ServerStatus, Shared};

/// The web controller's port.
pub const WEB_PORT: u16 = 8092;
/// The cookie of a session.
pub const COOKIE: &str = "vma_web";

const INDEX: &str = include_str!("web_page/index.html");
const APP: &str = include_str!("web_page/app.js");
const STYLE: &str = include_str!("web_page/style.css");

/// What « Réglages → Contrôleur web » keeps (`settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebSettings {
    /// Listening (on every interface: the local network).
    pub open: bool,
    pub port: u16,
    /// The link's secret, 32 hexadecimal digits; empty: drawn when needed.
    pub token: String,
    /// Asked once per tablet after the link; empty: none.
    pub password: String,
    /// The second secret of the cookies when there is a password (drawn with it).
    pub password_secret: String,
    /// HTTPS with the guests' certificate (ADR 0019), else HTTP.
    pub https: bool,
}

impl Default for WebSettings {
    fn default() -> Self {
        Self {
            open: false,
            port: WEB_PORT,
            token: String::new(),
            password: String::new(),
            password_secret: String::new(),
            https: false,
        }
    }
}

/// 128 random bits in hexadecimal (an empty string if the system has no randomness, which
/// leaves the controller closed).
pub fn secret() -> String {
    let mut bytes = [0u8; 16];
    match getrandom::fill(&mut bytes) {
        Ok(()) => bytes.iter().map(|b| format!("{b:02x}")).collect(),
        Err(e) => {
            tracing::error!(error = %e, "no randomness for the web controller's link");
            String::new()
        }
    }
}

impl WebSettings {
    /// Draws the secrets that are missing: the token, the password's.
    pub fn complete(&mut self) {
        if self.token.len() != 32 {
            self.token = secret();
        }
        if !self.password.is_empty() && self.password_secret.len() != 32 {
            self.password_secret = secret();
        }
    }

    /// A new link: every tablet is disconnected.
    pub fn new_link(&mut self) {
        self.token = secret();
    }

    /// A new password (empty: none): the tablets that gave the old one are disconnected.
    pub fn set_password(&mut self, password: &str) {
        self.password = password.to_owned();
        self.password_secret = if password.is_empty() {
            String::new()
        } else {
            secret()
        };
    }

    /// What a session's cookie holds.
    pub fn cookie(&self) -> String {
        if self.password.is_empty() {
            self.token.clone()
        } else {
            format!("{}.{}", self.token, self.password_secret)
        }
    }

    /// The link to scan.
    pub fn link(&self, host: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{host}:{}/?k={}", self.port, self.token)
    }

    /// Whether it can serve: open, with a token.
    pub fn serves(&self) -> bool {
        self.open && self.token.len() == 32
    }
}

/// Equal, in a time that does not depend on where they differ.
pub(crate) fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Clone)]
pub(crate) struct WebShared {
    pub(crate) shared: Shared,
    pub(crate) settings: Arc<WebSettings>,
    pub(crate) images: Arc<crate::web_state::Images>,
}

/// The session's cookie of a request, valid for `settings`.
pub(crate) fn has_session(headers: &HeaderMap, settings: &WebSettings) -> bool {
    let wanted = settings.cookie();
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == COOKIE && !wanted.is_empty() && same(value, &wanted))
}

pub(crate) fn router(web: WebShared) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/login", post(login))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style))
        .route("/ws", get(socket))
        .with_state(web)
}

#[derive(Deserialize)]
struct LinkQuery {
    k: Option<String>,
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Html(
            "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'>\
             <body style='font:18px system-ui;background:#16181d;color:#e6e8ec;padding:24px'>\
             <h1>VMA</h1><p>Scannez le QR code du contrôleur web (Réglages de VMA → Contrôleur \
             web).</p>",
        ),
    )
        .into_response()
}

fn with_cookie(value: &str) -> Response {
    let mut response = Redirect::to("/").into_response();
    let cookie = format!("{COOKIE}={value}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict");
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, v);
    }
    response
}

fn password_page(token: &str, wrong: bool) -> Response {
    let warning = if wrong {
        "<p style='color:#f59e0b'>Mot de passe faux.</p>"
    } else {
        ""
    };
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'>\
         <title>VMA</title><body style='font:18px system-ui;background:#16181d;color:#e6e8ec;\
         padding:24px'><h1>VMA · contrôleur</h1>{warning}<form method=post action=/login>\
         <input type=hidden name=k value='{token}'><label>Mot de passe <input type=password \
         name=password autofocus style='font:inherit;min-height:48px'></label> <button \
         style='font:inherit;min-height:48px'>Entrer</button></form>"
    ))
    .into_response()
}

async fn index(
    State(web): State<WebShared>,
    Query(query): Query<LinkQuery>,
    headers: HeaderMap,
) -> Response {
    let settings = &web.settings;
    if let Some(k) = query.k.as_deref() {
        if !same(k, &settings.token) {
            return unauthorized();
        }
        if settings.password.is_empty() {
            return with_cookie(&settings.cookie());
        }
        if !has_session(&headers, settings) {
            return password_page(&settings.token, false);
        }
        return Redirect::to("/").into_response();
    }
    if !has_session(&headers, settings) {
        return unauthorized();
    }
    no_cache(Html(INDEX).into_response())
}

#[derive(Deserialize)]
struct LoginForm {
    k: String,
    password: String,
}

async fn login(State(web): State<WebShared>, Form(form): Form<LoginForm>) -> Response {
    let settings = &web.settings;
    if !same(&form.k, &settings.token) {
        return unauthorized();
    }
    if settings.password.is_empty() || same(&form.password, &settings.password) {
        return with_cookie(&settings.cookie());
    }
    // A wrong password costs a second.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut page = password_page(&settings.token, true);
    *page.status_mut() = StatusCode::UNAUTHORIZED;
    page
}

fn no_cache(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn asset(headers: &HeaderMap, web: &WebShared, body: &'static str, kind: &'static str) -> Response {
    if !has_session(headers, &web.settings) {
        return unauthorized();
    }
    no_cache(([(header::CONTENT_TYPE, kind)], body).into_response())
}

async fn app_js(State(web): State<WebShared>, headers: HeaderMap) -> Response {
    asset(&headers, &web, APP, "text/javascript; charset=utf-8")
}

async fn style(State(web): State<WebShared>, headers: HeaderMap) -> Response {
    asset(&headers, &web, STYLE, "text/css; charset=utf-8")
}

async fn socket(
    State(web): State<WebShared>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    // The session first: without it, nothing is said about the socket.
    if !has_session(&headers, &web.settings) {
        return unauthorized();
    }
    match upgrade {
        Ok(upgrade) => upgrade.on_upgrade(move |socket| crate::web_state::session(socket, web)),
        Err(rejection) => rejection.into_response(),
    }
}

/// Serves the controller on `address` until the runtime stops; `status` says what became of
/// it.
pub(crate) async fn run(
    address: SocketAddr,
    web: WebShared,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
    status: Arc<Mutex<ServerStatus>>,
) {
    let set = |s: ServerStatus| *status.lock().unwrap_or_else(PoisonError::into_inner) = s;
    let listener = match TcpListener::bind(address).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(%address, error = %e, "web controller port not opened");
            set(ServerStatus::Failed(format!("{address} : {e}")));
            return;
        }
    };
    let bound = listener.local_addr().unwrap_or(address);
    tracing::info!(%bound, https = tls.is_some(), "web controller listening");
    set(ServerStatus::Listening(bound));
    let app = router(web);
    let served = match tls {
        Some(tls) => {
            let listener =
                crate::guests::TlsListener::start(listener, tokio_rustls::TlsAcceptor::from(tls));
            axum::serve(listener, app).await
        }
        None => axum::serve(listener, app).await,
    };
    if let Err(e) = served {
        tracing::warn!(error = %e, "web controller stopped");
        set(ServerStatus::Failed(e.to_string()));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn secrets_cookies_and_links() {
        let mut s = WebSettings::default();
        assert!(!s.serves(), "closed by default");
        s.open = true;
        s.complete();
        assert_eq!(s.token.len(), 32);
        assert!(s.token.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(s.serves());
        let token = s.token.clone();
        assert_eq!(s.cookie(), token);
        assert_eq!(
            s.link("192.0.2.7"),
            format!("http://192.0.2.7:8092/?k={token}")
        );
        s.set_password("régie");
        assert_eq!(s.password_secret.len(), 32);
        assert!(s.cookie().starts_with(&format!("{token}.")));
        let with_password = s.cookie();
        s.set_password("autre");
        assert_ne!(s.cookie(), with_password, "a new password: new cookies");
        s.new_link();
        assert_ne!(s.token, token);
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
