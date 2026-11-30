//! G10 (`phase-7.md`): on three voices, the right shot is on air at least 90 % of the spoken
//! time, and no shot is shorter than the minimum.
//!
//! The voices are synthetic and deterministic (no recording of anybody is kept in the
//! repository): syllables of 100 to 250 ms, gaps between words and between phrases, a level
//! per speaker (balanced by the operator within 4 dB), each microphone hearing the other
//! voices 15 dB softer, and a noise floor. The levels are measured as VMA's meters do (RMS of
//! the last 300 ms) and read 20 times a second, as `vma-auto` receives them. Scripted turns:
//! hand-overs with and without a gap, a voice that overlaps the end of the previous one,
//! short « oui » from a listener (the shot stays), two debates (two voices at once: the wide
//! shot).
//!
//! `VMA_G10_TRACE=51000-53000` prints the levels, the voices heard and the shots between
//! those two instants (ms), to see why a cut came or did not.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    clippy::print_stdout
)]

use vma_auto::director::{Director, OnAir, Settings, Shot};

/// Length of a block of the simulation, ms.
const BLOCK_MS: u64 = 10;
/// The meters' RMS window, in blocks (300 ms).
const RMS_BLOCKS: usize = 30;
/// Levels reach `vma-auto` every 50 ms.
const TICK_MS: u64 = 50;
const VOICES: usize = 3;
/// Speech level of each person, dBFS RMS (after the faders).
const SPEECH_DB: [f64; VOICES] = [-20.0, -22.0, -24.0];
const CROSSTALK_DB: f64 = -15.0;
const NOISE_DB: f64 = -62.0;

/// xorshift64*: the same « recording » every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: u64, high: u64) -> u64 {
        low + (self.next() * (high - low) as f64) as u64
    }
}

#[derive(Debug, Clone, Copy)]
struct Turn {
    voice: usize,
    start: u64,
    end: u64,
    /// A short « oui » while someone else has the floor: it changes no shot.
    aside: bool,
    /// Two people talk at once on purpose: the wide shot is right.
    debate: bool,
}

/// The script of the show: about 3 minutes.
fn script() -> Vec<Turn> {
    let mut turns = Vec::new();
    // The show opens on the wide shot.
    let mut t = 4_000;
    // (voice, length s, gap to the next in ms: negative = overlap)
    let plan: [(usize, u64, i64); 16] = [
        (0, 12, 600),
        (1, 8, 300),
        (2, 10, -300),
        (0, 6, 900),
        (1, 14, 200),
        (2, 5, 700),
        (0, 9, 400),
        (1, 7, -200),
        (2, 13, 500),
        (0, 8, 300),
        (2, 6, 600),
        (1, 11, 400),
        (0, 7, 800),
        (2, 9, 300),
        (1, 6, 500),
        (0, 10, 0),
    ];
    for (n, (voice, secs, gap)) in plan.into_iter().enumerate() {
        let end = t + secs * 1_000;
        turns.push(Turn {
            voice,
            start: t,
            end,
            aside: false,
            debate: false,
        });
        // A listener says « oui » in the middle of some turns.
        if n % 3 == 1 {
            let listener = (voice + 1) % VOICES;
            let at = t + secs * 500;
            turns.push(Turn {
                voice: listener,
                start: at,
                end: at + 600,
                aside: true,
                debate: false,
            });
        }
        // Two debates: the next speaker talks over the end of this turn for 4 s.
        if n == 4 || n == 11 {
            let next = plan[n + 1].0;
            turns.push(Turn {
                voice: next,
                start: end - 4_000,
                end,
                aside: false,
                debate: true,
            });
        }
        t = end.saturating_add_signed(gap);
    }
    turns
}

/// The right shot at `t`: the speaker who has the floor (the latest to have taken it), or the
/// wide shot during a debate; `None` while nobody speaks.
fn truth(turns: &[Turn], t: u64) -> Option<Shot> {
    let now: Vec<&Turn> = turns
        .iter()
        .filter(|turn| !turn.aside && (turn.start..turn.end).contains(&t))
        .collect();
    if now.iter().any(|turn| turn.debate) {
        return Some(Shot::Wide);
    }
    now.iter()
        .max_by_key(|turn| turn.start)
        .map(|turn| Shot::Voice(turn.voice))
}

/// Speech power of each voice, block by block: syllables, word gaps, phrase pauses.
fn speech(turns: &[Turn], end: u64, random: &mut Random) -> Vec<[f64; VOICES]> {
    let blocks = (end / BLOCK_MS) as usize;
    let mut power = vec![[0.0; VOICES]; blocks];
    for turn in turns {
        let mut t = turn.start;
        let mut next_pause = t + random.between(2_000, 4_000);
        while t < turn.end {
            let syllable = random.between(100, 250);
            let gain_db = SPEECH_DB[turn.voice] + 3.0 + (random.next() - 0.5) * 6.0;
            let p = 10f64.powf(gain_db / 10.0);
            for b in (t / BLOCK_MS)..((t + syllable).min(turn.end) / BLOCK_MS) {
                if let Some(block) = power.get_mut(b as usize) {
                    block[turn.voice] += p;
                }
            }
            t += syllable + random.between(30, 150);
            if t >= next_pause {
                t += random.between(300, 700);
                next_pause = t + random.between(2_000, 4_000);
            }
        }
    }
    power
}

#[test]
fn the_right_shot_is_on_air_most_of_the_spoken_time() {
    let turns = script();
    let end = turns.iter().map(|t| t.end).max().unwrap() + 5_000;
    let mut random = Random(0x5EED_1234_ABCD_0042);
    let speech = speech(&turns, end, &mut random);
    let crosstalk = 10f64.powf(CROSSTALK_DB / 10.0);
    let noise = 10f64.powf(NOISE_DB / 10.0);
    // Each microphone: its voice, the others softer, the noise.
    let mics: Vec<[f64; VOICES]> = speech
        .iter()
        .map(|block| {
            std::array::from_fn(|m| {
                let others: f64 = (0..VOICES)
                    .filter(|k| *k != m)
                    .map(|k| block[k] * crosstalk)
                    .sum();
                block[m] + others + noise * (0.8 + 0.4 * random.next())
            })
        })
        .collect();

    let settings = Settings::default();
    let mut director = Director::new(settings, VOICES, true);
    let mut on_air = OnAir {
        shot: Some(Shot::Wide),
        since_ms: 0,
    };
    let mut cuts = vec![(0, Shot::Wide)];
    let (mut spoken, mut right) = (0u64, 0u64);
    for t in (TICK_MS..end).step_by(TICK_MS as usize) {
        let last = (t / BLOCK_MS) as usize;
        let window = &mics[last.saturating_sub(RMS_BLOCKS)..last];
        let levels: Vec<Option<f32>> = (0..VOICES)
            .map(|m| {
                let mean = window.iter().map(|b| b[m]).sum::<f64>() / window.len() as f64;
                Some((10.0 * mean.log10()) as f32)
            })
            .collect();
        if let Some(shot) = truth(&turns, t) {
            spoken += TICK_MS;
            if on_air.shot == Some(shot) {
                right += TICK_MS;
            }
        }
        let cut = director.step(t, &levels, on_air);
        if std::env::var("VMA_G10_TRACE").is_ok_and(|w| {
            w.split_once('-')
                .is_some_and(|(a, b)| (a.parse().unwrap()..b.parse().unwrap()).contains(&t))
        }) {
            println!(
                "{t:>6} {:>6.1?} {:?} truth {:?} air {:?}",
                levels.iter().map(|l| l.unwrap()).collect::<Vec<_>>(),
                director.active(),
                truth(&turns, t),
                on_air.shot
            );
        }
        if let Some(shot) = cut {
            // VMA cuts on the next tick of the master clock: at most one 50 ms step later.
            on_air = OnAir {
                shot: Some(shot),
                since_ms: t + TICK_MS,
            };
            cuts.push((t + TICK_MS, shot));
        }
    }
    let share = right as f64 / spoken as f64;
    println!(
        "spoken {:.1} s, right shot {:.1} s ({:.1} %), {} cuts",
        spoken as f64 / 1000.0,
        right as f64 / 1000.0,
        share * 100.0,
        cuts.len() - 1
    );
    for pair in cuts.windows(2) {
        println!("{:>7} ms {:?}", pair[1].0, pair[1].1);
        assert!(
            pair[1].0 - pair[0].0 >= settings.min_shot_ms,
            "shot of {} ms: {:?}",
            pair[1].0 - pair[0].0,
            pair
        );
    }
    assert!(
        share >= 0.90,
        "right shot {:.1} % of the spoken time",
        share * 100.0
    );
    // Every speaker was shown, and the wide shot for the debates.
    for shot in [Shot::Voice(0), Shot::Voice(1), Shot::Voice(2), Shot::Wide] {
        assert!(
            cuts.iter().skip(1).any(|(_, s)| *s == shot),
            "{shot:?} never"
        );
    }
}
