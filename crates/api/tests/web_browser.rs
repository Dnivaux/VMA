//! H14 (Phase 8C step 7): the web controller's page in a real browser — Chromium without a
//! window, driven by its DevTools protocol: it connects by the link, cuts, edits a title,
//! scores, follows the tally.
//!
//! Ignored by default (it needs Chromium):
//! `VMA_CHROMIUM=/usr/bin/chromium cargo test -p vma-api --test web_browser -- --ignored`
//! (without `VMA_CHROMIUM`: `chromium` on the PATH).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use vma_api::web::WebSettings;
use vma_api::{Api, ApiConfig, ServerStatus};
use vma_core::{FrameRate, Resolution, Rgb8};
use vma_engine::{
    Command, Event, Format, InputSpec, State, TemplateInfo, TitleField, TitleFieldKind,
    TitleTemplate, headless,
};

/// Two colours (1 on Program, 2 in Preview) and a lower third whose layout is known.
fn state() -> State {
    let mut state = State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::HD_1080,
    });
    for r in [10, 20] {
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Color {
                    color: Rgb8::new(r, 0, 0),
                },
                name: Some(format!("Caméra {}", r / 10)),
            })
            .unwrap();
    }
    state
        .apply(&Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin("bandeau".into()),
            },
            name: Some("Bandeau".into()),
        })
        .unwrap();
    let title = state.inputs[2].id;
    let field = |name: &str, default: &str| TitleField {
        name: name.into(),
        kind: TitleFieldKind::Text,
        default: default.into(),
    };
    state.apply_event(&Event::TitleTemplate {
        input: title,
        template: TemplateInfo {
            fields: vec![field("Nom", "Prénom Nom"), field("Fonction", "Fonction")],
            clocks: Vec::new(),
            data: Vec::new(),
        },
    });
    state
}

struct Browser {
    child: std::process::Child,
    dir: std::path::PathBuf,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A DevTools session on the browser's first page.
struct Page {
    ws: Socket,
    next: u64,
}

impl Page {
    async fn send(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let message = json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(Message::Text(message.to_string().into()))
            .await
            .unwrap();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), self.ws.next()).await;
            let Ok(Some(Ok(Message::Text(text)))) = next else {
                panic!("no DevTools answer to {method}");
            };
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["id"] == id {
                return value;
            }
        }
    }

    /// Evaluates `expression` in the page, its value.
    async fn eval(&mut self, expression: &str) -> Value {
        let answer = self
            .send(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            )
            .await;
        answer["result"]["result"]["value"].clone()
    }

    /// Waits up to 5 s for `expression` to be true in the page.
    async fn until(&mut self, expression: &str) {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if self.eval(expression).await == json!(true) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("not true within 5 s: {expression}");
    }
}

fn wait_for(test: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !test() {
        assert!(Instant::now() < end, "not within 5 s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs Chromium (VMA_CHROMIUM or chromium on the PATH)"]
fn the_page_drives_vma_in_a_browser() {
    let chromium = std::env::var("VMA_CHROMIUM").unwrap_or_else(|_| "chromium".into());
    let (commands, reader) = headless(state()).unwrap();
    let mut settings = WebSettings {
        open: true,
        port: 0,
        ..WebSettings::default()
    };
    settings.complete();
    let mut api = Api::start(
        &ApiConfig {
            native: None,
            compat_http: None,
            compat_tcp: None,
        },
        commands,
        reader.clone(),
    )
    .unwrap();
    api.start_web(&settings, None);
    wait_for(|| matches!(api.web_status(), ServerStatus::Listening(_)));
    let ServerStatus::Listening(bound) = api.web_status() else {
        unreachable!()
    };
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, bound.port()));
    let link = format!("http://{at}/?k={}", settings.token);

    let dir = std::env::temp_dir().join(format!("vma-chromium-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let child = std::process::Command::new(&chromium)
        .args([
            "--headless=new",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-gpu",
            "--remote-debugging-port=0",
            "--window-size=1024,768",
            &format!("--user-data-dir={}", dir.display()),
            "about:blank",
        ])
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("Chromium");
    let _browser = Browser {
        child,
        dir: dir.clone(),
    };
    let port_file = dir.join("DevToolsActivePort");
    wait_for(|| {
        port_file.exists()
            && std::fs::read_to_string(&port_file).is_ok_and(|t| t.lines().count() >= 2)
    });
    let devtools: u16 = std::fs::read_to_string(&port_file)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        // The page target.
        let list = reqwest_list(devtools).await;
        let target = list
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["type"] == "page")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = format!("ws://127.0.0.1:{devtools}/devtools/page/{target}");
        let (ws, _) = tokio_tungstenite::connect_async(target).await.unwrap();
        let mut page = Page { ws, next: 0 };
        page.send("Page.enable", json!({})).await;
        page.send("Page.navigate", json!({ "url": link })).await;
        // The link sets the session and the page connects.
        page.until("document.getElementById('link')?.textContent === 'Connecté'")
            .await;
        assert_eq!(
            page.eval("location.search").await,
            json!(""),
            "the token is out of the address"
        );

        // Mixer: the inputs are there; Cut.
        page.eval("document.querySelector('nav button[data-page=mixer]').click()")
            .await;
        page.until("document.querySelectorAll('#input-grid .tile').length === 3")
            .await;
        page.eval("document.querySelector('button[data-call=Cut]').click()")
            .await;
    });
    wait_for(|| reader.load().program == Some(reader.load().inputs[1].id));
    runtime.block_on(async {
        let list = reqwest_list(devtools).await;
        let target = list
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["type"] == "page")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = format!("ws://127.0.0.1:{devtools}/devtools/page/{target}");
        let (ws, _) = tokio_tungstenite::connect_async(target).await.unwrap();
        let mut page = Page { ws, next: 0 };
        // The tile of input 2 shows the Program's tally.
        page.until(
            "document.querySelectorAll('#input-grid .tile')[1].classList.contains('program')",
        )
        .await;

        // Titles: a field typed, « Mettre à jour ».
        page.eval("document.querySelector('nav button[data-page=titles]').click()")
            .await;
        page.until("!!document.getElementById('field-Nom')").await;
        page.eval(
            "const f = document.getElementById('field-Nom'); f.value = 'Zoë Martin'; \
             f.dispatchEvent(new Event('input')); \
             document.getElementById('title-update').click()",
        )
        .await;

        // Match: +1 for the home team.
        page.eval("document.querySelector('nav button[data-page=match]').click()")
            .await;
        page.until("!!document.querySelector('.team[data-side=Home] .plus')")
            .await;
        page.eval("document.querySelector('.team[data-side=Home] .plus').click()")
            .await;
        page.until("document.querySelector('.team[data-side=Home] .score').textContent === '1'")
            .await;

        // Tally: input 2 on air: the whole screen red.
        page.eval(
            "document.querySelector('nav button[data-page=tally]').click(); \
             const s = document.getElementById('tally-select'); s.value = '2'; \
             s.dispatchEvent(new Event('change'))",
        )
        .await;
        page.until("document.getElementById('tally-screen').classList.contains('program')")
            .await;
    });
    let state = reader.load();
    let title = state.inputs[2].title.as_ref().unwrap();
    assert_eq!(
        title.fields.get("Nom").map(String::as_str),
        Some("Zoë Martin")
    );
    assert_eq!(state.sport.game.score(vma_engine::TeamSide::Home).score, 1);
}

/// The browser's targets (`/json/list` of its DevTools port), read to their length.
async fn reqwest_list(port: u16) -> Value {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let read = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream
            .write_all(b"GET /json/list HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut answer = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let n = stream.read(&mut buffer).await.unwrap();
            if n == 0 {
                break;
            }
            answer.extend_from_slice(&buffer[..n]);
            let text = String::from_utf8_lossy(&answer);
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                });
                if length.is_some_and(|len| body.len() >= len) {
                    return serde_json::from_str(body).unwrap();
                }
            }
        }
        let text = String::from_utf8_lossy(&answer);
        serde_json::from_str(text.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("DevTools /json/list")
}
