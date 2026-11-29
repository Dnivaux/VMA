//! The guests' server (ADR 0019 § 2, 7, 8; G8): HTTPS with VMA's self-signed certificate,
//! WHIP offers handed to the guests' doors (a fake `vma-io` answers them here), links.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio_rustls::rustls;
use vma_api::guests::{GuestServerConfig, GuestTls};
use vma_api::{Api, ApiConfig, ServerStatus};
use vma_core::{FrameRate, InputId, Resolution};
use vma_engine::{
    Command, CommandSender, Format, GuestDoors, InputSpec, Secret, Source, State, StateReader,
    headless, new_guest_token,
};

fn folder(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("vma-guests-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Rig {
    api: Api,
    commands: CommandSender,
    state: StateReader,
    doors: GuestDoors,
    dir: PathBuf,
    /// The fake `vma-io`: answers every offer at the doors it watches.
    stop: Arc<AtomicBool>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Rig {
    fn new(name: &str) -> Self {
        Self::with(name, |dir| GuestTls::SelfSigned {
            dir: dir.to_owned(),
        })
    }

    /// The server with the certificate `tls` gives for the test's folder.
    fn with(name: &str, tls: impl FnOnce(&std::path::Path) -> GuestTls) -> Self {
        let (commands, state) = headless(State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        }))
        .unwrap();
        let off = ApiConfig {
            native: None,
            compat_http: None,
            compat_tcp: None,
        };
        let mut api = Api::start(&off, commands.clone(), state.clone()).unwrap();
        let dir = folder(name);
        let doors = GuestDoors::default();
        api.start_guests(
            &GuestServerConfig {
                address: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                tls: tls(&dir),
            },
            doors.clone(),
        )
        .unwrap();
        Self {
            api,
            commands,
            state,
            doors,
            dir,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn apply(&self, command: Command) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.commands
            .send_then(Source::Script, command, move |_, outcome| {
                tx.send(outcome.clone()).unwrap();
            })
            .unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            vma_engine::Outcome::Ok
        );
    }

    /// A guest, its door watched by the fake `vma-io`: (input, link).
    fn guest(&self) -> (InputId, String) {
        let token = new_guest_token().unwrap();
        let link = token.expose().unwrap().to_owned();
        self.apply(Command::AddInput {
            spec: InputSpec::Guest { token },
            name: None,
        });
        let input = self.state.load().inputs.last().unwrap().id;
        let (door, back) = (self.doors.door(input), self.doors.return_door(input));
        let stop = Arc::clone(&self.stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                if let Some(offer) = door.take_offer() {
                    offer.reply.send(Ok(format!("answer to {}", offer.sdp)));
                }
                if let Some(offer) = back.take_offer() {
                    offer.reply.send(Ok(format!("return to {}", offer.sdp)));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        (input, link)
    }

    /// Waits until the server is what `wanted` says; its port when listening.
    fn wait_status(&self, wanted: impl Fn(&ServerStatus) -> bool) -> Option<u16> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let status = self.api.guest_status();
            if wanted(&status) {
                return match status {
                    ServerStatus::Listening(at) => Some(at.port()),
                    _ => None,
                };
            }
            assert!(Instant::now() < end, "guests' server stays {status:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn listening(&self) -> u16 {
        self.wait_status(|s| matches!(s, ServerStatus::Listening(_)))
            .unwrap()
    }

    fn certificate(&self) -> rustls_pki_types::CertificateDer<'static> {
        use rustls_pki_types::pem::PemObject as _;
        rustls_pki_types::CertificateDer::from_pem_file(self.dir.join("guest-cert.pem")).unwrap()
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

/// One HTTPS request to `localhost`, trusting only `certificate`.
fn https(
    port: u16,
    certificate: &rustls_pki_types::CertificateDer<'static>,
    request: &str,
) -> Answer {
    https_to("localhost", port, certificate, request)
}

/// One HTTPS request to 127.0.0.1 under the name `server`, trusting only `certificate`.
fn https_to(
    server: &str,
    port: u16,
    certificate: &rustls_pki_types::CertificateDer<'static>,
    request: &str,
) -> Answer {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate.clone()).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = rustls_pki_types::ServerName::try_from(server.to_owned()).unwrap();
    let connection = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut tls = rustls::StreamOwned::new(connection, tcp);
    tls.write_all(request.as_bytes()).unwrap();
    let mut out = Vec::new();
    // The server closes after the answer (`Connection: close`).
    let _ = tls.read_to_end(&mut out);
    let out = String::from_utf8(out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Answer {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

fn post(path: &str, extra: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn plain(method: &str, path: &str) -> String {
    format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

/// G8: the server listens only while a guest has a link; an offer through the link is
/// answered (201, SDP, the session's Location), a second one is refused while the first is
/// live, the guest leaves with DELETE, and nothing answers to another link.
#[test]
fn an_offer_through_the_link_is_answered_once_at_a_time() {
    let rig = Rig::new("offer");
    rig.wait_status(|s| *s == ServerStatus::Off);
    let (input, link) = rig.guest();
    let port = rig.listening();
    let cert = rig.certificate();

    let answer = https(
        port,
        &cert,
        &post(&format!("/whip/{link}"), "", "v=0 offer"),
    );
    assert_eq!(answer.status, 201, "{}", answer.head);
    assert_eq!(answer.body, "answer to v=0 offer");
    assert!(
        answer
            .head
            .to_ascii_lowercase()
            .contains("content-type: application/sdp")
    );
    let location = answer
        .head
        .lines()
        .find_map(|l| {
            l.strip_prefix("location: ")
                .or_else(|| l.strip_prefix("Location: "))
        })
        .unwrap()
        .to_owned();
    assert!(
        location.starts_with(&format!("/whip/{link}/")),
        "{location}"
    );
    assert!(rig.doors.get(input).unwrap().is_live());

    let again = https(
        port,
        &cert,
        &post(&format!("/whip/{link}"), "", "v=0 second"),
    );
    assert_eq!(again.status, 409, "one session at a time");

    let other = new_guest_token().unwrap();
    let unknown = https(
        port,
        &cert,
        &post(&format!("/whip/{}", other.expose().unwrap()), "", "v=0"),
    );
    assert_eq!(unknown.status, 404);
    assert_eq!(
        https(port, &cert, &plain("PATCH", &location)).status,
        405,
        "no trickle"
    );

    assert_eq!(https(port, &cert, &plain("DELETE", &location)).status, 200);
    let door = rig.doors.get(input).unwrap();
    let session: u64 = location.rsplit('/').next().unwrap().parse().unwrap();
    assert!(door.left(session), "the guest left");
    assert_eq!(
        https(port, &cert, &plain("DELETE", &location)).status,
        200,
        "still the live one until vma-io ends it"
    );
}

/// A broadcasting software gives its link as a bearer token; the body must be SDP.
#[test]
fn a_bearer_link_and_only_sdp() {
    let rig = Rig::new("bearer");
    let (_, link) = rig.guest();
    let port = rig.listening();
    let cert = rig.certificate();
    let answer = https(
        port,
        &cert,
        &post(
            "/whip",
            &format!("Authorization: Bearer {link}\r\n"),
            "v=0 obs",
        ),
    );
    assert_eq!(answer.status, 201, "{}", answer.head);
    assert_eq!(answer.body, "answer to v=0 obs");
    let no_bearer = https(port, &cert, &post("/whip", "", "v=0"));
    assert_eq!(no_bearer.status, 404);
    let text = format!(
        "POST /whip/{link} HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Length: 3\r\nConnection: close\r\n\r\nv=0"
    );
    assert_eq!(https(port, &cert, &text).status, 415);
}

/// G8: a new link revokes the old one at once; with no link left the server closes, and it
/// opens again with the next one, on the same certificate (kept, not made again).
#[test]
fn a_revoked_link_answers_nothing_and_the_server_closes_without_links() {
    let rig = Rig::new("revoke");
    let (input, old) = rig.guest();
    let port = rig.listening();
    let cert = rig.certificate();
    let new = new_guest_token().unwrap();
    rig.apply(Command::SetGuestLink {
        input,
        token: new.clone(),
    });
    let refused = https(port, &cert, &post(&format!("/whip/{old}"), "", "v=0"));
    assert_eq!(refused.status, 404);
    let accepted = https(
        port,
        &cert,
        &post(&format!("/whip/{}", new.expose().unwrap()), "", "v=0"),
    );
    assert_eq!(accepted.status, 201);

    rig.apply(Command::SetGuestLink {
        input,
        token: Secret::none(),
    });
    rig.wait_status(|s| *s == ServerStatus::Off);
    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "nothing listens without a link"
    );
    let again = new_guest_token().unwrap();
    rig.apply(Command::SetGuestLink {
        input,
        token: again.clone(),
    });
    let port = rig.listening();
    assert_eq!(rig.certificate(), cert, "the same certificate");
    let answer = https(
        port,
        &cert,
        &post(&format!("/whip/{}", again.expose().unwrap()), "", "v=0"),
    );
    assert_eq!(
        answer.status, 409,
        "the session given with the second link is still live"
    );
}

/// The key of the self-signed certificate is readable by its owner only.
#[cfg(unix)]
#[test]
fn the_certificate_key_is_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let rig = Rig::new("key");
    let mode = std::fs::metadata(rig.dir.join("guest-key.pem"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
}

/// The guest's return (WHEP) through the same link: its own door and sessions, refused while
/// one lives, ended by DELETE, with a bearer link too.
#[test]
fn the_return_is_asked_for_through_the_same_link() {
    let rig = Rig::new("whep");
    let (input, link) = rig.guest();
    let port = rig.listening();
    let cert = rig.certificate();
    let sent = https(port, &cert, &post(&format!("/whip/{link}"), "", "v=0 send"));
    assert_eq!(sent.status, 201);
    let answer = https(
        port,
        &cert,
        &post(&format!("/whep/{link}"), "", "v=0 receive"),
    );
    assert_eq!(answer.status, 201, "{}", answer.head);
    assert_eq!(answer.body, "return to v=0 receive");
    let location = answer
        .head
        .lines()
        .find_map(|l| {
            l.strip_prefix("location: ")
                .or_else(|| l.strip_prefix("Location: "))
        })
        .unwrap()
        .to_owned();
    assert!(
        location.starts_with(&format!("/whep/{link}/")),
        "{location}"
    );
    let back = rig.doors.get_return(input).unwrap();
    assert!(back.is_live());
    assert!(
        rig.doors.get(input).unwrap().is_live(),
        "sending and receiving at once"
    );
    let again = https(
        port,
        &cert,
        &post("/whep", &format!("Authorization: Bearer {link}\r\n"), "v=0"),
    );
    assert_eq!(again.status, 409);
    assert_eq!(https(port, &cert, &plain("DELETE", &location)).status, 200);
    let session: u64 = location.rsplit('/').next().unwrap().parse().unwrap();
    assert!(back.left(session));
}

/// A certificate for `names` and its key, written in `dir` as `<stem>-cert.pem` and
/// `<stem>-key.pem`: (certificate, key, the certificate as a client trusts it).
fn made_certificate(
    dir: &std::path::Path,
    stem: &str,
    names: &[&str],
) -> (PathBuf, PathBuf, rustls_pki_types::CertificateDer<'static>) {
    let made = rcgen::generate_simple_self_signed(
        names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>(),
    )
    .unwrap();
    let (cert, key) = (
        dir.join(format!("{stem}-cert.pem")),
        dir.join(format!("{stem}-key.pem")),
    );
    std::fs::write(&cert, made.cert.pem()).unwrap();
    std::fs::write(&key, made.signing_key.serialize_pem()).unwrap();
    (cert, key, made.cert.der().clone())
}

/// ADR 0019, question A: the operator's certificate is served (under its own name), and VMA
/// makes none of its own.
#[test]
fn a_provided_certificate_is_served_under_its_name() {
    let mut trusted = None;
    let rig = Rig::with("provided", |dir| {
        let (cert, key, der) = made_certificate(dir, "operator", &["vma.example.org"]);
        trusted = Some(der);
        GuestTls::Provided { cert, key }
    });
    let trusted = trusted.unwrap();
    let (_, link) = rig.guest();
    let port = rig.listening();
    let page = https_to(
        "vma.example.org",
        port,
        &trusted,
        &plain("GET", &format!("/invite/{link}")),
    );
    assert_eq!(page.status, 200, "{}", page.head);
    let offer = https_to(
        "vma.example.org",
        port,
        &trusted,
        &post(&format!("/whip/{link}"), "", "v=0"),
    );
    assert_eq!(offer.status, 201, "{}", offer.head);
    assert!(
        !rig.dir.join(vma_api::guests::CERT_FILE).exists(),
        "no self-signed certificate made"
    );
}

/// A provided certificate that cannot be read, or whose key is not its own: the server does
/// not start, and says why.
#[test]
fn a_wrong_provided_certificate_is_told() {
    let dir = folder("wrong-certificate");
    let (cert, _, _) = made_certificate(&dir, "one", &["vma.example.org"]);
    let (_, other_key, _) = made_certificate(&dir, "two", &["vma.example.org"]);
    let cases = [
        (dir.join("missing.pem"), other_key.clone(), "missing.pem"),
        (cert.clone(), dir.join("missing-key.pem"), "missing-key.pem"),
        (cert, other_key, "TLS"),
    ];
    for (cert, key, told) in cases {
        let (commands, state) = headless(State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        }))
        .unwrap();
        let off = ApiConfig {
            native: None,
            compat_http: None,
            compat_tcp: None,
        };
        let mut api = Api::start(&off, commands, state).unwrap();
        let started = api.start_guests(
            &GuestServerConfig {
                address: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                tls: GuestTls::Provided { cert, key },
            },
            GuestDoors::default(),
        );
        assert!(started.is_err(), "{told}");
        match api.guest_status() {
            ServerStatus::Failed(why) => assert!(why.contains(told), "{told}: {why}"),
            other => panic!("{told}: {other:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
