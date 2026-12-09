//! `--web-load` (Phase 8C, H13, H15): during a soak, the web controller with eight pages
//! open. Four ask for the thumbnails (the Program and the inputs, 5 a second at most); four
//! send calls every 500 ms (the first puts an input in Preview and times its tally, the others
//! adjust the score by 0: a call all the way, the score unchanged). Then what came of it:
//! pages still connected, calls answered, tally delay, pictures a second.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, bail};
use tungstenite::Message;
use tungstenite::client::IntoClientRequest as _;
use vma_api::web::WebSettings;
use vma_api::{Api, ApiConfig, ServerStatus};

const PAGES: usize = 8;
const CALLERS: usize = 4;
const CALL_EVERY: Duration = Duration::from_millis(500);
/// H13: the tally follows within this long.
const TALLY_WITHIN: Duration = Duration::from_millis(200);

#[derive(Debug, Default, Clone)]
pub struct PageReport {
    pub calls: u64,
    pub answered: u64,
    pub errors: u64,
    /// Calls the engine refused for the moment (a Preview while a transition runs).
    pub refused_while_mixing: u64,
    pub program_pictures: u64,
    pub disconnected: bool,
    /// The first errors answered.
    pub error_texts: Vec<String>,
}

#[derive(Debug, Default)]
pub struct WebLoadReport {
    pub pages: Vec<PageReport>,
    /// Delays from a Preview call to the tally showing it.
    pub tally_ms: Vec<f64>,
    pub failure: Option<String>,
    pub elapsed: Duration,
}

impl WebLoadReport {
    /// Program pictures a second of the pages that asked for them (lowest, highest).
    pub fn picture_rate(&self) -> (f64, f64) {
        let secs = self.elapsed.as_secs_f64().max(1.0);
        let rates: Vec<f64> = self
            .pages
            .iter()
            .skip(CALLERS)
            .map(|p| p.program_pictures as f64 / secs)
            .collect();
        let low = rates.iter().copied().fold(f64::INFINITY, f64::min);
        let high = rates.iter().copied().fold(0.0, f64::max);
        (if low.is_finite() { low } else { 0.0 }, high)
    }

    pub fn tally_max(&self) -> f64 {
        self.tally_ms.iter().copied().fold(0.0, f64::max)
    }

    pub fn passed(&self) -> bool {
        let (low, high) = self.picture_rate();
        self.failure.is_none()
            && self.pages.len() == PAGES
            && self
                .pages
                .iter()
                .all(|p| !p.disconnected && p.errors == 0 && p.answered == p.calls)
            && !self.tally_ms.is_empty()
            && self.tally_max() < TALLY_WITHIN.as_secs_f64() * 1000.0
            && low >= 3.0
            && high <= 5.5
    }
}

pub struct WebLoad {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<WebLoadReport>,
}

impl WebLoad {
    /// The web controller of its own (a free port of this machine), fed by the engine.
    pub fn start(
        commands: vma_engine::CommandSender,
        state: vma_engine::StateReader,
        pictures: vma_engine::PluginFrames,
        stream: Option<vma_clock::StreamClock>,
    ) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("vma-web-load".into())
            .spawn(move || {
                let started = Instant::now();
                let mut report = match run(commands, state, pictures, stream, &thread_stop) {
                    Ok(report) => report,
                    Err(e) => WebLoadReport {
                        failure: Some(format!("{e:#}")),
                        ..WebLoadReport::default()
                    },
                };
                report.elapsed = started.elapsed();
                report
            })
            .context("web load thread")?;
        Ok(Self { stop, thread })
    }

    pub fn finish(self) -> WebLoadReport {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap_or_else(|_| WebLoadReport {
            failure: Some("the web load thread panicked".into()),
            ..WebLoadReport::default()
        })
    }
}

fn run(
    commands: vma_engine::CommandSender,
    state: vma_engine::StateReader,
    pictures: vma_engine::PluginFrames,
    stream: Option<vma_clock::StreamClock>,
    stop: &Arc<AtomicBool>,
) -> anyhow::Result<WebLoadReport> {
    let mut settings = WebSettings {
        open: true,
        port: 0,
        ..WebSettings::default()
    };
    settings.complete();
    let no_api = ApiConfig {
        native: None,
        compat_http: None,
        compat_tcp: None,
    };
    let mut api = Api::start(&no_api, commands, state.clone()).context("web load API")?;
    api.set_pictures(Arc::new(pictures));
    if let Some(clock) = stream {
        api.set_stream_clock(clock);
    }
    api.start_web(&settings, None);
    let end = Instant::now() + Duration::from_secs(5);
    let port = loop {
        match api.web_status() {
            ServerStatus::Listening(at) => break at.port(),
            ServerStatus::Failed(why) => bail!("web controller: {why}"),
            ServerStatus::Off if Instant::now() > end => bail!("web controller not started"),
            ServerStatus::Off => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let inputs = state.load().inputs.len().max(1);
    let pages: Vec<JoinHandle<(PageReport, Vec<f64>)>> = (0..PAGES)
        .map(|k| {
            let cookie = settings.cookie();
            let stop = Arc::clone(stop);
            std::thread::Builder::new()
                .name(format!("vma-web-page-{k}"))
                .spawn(move || page(k, at, &cookie, inputs, &stop))
        })
        .collect::<Result<_, _>>()
        .context("page threads")?;
    let mut report = WebLoadReport::default();
    for p in pages {
        let (page, tally) = p
            .join()
            .map_err(|_| anyhow::anyhow!("a page thread panicked"))?;
        report.pages.push(page);
        report.tally_ms.extend(tally);
    }
    drop(api);
    Ok(report)
}

/// One page: `k < CALLERS` sends calls, the others ask for the pictures.
fn page(
    k: usize,
    at: SocketAddr,
    cookie: &str,
    inputs: usize,
    stop: &AtomicBool,
) -> (PageReport, Vec<f64>) {
    let mut report = PageReport::default();
    let mut tally = Vec::new();
    let Ok(mut ws) = connect(at, cookie) else {
        report.disconnected = true;
        return (report, tally);
    };
    let callers = k < CALLERS;
    if !callers {
        let ask = r#"{"images": ["program", "inputs"]}"#;
        if ws.send(Message::Text(ask.into())).is_err() {
            report.disconnected = true;
            return (report, tally);
        }
    }
    let mut next_call = Instant::now() + CALL_EVERY;
    let mut waiting_tally: Option<(usize, Instant)> = None;
    // The input in Preview as the tally last showed it: never the target, since a Preview
    // that changes nothing sends no tally, and the delay read at the next change made by the
    // soak would be its own (up to the next call, 500 ms), not the controller's.
    let mut in_preview: Option<u64> = None;
    let mut turn = 0usize;
    while !stop.load(Ordering::Acquire) {
        if callers && Instant::now() >= next_call {
            turn += 1;
            let call = if k == 0 {
                let mut target = turn % inputs + 1;
                if in_preview == Some(target as u64) {
                    target = target % inputs + 1;
                }
                waiting_tally = Some((target, Instant::now()));
                format!(
                    r#"{{"id": {turn}, "call": {{"Function": "PreviewInput", "Input": {target}}}}}"#
                )
            } else {
                // Value 0: the whole way to the engine and back, the score unchanged (`--match-load`
                // counts its own goals).
                let value = 0;
                let side = if k.is_multiple_of(2) { "Home" } else { "Away" };
                format!(
                    r#"{{"id": {turn}, "call": {{"Function": "ScoreAdjust", "SelectedName": "{side}", "Value": {value}}}}}"#
                )
            };
            if ws.send(Message::Text(call.into())).is_err() {
                report.disconnected = true;
                break;
            }
            report.calls += 1;
            next_call += CALL_EVERY;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                if value.get("id").is_some() {
                    if value.get("ok") == Some(&serde_json::Value::Bool(true)) {
                        report.answered += 1;
                    } else if value
                        .get("error")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|e| e.contains("transition is running"))
                    {
                        // Refused by the engine for now: no tally to wait for.
                        report.refused_while_mixing += 1;
                        report.answered += 1;
                        waiting_tally = None;
                    } else {
                        report.errors += 1;
                        report.answered += 1;
                        if report.error_texts.len() < 3 {
                            report.error_texts.push(
                                value
                                    .get("error")
                                    .map(ToString::to_string)
                                    .unwrap_or_default(),
                            );
                        }
                    }
                }
                if let Some(preview) = value
                    .pointer("/state/tally/preview")
                    .and_then(serde_json::Value::as_array)
                {
                    in_preview = preview.first().and_then(serde_json::Value::as_u64);
                    if let Some((target, since)) = waiting_tally
                        && in_preview == Some(target as u64)
                    {
                        tally.push(since.elapsed().as_secs_f64() * 1000.0);
                        waiting_tally = None;
                    }
                }
            }
            Ok(Message::Binary(bytes)) => {
                if bytes.first() == Some(&0) {
                    report.program_pictures += 1;
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => {
                report.disconnected = true;
                break;
            }
        }
    }
    let _ = ws.close(None);
    (report, tally)
}

fn connect(at: SocketAddr, cookie: &str) -> anyhow::Result<tungstenite::WebSocket<TcpStream>> {
    let stream = TcpStream::connect(at).context("connect")?;
    let mut request = format!("ws://{at}/ws").into_client_request()?;
    request.headers_mut().insert(
        "Cookie",
        format!("{}={cookie}", vma_api::web::COOKIE).parse()?,
    );
    let (ws, _) = tungstenite::client(request, stream).map_err(|e| anyhow::anyhow!("{e}"))?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))
        .context("timeout")?;
    Ok(ws)
}

pub fn write_report(s: &mut String, r: &WebLoadReport) {
    use std::fmt::Write as _;
    // `write!` into a String cannot fail.
    let _ = writeln!(
        s,
        "## Contrôleur web (8C, H13)\nHuit pages ouvertes sur le contrôleur web : quatre demandent les vignettes (Program et inputs), quatre envoient un appel toutes les {} ms (la première met un input en Preview et mesure son tally, les autres `ScoreAdjust` de 0 : un appel jusqu'au moteur, score inchangé).\n",
        CALL_EVERY.as_millis()
    );
    if let Some(failure) = &r.failure {
        let _ = writeln!(s, "**Arrêté : {failure}**\n");
    }
    let (low, high) = r.picture_rate();
    let calls: u64 = r.pages.iter().map(|p| p.calls).sum();
    let answered: u64 = r.pages.iter().map(|p| p.answered).sum();
    let errors: u64 = r.pages.iter().map(|p| p.errors).sum();
    let mixing: u64 = r.pages.iter().map(|p| p.refused_while_mixing).sum();
    let connected = r.pages.iter().filter(|p| !p.disconnected).count();
    let mut tally = r.tally_ms.clone();
    tally.sort_by(f64::total_cmp);
    let p50 = tally.get(tally.len() / 2).copied().unwrap_or(0.0);
    let p99 = tally.get(tally.len() * 99 / 100).copied().unwrap_or(0.0);
    let over = tally
        .iter()
        .filter(|&&ms| ms >= TALLY_WITHIN.as_secs_f64() * 1000.0)
        .count();
    let _ = writeln!(s, "| Mesure | Valeur |\n|---|---|");
    let _ = writeln!(
        s,
        "| Pages connectées jusqu'au bout | {connected} sur {} |",
        r.pages.len()
    );
    let _ = writeln!(
        s,
        "| Appels / répondus / en erreur | {calls} / {answered} / {errors} |"
    );
    let _ = writeln!(
        s,
        "| Preview refusée pendant une transition (attendu : le soak en lance une toutes les 4 s) | {mixing} |"
    );
    let _ = writeln!(
        s,
        "| **Tally après un appel** (p50 · p99 · max, limite {} ms) | **{p50:.0} ms · {p99:.0} ms · {:.0} ms** ({} mesures, {over} au-delà) |",
        TALLY_WITHIN.as_millis(),
        r.tally_max(),
        r.tally_ms.len()
    );
    let _ = writeln!(
        s,
        "| **Images du Program par seconde et par page** (attendu ≤ 5) | **{low:.2} à {high:.2}** |"
    );
    for text in r.pages.iter().flat_map(|p| &p.error_texts).take(5) {
        let _ = writeln!(s, "| ↳ erreur | {text} |");
    }
    let _ = writeln!(
        s,
        "| Durée | {:.0} s |\n| **Résultat** | **{}** |\n",
        r.elapsed.as_secs_f64(),
        if r.passed() { "réussi" } else { "ÉCHEC" }
    );
}
