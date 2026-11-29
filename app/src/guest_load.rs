//! `--guest-load` (Phase 7B, G11): during a soak, two guests (ADR 0019) in the same process
//! as a browser would be: each one has its link, sends a moving picture and its own tone by
//! WHIP and receives its return by WHEP, both through the real guests' server (HTTPS on
//! 127.0.0.1:8443, VMA's self-signed certificate trusted as a guest would accept it). Their
//! sound follows no video, so both are always in the mix. Every 10 s the next guest is put in
//! Preview (the soak's transitions take it on air) and each return is checked: pictures at
//! the master rate, sound all there, the other guest's tone heard and its own not (G7).

use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls;
use vma_core::{FrameRate, InputId};
use vma_engine::{Command, CommandSender, InputSpec, InputStatus, Source, StateReader};
use vma_io_gst::whip_client::{TEST_VIDEO, WhepClient, WhipClient};

/// One check every this long.
const CYCLE: Duration = Duration::from_secs(10);
/// Each guest's tone (not a harmonic of the other, nor of the sync sources' 1 kHz).
const TONES: [f64; 2] = [440.0, 620.0];
/// Sound analysed at each check: the last second received.
const ANALYSED: usize = 48_000;
/// The other guest's tone must be heard above this power, its own at least 20 dB under it.
const HEARD: f64 = 1e-5;
const MINUS_DB: f64 = 20.0;
/// A return must bring this share of the master rate's pictures and of 48 kHz's samples.
const SHARE: f64 = 0.9;
/// How long a guest has to join (server listening, offer answered, input live).
const JOIN_WITHIN: Duration = Duration::from_secs(20);

#[derive(Debug, Default)]
pub struct GuestReturnLine {
    pub tone: f64,
    pub pictures: u64,
    pub caps: Option<String>,
    /// The fewest pictures and samples per second seen in a check.
    pub min_pictures_per_s: Option<f64>,
    pub min_samples_per_s: Option<f64>,
    /// Checks where the mix-minus was right, of all, and the smallest margin seen (dB of the
    /// other guest's tone over its own).
    pub minus_ok: u64,
    pub checks: u64,
    pub min_margin_db: Option<f64>,
    /// Checks where its input was not live.
    pub not_live: u64,
}

#[derive(Debug, Default)]
pub struct GuestLoadReport {
    pub master: Option<FrameRate>,
    pub cycles: u64,
    pub guests: Vec<GuestReturnLine>,
    /// Guests put in Preview, to be taken on air by the soak's transitions.
    pub previews: u64,
    pub refused: Vec<String>,
    pub refused_count: u64,
    pub failure: Option<String>,
    pub elapsed: Duration,
}

impl GuestLoadReport {
    fn rates_ok(&self, g: &GuestReturnLine) -> bool {
        let Some(master) = self.master else {
            return false;
        };
        g.min_pictures_per_s
            .is_some_and(|p| p >= master.as_f64() * SHARE)
            && g.min_samples_per_s.is_some_and(|s| s >= 48_000.0 * SHARE)
    }

    pub fn passed(&self) -> bool {
        self.failure.is_none()
            && self.cycles > 0
            && self.guests.len() == TONES.len()
            && self.refused_count == 0
            && self.guests.iter().all(|g| {
                g.checks > 0 && g.minus_ok == g.checks && g.not_live == 0 && self.rates_ok(g)
            })
    }
}

pub struct GuestLoad {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<(GuestLoadReport, Online)>,
}

/// The guests still connected when the load stops: kept until the soak's report is written,
/// whose counters (the sound read from them above all) would otherwise see them leave.
pub struct Online(#[expect(dead_code, reason = "kept for its drop")] Vec<Guest>);

impl GuestLoad {
    /// `config_folder` holds the guests' server's certificate.
    pub fn start(
        commands: CommandSender,
        state: StateReader,
        master: FrameRate,
        config_folder: PathBuf,
    ) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vma-guest-load".into())
            .spawn(move || {
                let started = Instant::now();
                let mut report = GuestLoadReport {
                    master: Some(master),
                    ..GuestLoadReport::default()
                };
                let mut load = Load {
                    commands: &commands,
                    state: &state,
                    config_folder: &config_folder,
                    report: &mut report,
                };
                let mut guests = Vec::new();
                if let Err(e) = load.run(&mut guests, &thread_stop) {
                    load.report.failure = Some(format!("{e:#}"));
                }
                report.elapsed = started.elapsed();
                (report, Online(guests))
            })
            .context("guest load thread")?;
        Ok(Self { stop, thread })
    }

    /// Stops the checks; the guests stay connected while [`Online`] lives.
    pub fn finish(self) -> (GuestLoadReport, Online) {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| {
            let report = GuestLoadReport {
                failure: Some("the guest load thread panicked".into()),
                ..GuestLoadReport::default()
            };
            (report, Online(Vec::new()))
        })
    }
}

/// A guest at work: its input, what it sends, what it receives.
struct Guest {
    input: InputId,
    _sender: WhipClient,
    player: WhepClient,
    pictures: u64,
}

struct Load<'a> {
    commands: &'a CommandSender,
    state: &'a StateReader,
    config_folder: &'a Path,
    report: &'a mut GuestLoadReport,
}

impl Load<'_> {
    /// Sends `command` and waits for its outcome; a refusal is counted.
    fn apply(&mut self, command: Command) -> bool {
        let what = format!("{command:?}");
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let sent = self
            .commands
            .send_then(Source::Script, command, move |_, outcome| {
                let _ = tx.send(match outcome {
                    vma_engine::Outcome::Ok => None,
                    vma_engine::Outcome::Rejected(reason) => Some(reason.clone()),
                });
            });
        let refusal = match sent {
            Err(e) => Some(e.to_string()),
            Ok(_) => match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(refusal) => refusal,
                Err(_) => Some("no answer in 2 s".into()),
            },
        };
        match refusal {
            None => true,
            Some(reason) => {
                self.report.refused_count += 1;
                if self.report.refused.len() < 10 {
                    self.report.refused.push(format!("{what} : {reason}"));
                }
                false
            }
        }
    }

    fn is_live(&self, input: InputId) -> bool {
        self.state
            .load()
            .input(input)
            .is_some_and(|i| matches!(i.status, InputStatus::Live { .. }))
    }

    /// A guest input with its link, its sound in the mix whatever is on air.
    fn add_guest(&mut self, n: usize) -> anyhow::Result<(InputId, String)> {
        let token = vma_engine::new_guest_token().context("guest link")?;
        let link = token.expose().context("guest link")?.to_owned();
        let spec = InputSpec::Guest { token };
        self.apply(Command::AddInput {
            spec: spec.clone(),
            name: Some(format!("Invité {n}")),
        });
        let input = self
            .state
            .load()
            .inputs
            .iter()
            .find(|i| i.spec == spec)
            .map(|i| i.id)
            .with_context(|| format!("guest {n} not added"))?;
        self.apply(Command::SetAudioFollowVideo { input, on: false });
        Ok((input, link))
    }

    fn join(
        &mut self,
        input: InputId,
        link: &str,
        tone: f64,
        stop: &AtomicBool,
    ) -> anyhow::Result<Option<Guest>> {
        // The server listens once a guest has a link; its certificate is made then.
        let by = Instant::now() + JOIN_WITHIN;
        let certificate = loop {
            let file = self.config_folder.join(vma_api::guests::CERT_FILE);
            if TcpStream::connect((Ipv4Addr::LOCALHOST, vma_api::guests::GUEST_PORT)).is_ok()
                && let Ok(certificate) = CertificateDer::from_pem_file(&file)
            {
                break certificate;
            }
            anyhow::ensure!(
                Instant::now() < by,
                "guests' server not listening on {} (certificate {})",
                vma_api::guests::GUEST_PORT,
                file.display()
            );
            if stop.load(Ordering::Acquire) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let audio = format!("audiotestsrc is-live=true wave=sine freq={tone} volume=0.3");
        let sender = WhipClient::start(TEST_VIDEO, Some(&audio), |offer| {
            post_sdp(&certificate, &format!("/whip/{link}"), &offer)
        })
        .context("WHIP")?;
        let player = WhepClient::start(false, |offer| {
            post_sdp(&certificate, &format!("/whep/{link}"), &offer)
        })
        .context("WHEP")?;
        while !self.is_live(input) {
            anyhow::ensure!(Instant::now() < by, "guest input not live");
            if stop.load(Ordering::Acquire) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Some(Guest {
            input,
            _sender: sender,
            player,
            pictures: 0,
        }))
    }

    fn run(&mut self, guests: &mut Vec<Guest>, stop: &AtomicBool) -> anyhow::Result<()> {
        for (n, tone) in TONES.iter().enumerate() {
            let (input, link) = self.add_guest(n + 1)?;
            match self.join(input, &link, *tone, stop)? {
                Some(guest) => guests.push(guest),
                None => return Ok(()),
            }
            self.report.guests.push(GuestReturnLine {
                tone: *tone,
                ..GuestReturnLine::default()
            });
        }
        // What came before both guests were in is not measured.
        if !sleep_until(Instant::now() + Duration::from_secs(2), stop) {
            return Ok(());
        }
        for guest in guests.iter_mut() {
            let received = guest.player.received();
            guest.pictures = received.pictures;
        }
        let mut last = Instant::now();
        let mut k = 0usize;
        while !stop.load(Ordering::Acquire) {
            let at = Instant::now();
            if let Some(guest) = guests.get(k % guests.len()) {
                let input = guest.input;
                // Not while one of the soak's transitions runs (it would be refused).
                let by = Instant::now() + Duration::from_secs(2);
                while self.state.load().transition.is_some() && Instant::now() < by {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if self.apply(Command::SetPreview { input }) {
                    self.report.previews += 1;
                }
            }
            if !sleep_until(at + CYCLE, stop) {
                break;
            }
            let seconds = last.elapsed().as_secs_f64();
            last = Instant::now();
            for (n, guest) in guests.iter_mut().enumerate() {
                let live = self.is_live(guest.input);
                let received = guest.player.received();
                let Some(line) = self.report.guests.get_mut(n) else {
                    continue;
                };
                let other = TONES.get(1 - n).copied().unwrap_or_default();
                check(line, guest, &received, other, seconds, live);
            }
            self.report.cycles += 1;
            k += 1;
        }
        Ok(())
    }
}

/// One check of one guest's return, over the `seconds` since the last.
fn check(
    line: &mut GuestReturnLine,
    guest: &mut Guest,
    received: &vma_io_gst::whip_client::Received,
    other: f64,
    seconds: f64,
    live: bool,
) {
    let pictures = received.pictures.saturating_sub(guest.pictures) as f64 / seconds;
    guest.pictures = received.pictures;
    let samples = received.sound.len() as f64 / seconds;
    line.pictures = received.pictures;
    line.caps.clone_from(&received.caps);
    line.min_pictures_per_s = Some(
        line.min_pictures_per_s
            .map_or(pictures, |m| m.min(pictures)),
    );
    line.min_samples_per_s = Some(line.min_samples_per_s.map_or(samples, |m| m.min(samples)));
    line.not_live += u64::from(!live);
    let (right, margin) = minus(&received.sound, line.tone, other);
    line.min_margin_db = Some(line.min_margin_db.map_or(margin, |m| m.min(margin)));
    line.checks += 1;
    line.minus_ok += u64::from(right);
}

/// The mix-minus in the last second of `sound`: whether the `other` guest's tone is heard and
/// its `own` at least [`MINUS_DB`] under it, and that margin (dB).
fn minus(sound: &[f32], own: f64, other: f64) -> (bool, f64) {
    let tail = sound.len().saturating_sub(ANALYSED);
    let sound = sound.get(tail..).unwrap_or_default();
    let (own, heard) = (tone_power(sound, own), tone_power(sound, other));
    let margin = 10.0 * (heard / own.max(1e-20)).log10();
    let right = sound.len() == ANALYSED && heard > HEARD && margin >= MINUS_DB;
    (right, margin)
}

/// The power of `hz` in `samples` (48 kHz), by a single-bin DFT.
fn tone_power(samples: &[f32], hz: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let w = std::f64::consts::TAU * hz / 48_000.0;
    let (re, im) = samples
        .iter()
        .enumerate()
        .fold((0.0, 0.0), |(re, im), (n, &x)| {
            let a = w * n as f64;
            (re + f64::from(x) * a.cos(), im - f64::from(x) * a.sin())
        });
    (re * re + im * im) / (samples.len() as f64).powi(2)
}

/// An SDP offer posted to the guests' server on this machine, trusting only its
/// `certificate`; the answer when it is accepted (201).
fn post_sdp(
    certificate: &CertificateDer<'static>,
    path: &str,
    offer: &str,
) -> Result<String, String> {
    let error = |e: &dyn std::fmt::Display| format!("{path}: {e}");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate.clone()).map_err(|e| error(&e))?;
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| error(&e))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let name = ServerName::try_from("localhost").map_err(|e| error(&e))?;
    let connection =
        rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| error(&e))?;
    let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, vma_api::guests::GUEST_PORT))
        .map_err(|e| error(&e))?;
    tcp.set_read_timeout(Some(Duration::from_secs(20)))
        .map_err(|e| error(&e))?;
    let mut tls = rustls::StreamOwned::new(connection, tcp);
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{offer}",
        offer.len()
    );
    tls.write_all(request.as_bytes()).map_err(|e| error(&e))?;
    let mut out = Vec::new();
    // The server closes after its answer (`Connection: close`), maybe without a TLS
    // close_notify: what came is the answer.
    if let Err(e) = tls.read_to_end(&mut out)
        && out.is_empty()
    {
        return Err(error(&e));
    }
    let out = String::from_utf8(out).map_err(|e| error(&e))?;
    let (head, body) = out
        .split_once("\r\n\r\n")
        .ok_or_else(|| error(&"no HTTP answer"))?;
    match head.split(' ').nth(1) {
        Some("201") => Ok(body.to_owned()),
        status => Err(error(&format!(
            "HTTP {} {body}",
            status.unwrap_or("(none)")
        ))),
    }
}

fn sleep_until(at: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let left = at.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

pub fn write_report(s: &mut String, r: &GuestLoadReport) {
    use std::fmt::Write as _;
    let master = r.master.map_or(0.0, FrameRate::as_f64);
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "## Invités (7B, G11)\nDeux invités dans le processus, comme un navigateur : chacun son lien, une image mobile et sa tonalité ({} et {} Hz) envoyées par WHIP, son retour reçu par WHEP, par le vrai serveur des invités (HTTPS, 127.0.0.1:{}, certificat auto-signé de VMA). Leur son ne suit pas l'image : tous deux toujours dans le mix. Toutes les {} s, l'invité suivant en Preview (les transitions du soak le passent à l'antenne) et chaque retour vérifié : au moins {:.0} % des images de la cadence maître et des échantillons à 48 kHz, la tonalité de l'autre invité entendue, la sienne au moins {MINUS_DB:.0} dB dessous (*mix-minus*, sur la dernière seconde reçue).\n",
        TONES[0],
        TONES[1],
        vma_api::guests::GUEST_PORT,
        CYCLE.as_secs(),
        SHARE * 100.0,
    );
    if let Some(failure) = &r.failure {
        let _ = writeln!(s, "**Arrêté : {failure}**\n");
    }
    let _ = writeln!(
        s,
        "| Invité | Tonalité | Retour | Images reçues | Images/s (min) | Échantillons/s (min) | *Mix-minus* juste | Écart (min) | Input hors direct |\n|---|---|---|---|---|---|---|---|---|"
    );
    for (n, g) in r.guests.iter().enumerate() {
        let caps = g.caps.as_deref().unwrap_or_default();
        let field = |key: &str| {
            caps.split(", ").find_map(|f| f.strip_prefix(key)).map(|v| {
                v.trim_start_matches("(int)")
                    .trim_start_matches("(string)")
                    .to_owned()
            })
        };
        let format = match (field("encoding-name="), field("width="), field("height=")) {
            (_, Some(w), Some(h)) => format!("{w}×{h}"),
            _ => caps.split(',').next().unwrap_or("—").to_owned(),
        };
        let opt = |v: Option<f64>, digits: usize| {
            v.map_or_else(|| "—".to_owned(), |v| format!("{v:.digits$}"))
        };
        let rates = if r.rates_ok(g) { "" } else { " ❌" };
        let _ = writeln!(
            s,
            "| {} | {} Hz | {format} | {} | {}{rates} (maître {master}) | {}{rates} | {} sur {} | {} dB | {} |",
            n + 1,
            g.tone,
            g.pictures,
            opt(g.min_pictures_per_s, 1),
            opt(g.min_samples_per_s, 0),
            g.minus_ok,
            g.checks,
            opt(g.min_margin_db, 1),
            g.not_live,
        );
    }
    let _ = writeln!(s, "\n| Mesure | Valeur |\n|---|---|");
    let _ = writeln!(s, "| Vérifications | {} |", r.cycles);
    let _ = writeln!(s, "| Invités mis en Preview | {} |", r.previews);
    let _ = writeln!(s, "| Commandes refusées | {} |", r.refused_count);
    for refusal in &r.refused {
        let _ = writeln!(s, "| ↳ | {refusal} |");
    }
    let _ = writeln!(
        s,
        "| Durée | {:.0} s |\n| **Résultat** | **{}** |\n",
        r.elapsed.as_secs_f64(),
        if r.passed() { "réussi" } else { "échoué" }
    );
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn tone(hz: f64, volume: f32) -> Vec<f32> {
        (0..ANALYSED)
            .map(|n| volume * (std::f64::consts::TAU * hz * n as f64 / 48_000.0).sin() as f32)
            .collect()
    }

    #[test]
    fn the_mix_minus_check_hears_the_other_and_not_its_own() {
        let (own, other) = (TONES[0], TONES[1]);
        // Only the other guest: right, a wide margin.
        let (right, margin) = minus(&tone(other, 0.3), own, other);
        assert!(right && margin > 60.0, "{margin}");
        // Its own voice back, 10 dB under the other's: still too loud.
        let mixed: Vec<f32> = tone(own, 0.1)
            .iter()
            .zip(tone(other, 0.3))
            .map(|(a, b)| a + b)
            .collect();
        let (right, margin) = minus(&mixed, own, other);
        assert!(!right && (9.0..11.0).contains(&margin), "{margin}");
        // Silence, or less than a second: wrong (the other guest is not heard).
        assert!(!minus(&vec![0.0; ANALYSED], own, other).0);
        assert!(!minus(&tone(other, 0.3)[..ANALYSED / 2], own, other).0);
        // A longer stretch: its last second counts.
        let mut late = tone(own, 0.3);
        late.extend(tone(other, 0.3));
        assert!(minus(&late, own, other).0);
    }
}
