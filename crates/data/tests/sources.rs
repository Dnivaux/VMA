//! H6: data sources read from files and addresses: the bound fields follow the row chosen,
//! its automatic advance and its loop; a file changed is read again; a source that cannot be
//! read keeps its last values and says so. Spreadsheets: XLSX and ODS, a sheet chosen.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use vma_core::{FrameRate, InputId, Resolution};
use vma_data::{Options, Output, Runner, parse};
use vma_engine::{
    Command, DataFormat, DataLocation, Event, Format, InputSpec, State, TitleSource, TitleTemplate,
};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

#[test]
fn spreadsheets_are_read_by_sheet() {
    let header = Options {
        header: true,
        ..Options::default()
    };
    let xlsx = parse(
        &fixture("effectif.xlsx"),
        DataFormat::Auto,
        "effectif.xlsx",
        &header,
    )
    .unwrap();
    assert_eq!(xlsx.columns, ["Numéro", "Nom", "Poste"]);
    assert_eq!(xlsx.cell(1, "Nom"), Some("Kévin Moreau"));
    assert_eq!(
        xlsx.cell(0, "Numéro"),
        Some("1"),
        "a number written without « .0 »"
    );
    let officials = Options {
        sheet: "officiels",
        header: true,
        ..Options::default()
    };
    let other = parse(
        &fixture("effectif.xlsx"),
        DataFormat::Spreadsheet,
        "",
        &officials,
    )
    .unwrap();
    assert_eq!(other.cell(0, "Arbitre"), Some("Lina Roux"));
    let missing = Options {
        sheet: "Visiteur",
        header: true,
        ..Options::default()
    };
    let error = parse(
        &fixture("effectif.xlsx"),
        DataFormat::Auto,
        "a.xlsx",
        &missing,
    )
    .unwrap_err();
    assert!(error.contains("Visiteur"), "{error}");
    // Found by its content, without a name.
    let ods = parse(&fixture("effectif.ods"), DataFormat::Auto, "", &header).unwrap();
    assert_eq!(ods.cell(0, "Poste"), Some("Gardienne"));
    assert_eq!(ods.cell(1, "Numéro"), Some("7"));
}

/// A show with a lower third (input 1).
fn show() -> (State, InputId) {
    let mut state = State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::HD_1080,
    });
    state
        .apply(&Command::AddInput {
            spec: InputSpec::Title {
                template: TitleTemplate::Builtin("bandeau".into()),
            },
            name: None,
        })
        .unwrap();
    let id = state.inputs[0].id;
    (state, id)
}

fn bind(state: &mut State, input: InputId, location: DataLocation, auto_secs: u32) {
    let mut source = TitleSource::new(location);
    source.bindings.insert("Nom".into(), "Nom".into());
    source.bindings.insert("Fonction".into(), "Poste".into());
    source.auto_secs = auto_secs;
    state
        .apply(&Command::SetTitleSource {
            input,
            source: Some(source),
        })
        .unwrap();
}

/// A tick at `at`, what it asked for applied as `vma-control` would; returns the commands.
fn tick(runner: &mut Runner, state: &mut State, at: Instant) -> Vec<Command> {
    let outputs = runner.tick(state, at);
    apply(state, outputs)
}

fn apply(state: &mut State, outputs: Vec<Output>) -> Vec<Command> {
    let mut commands = Vec::new();
    for output in outputs {
        match output {
            Output::Status(input, status) => {
                state.apply_event(&Event::DataSource { input, status });
            }
            Output::Command(command) => {
                state.apply(&command).unwrap();
                commands.push(command);
            }
        }
    }
    commands
}

fn field(state: &State, name: &str) -> Option<String> {
    state.inputs[0]
        .title
        .as_ref()
        .unwrap()
        .fields
        .get(name)
        .cloned()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vma-data-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn a_file_is_followed_row_by_row_and_read_again() {
    let path = temp("joueurs.csv");
    std::fs::write(
        &path,
        "Nom;Poste\nZoë Martin;Gardienne\nKévin Moreau;Ailier\nLina Roux;Pivot\n",
    )
    .unwrap();
    let (mut state, id) = show();
    bind(&mut state, id, DataLocation::File(path.clone()), 0);
    let mut runner = Runner::new();
    let t0 = Instant::now();
    let sent = tick(&mut runner, &mut state, t0);
    assert_eq!(
        sent,
        [Command::SetTitleFields {
            input: id,
            fields: vec![
                ("Fonction".into(), "Gardienne".into()),
                ("Nom".into(), "Zoë Martin".into())
            ],
        }]
    );
    let data = state.inputs[0]
        .title
        .as_ref()
        .unwrap()
        .data
        .clone()
        .unwrap();
    assert_eq!((data.rows, data.columns.len(), data.error), (3, 2, None));
    // Nothing changed: nothing sent.
    assert!(tick(&mut runner, &mut state, t0).is_empty());
    // The next row, then round (it loops by default) from the last.
    state
        .apply(&Command::SelectDataRow { input: id, row: 2 })
        .unwrap();
    tick(&mut runner, &mut state, t0);
    assert_eq!(field(&state, "Nom").as_deref(), Some("Lina Roux"));
    state
        .apply(&Command::StepDataRow {
            input: id,
            forward: true,
        })
        .unwrap();
    tick(&mut runner, &mut state, t0);
    assert_eq!(field(&state, "Nom").as_deref(), Some("Zoë Martin"));
    // A row beyond the last is the last.
    state
        .apply(&Command::SelectDataRow { input: id, row: 99 })
        .unwrap();
    let source = state.inputs[0]
        .title
        .as_ref()
        .unwrap()
        .source
        .clone()
        .unwrap();
    assert_eq!(source.row, 2);
    // The file changed: read again once its date is checked (every second).
    std::fs::write(&path, "Nom;Poste\nA;a\nB;b\nC;Capitaine\n").unwrap();
    let later = t0 + Duration::from_secs(2);
    tick(&mut runner, &mut state, later);
    assert_eq!(field(&state, "Fonction").as_deref(), Some("Capitaine"));
    // Gone: the last values kept, the reason said.
    std::fs::remove_file(&path).unwrap();
    let sent = tick(&mut runner, &mut state, later + Duration::from_secs(2));
    assert!(sent.is_empty());
    assert_eq!(field(&state, "Fonction").as_deref(), Some("Capitaine"));
    let data = state.inputs[0]
        .title
        .as_ref()
        .unwrap()
        .data
        .clone()
        .unwrap();
    assert!(
        data.error
            .as_deref()
            .is_some_and(|e| e.contains("source illisible")),
        "{data:?}"
    );
    assert_eq!(data.rows, 3, "what was read is kept");
}

#[test]
fn rows_advance_by_themselves_and_loop() {
    let path = temp("infos.txt");
    std::fs::write(&path, "Première\nDeuxième\nTroisième\n").unwrap();
    let (mut state, id) = show();
    let mut source = TitleSource::new(DataLocation::File(path));
    source.format = DataFormat::Text;
    source.header = false;
    source.bindings.insert("Nom".into(), "1".into());
    source.auto_secs = 5;
    state
        .apply(&Command::SetTitleSource {
            input: id,
            source: Some(source),
        })
        .unwrap();
    let mut runner = Runner::new();
    let t0 = Instant::now();
    tick(&mut runner, &mut state, t0);
    assert_eq!(field(&state, "Nom").as_deref(), Some("Première"));
    let names: Vec<String> = (1..=4)
        .map(|n| {
            let at = t0 + Duration::from_secs(5 * n);
            let steps = tick(&mut runner, &mut state, at);
            assert!(
                steps.contains(&Command::StepDataRow {
                    input: id,
                    forward: true
                }),
                "{steps:?}"
            );
            // The new row's values on the next look.
            tick(&mut runner, &mut state, at);
            field(&state, "Nom").unwrap()
        })
        .collect();
    assert_eq!(names, ["Deuxième", "Troisième", "Première", "Deuxième"]);
    // Not before its time.
    let early = t0 + Duration::from_secs(22);
    assert!(tick(&mut runner, &mut state, early).is_empty());
}

/// A local server: answers `body` to each request, `count` times, then stops.
fn serve(body: &'static str, count: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(count) {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/csv; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("http://{address}/joueurs.csv")
}

#[test]
fn an_address_is_read_every_few_seconds_and_kept_when_unreachable() {
    let url = serve("Nom,Poste\nZoë Martin,Gardienne\n", 1);
    let (mut state, id) = show();
    bind(&mut state, id, DataLocation::Url(url), 0);
    let mut runner = Runner::new();
    let t0 = Instant::now();
    tick(&mut runner, &mut state, t0);
    assert_eq!(field(&state, "Nom").as_deref(), Some("Zoë Martin"));
    // Before its time (10 s by default): not read again.
    let sent = tick(&mut runner, &mut state, t0 + Duration::from_secs(5));
    assert!(sent.is_empty());
    // The server is gone: the reason said, the values kept.
    tick(&mut runner, &mut state, t0 + Duration::from_secs(11));
    let data = state.inputs[0]
        .title
        .as_ref()
        .unwrap()
        .data
        .clone()
        .unwrap();
    assert!(data.error.is_some(), "{data:?}");
    assert_eq!(field(&state, "Nom").as_deref(), Some("Zoë Martin"));
    let _ = id;
}
