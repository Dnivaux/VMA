//! `vma-auto` against VMA's real native API (a headless engine, levels set by the test): it
//! introduces itself, does nothing while « Automate » is off, puts on air the camera of the
//! voice that speaks once allowed, and leaves VMA's state when stopped (G9, G10 end to end).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vma_api::{Api, ApiConfig, ServerStatus};
use vma_auto::config::{Config, VoiceConfig};
use vma_auto::director::Settings;
use vma_core::{FrameRate, InputId, Resolution, Rgb8};
use vma_engine::{Command, Format, InputSpec, Level, MeterReading, Source, State, headless};

fn wait_for(state: &vma_engine::StateReader, what: &str, test: impl Fn(&State) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !test(&state.load()) {
        assert!(
            Instant::now() < deadline,
            "{what}: {:?}",
            state.load().program
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_sound_director_switches_through_vma() {
    let (commands, state) = headless(State::new(Format {
        rate: FrameRate::FPS_50,
        resolution: Resolution::HD_1080,
    }))
    .unwrap();
    let names = ["Caméra large", "Caméra 1", "Caméra 2", "Micro 1", "Micro 2"];
    for (n, name) in names.iter().enumerate() {
        commands
            .send(
                Source::Ui,
                Command::AddInput {
                    spec: InputSpec::Color {
                        color: Rgb8::new(n as u8 * 40, 0, 0),
                    },
                    name: Some((*name).into()),
                },
            )
            .unwrap();
    }
    wait_for(&state, "inputs", |s| s.inputs.len() == names.len());
    let id = |name: &str| {
        state
            .load()
            .inputs
            .iter()
            .find(|i| i.name == name)
            .unwrap()
            .id
    };
    let (wide, cam1, cam2, mic1, mic2) = (
        id("Caméra large"),
        id("Caméra 1"),
        id("Caméra 2"),
        id("Micro 1"),
        id("Micro 2"),
    );
    assert_eq!(state.load().program, Some(wide));

    // The microphones' levels, as the test says (RMS, dBFS).
    let levels: Arc<Mutex<HashMap<InputId, f32>>> =
        Arc::new(Mutex::new(HashMap::from([(mic1, -62.0), (mic2, -62.0)])));
    let config = ApiConfig {
        native: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        compat_http: None,
        compat_tcp: None,
    };
    let api = Api::start(&config, commands.clone(), state.clone()).unwrap();
    let ServerStatus::Listening(address) = api.status().native.clone() else {
        panic!("{:?}", api.status());
    };
    let read = Arc::clone(&levels);
    api.set_levels(Arc::new(move |level| {
        let Level::Input(input) = level else {
            return None;
        };
        let db = *read.lock().unwrap().get(&input)?;
        let linear = 10f32.powf(db / 20.0);
        let r = MeterReading {
            peak: [linear; 2],
            hold: [linear; 2],
            rms: [linear; 2],
        };
        Some([r, r])
    }));

    let auto = Config {
        url: format!("ws://{address}/automate"),
        voices: vec![
            VoiceConfig {
                microphone: "Micro 1".into(),
                camera: "Caméra 1".into(),
            },
            VoiceConfig {
                microphone: "Micro 2".into(),
                camera: "Caméra 2".into(),
            },
        ],
        wide: Some("Caméra large".into()),
        settings: Settings {
            min_shot_ms: 1_000,
            ..Settings::default()
        },
        ..Config::example()
    };
    let stop = Arc::new(AtomicBool::new(false));
    let running = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || vma_auto::client::run(&auto, &stop))
    };
    wait_for(&state, "connected", |s| {
        s.automation
            .automates
            .first()
            .is_some_and(|a| a.name == "Réalisateur au son")
    });

    // « Automate » off: a voice changes nothing.
    levels.lock().unwrap().insert(mic1, -20.0);
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(state.load().program, Some(wide));

    commands
        .send(Source::Ui, Command::SetAutomation { enabled: true })
        .unwrap();
    wait_for(&state, "voice 1 on air", |s| s.program == Some(cam1));
    let switched = Instant::now();
    {
        let mut levels = levels.lock().unwrap();
        levels.insert(mic1, -62.0);
        levels.insert(mic2, -21.0);
    }
    wait_for(&state, "voice 2 on air", |s| s.program == Some(cam2));
    assert!(switched.elapsed() >= Duration::from_millis(900), "min shot");

    // Both at once for long enough: the wide shot.
    levels.lock().unwrap().insert(mic1, -20.0);
    wait_for(&state, "wide shot", |s| s.program == Some(wide));

    stop.store(true, Ordering::Relaxed);
    running.join().unwrap();
    wait_for(&state, "gone", |s| s.automation.automates.is_empty());
}
