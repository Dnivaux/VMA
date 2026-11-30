//! The sound director's decisions (ADR 0020 § 7): dated levels of the microphones → the shot
//! wanted on air. A pure function of what it hears and of what is on air: no clock, no I/O,
//! tested without VMA (G10).
//!
//! - **Who speaks**: each microphone has its own noise floor (falls at once, rises slowly).
//!   A voice is heard when its level is above that floor by `threshold_db` (and above
//!   `min_level_db`) and within `dominance_db` of the loudest microphone: a microphone also
//!   hears the others' voices, softer, and that crosstalk is no voice. A voice speaks once it
//!   is heard for `onset_ms`, and stops once it is no longer heard for `hang_ms` (pauses
//!   between words and phrases; a listener's « oui » in such a pause is two voices at once,
//!   not a new speaker).
//! - **Shot**: one voice → its camera; several for `together_ms` (dropouts shorter than
//!   `hang_ms` do not count) → the wide shot; nobody → the shot stays. No shot is left before
//!   `min_shot_ms`; a voice's shot that lasts `max_shot_ms` gives way to the wide shot.

use serde::{Deserialize, Serialize};

/// How the director listens and cuts. Times in milliseconds, levels in dBFS.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub min_shot_ms: u64,
    pub max_shot_ms: u64,
    /// Several voices at once for this long: the wide shot.
    pub together_ms: u64,
    /// Above the microphone's noise floor.
    pub threshold_db: f32,
    pub hysteresis_db: f32,
    /// Below this, never speech.
    pub min_level_db: f32,
    /// Speaking voices this far below the loudest one are crosstalk.
    pub dominance_db: f32,
    pub onset_ms: u64,
    pub hang_ms: u64,
    /// How fast a microphone's noise floor rises, dB per second.
    pub floor_rise_db_per_s: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            min_shot_ms: 3_000,
            max_shot_ms: 20_000,
            together_ms: 1_500,
            threshold_db: 10.0,
            hysteresis_db: 4.0,
            min_level_db: -50.0,
            dominance_db: 8.0,
            onset_ms: 250,
            hang_ms: 700,
            floor_rise_db_per_s: 0.5,
        }
    }
}

/// A shot the director chooses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shot {
    /// The camera of voice `n` (its position in the settings).
    Voice(usize),
    Wide,
}

/// What is on air, as the director sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnAir {
    /// `None`: an input the director does not choose (a graphic, a video…).
    pub shot: Option<Shot>,
    /// Since when (same time base as the levels).
    pub since_ms: u64,
}

/// Lowest level considered (silence is −∞).
const FLOOR_DB: f32 = -120.0;

#[derive(Debug, Clone, Copy)]
struct Voice {
    floor: Option<f32>,
    level: f32,
    last_ms: Option<u64>,
    speaking: bool,
    /// Heard (or not heard) without a break since then.
    heard_since: Option<u64>,
    unheard_since: Option<u64>,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            floor: None,
            level: FLOOR_DB,
            last_ms: None,
            speaking: false,
            heard_since: None,
            unheard_since: None,
        }
    }
}

impl Voice {
    /// The level at `t`: the floor follows it.
    fn measure(&mut self, t: u64, level: f32, s: &Settings) {
        let level = level.max(FLOOR_DB);
        let dt_s = self
            .last_ms
            .map_or(0.0, |last| t.saturating_sub(last) as f32 / 1000.0);
        self.last_ms = Some(t);
        self.level = level;
        self.floor = Some(match self.floor {
            Some(floor) if level >= floor => level.min(floor + s.floor_rise_db_per_s * dt_s),
            _ => level,
        });
    }

    /// Above its floor (by more when it already speaks: hysteresis).
    fn above_floor(&self, s: &Settings) -> bool {
        let floor = self.floor.unwrap_or(FLOOR_DB);
        let on = (floor + s.threshold_db).max(s.min_level_db);
        let threshold = if self.speaking {
            on - s.hysteresis_db
        } else {
            on
        };
        self.level > threshold
    }

    /// Whether it is heard at `t`: speaks after `onset_ms`, stops after `hang_ms`.
    fn hear(&mut self, t: u64, heard: bool, s: &Settings) {
        if heard {
            self.unheard_since = None;
            let since = *self.heard_since.get_or_insert(t);
            if t.saturating_sub(since) >= s.onset_ms {
                self.speaking = true;
            }
        } else {
            self.heard_since = None;
            let since = *self.unheard_since.get_or_insert(t);
            if t.saturating_sub(since) >= s.hang_ms {
                self.speaking = false;
            }
        }
    }
}

/// The director: hears, then decides.
#[derive(Debug, Clone)]
pub struct Director {
    settings: Settings,
    voices: Vec<Voice>,
    has_wide: bool,
    together_since: Option<u64>,
    /// The last time several voices spoke at once.
    together_last: u64,
    active: Vec<bool>,
}

impl Director {
    /// `voices` microphones (each with its camera); `has_wide`: a wide shot exists.
    pub fn new(settings: Settings, voices: usize, has_wide: bool) -> Self {
        Self {
            settings,
            voices: vec![Voice::default(); voices],
            has_wide,
            together_since: None,
            together_last: 0,
            active: vec![false; voices],
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The voices that speak (crosstalk set aside), after the latest [`Self::step`].
    pub fn active(&self) -> &[bool] {
        &self.active
    }

    /// Hears the levels of the microphones at `t_ms` (`None`: silence or not measured; extra
    /// levels are ignored, missing ones are silence) and returns the shot to cut to now, if
    /// any.
    pub fn step(&mut self, t_ms: u64, levels: &[Option<f32>], on_air: OnAir) -> Option<Shot> {
        let s = self.settings;
        for (n, voice) in self.voices.iter_mut().enumerate() {
            let level = levels.get(n).copied().flatten().unwrap_or(FLOOR_DB);
            voice.measure(t_ms, level, &s);
        }
        let loudest = self
            .voices
            .iter()
            .filter(|v| v.above_floor(&s))
            .map(|v| v.level)
            .fold(f32::NEG_INFINITY, f32::max);
        for (active, voice) in self.active.iter_mut().zip(&mut self.voices) {
            let heard = voice.above_floor(&s) && voice.level >= loudest - s.dominance_db;
            voice.hear(t_ms, heard, &s);
            *active = voice.speaking;
        }
        let mut speakers = self
            .active
            .iter()
            .enumerate()
            .filter(|(_, a)| **a)
            .map(|(n, _)| n);
        let first = speakers.next();
        let several = speakers.next().is_some();
        if several {
            self.together_since.get_or_insert(t_ms);
            self.together_last = t_ms;
        } else if t_ms.saturating_sub(self.together_last) > s.hang_ms {
            self.together_since = None;
        }
        let age = t_ms.saturating_sub(on_air.since_ms);
        if self.has_wide && matches!(on_air.shot, Some(Shot::Voice(_))) && age >= s.max_shot_ms {
            return Some(Shot::Wide);
        }
        let wanted = match (first, several) {
            (None, _) => return None,
            (Some(n), false) => Shot::Voice(n),
            (Some(_), true) => {
                let together = self
                    .together_since
                    .is_some_and(|since| t_ms.saturating_sub(since) >= s.together_ms);
                if !(self.has_wide && together) {
                    return None;
                }
                Shot::Wide
            }
        };
        if on_air.shot == Some(wanted) || age < s.min_shot_ms {
            return None;
        }
        Some(wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the director every 50 ms over `levels(t)`, cutting at once; the shots taken. On
    /// air at first: the wide shot, since 0 (so no cut before 3 s).
    fn run(
        director: &mut Director,
        until_ms: u64,
        levels: impl Fn(u64) -> Vec<Option<f32>>,
    ) -> Vec<(u64, Shot)> {
        let mut on_air = OnAir {
            shot: Some(Shot::Wide),
            since_ms: 0,
        };
        let mut cuts = Vec::new();
        for t in (0..until_ms).step_by(50) {
            if let Some(shot) = director.step(t, &levels(t), on_air) {
                on_air = OnAir {
                    shot: Some(shot),
                    since_ms: t,
                };
                cuts.push((t, shot));
            }
        }
        cuts
    }

    const QUIET: Option<f32> = Some(-62.0);

    #[test]
    fn one_voice_gets_its_camera_after_the_onset() {
        let mut d = Director::new(Settings::default(), 2, true);
        let cuts = run(&mut d, 10_000, |t| {
            vec![if t >= 4_000 { Some(-20.0) } else { QUIET }, QUIET]
        });
        assert_eq!(cuts, [(4_250, Shot::Voice(0))]);
    }

    #[test]
    fn crosstalk_is_not_a_voice() {
        // Voice 1 hears voice 0 15 dB softer: well above its floor, yet not a speaker.
        let mut d = Director::new(Settings::default(), 2, true);
        let cuts = run(&mut d, 10_000, |t| {
            if t >= 4_000 {
                vec![Some(-20.0), Some(-35.0)]
            } else {
                vec![QUIET, QUIET]
            }
        });
        assert_eq!(cuts, [(4_250, Shot::Voice(0))]);
        assert_eq!(d.active(), [true, false]);
    }

    #[test]
    fn two_voices_together_get_the_wide_shot_and_no_shot_is_shorter_than_the_minimum() {
        let mut d = Director::new(Settings::default(), 2, true);
        let cuts = run(&mut d, 12_000, |t| match t {
            0..4_000 => vec![QUIET, QUIET],
            4_000..5_000 => vec![Some(-20.0), QUIET],
            // Voice 1 joins at 5 s: wide 1.5 s later… but not before 3 s on voice 0.
            _ => vec![Some(-20.0), Some(-22.0)],
        });
        assert_eq!(cuts, [(4_250, Shot::Voice(0)), (7_250, Shot::Wide)]);
    }

    #[test]
    fn a_long_shot_gives_way_to_the_wide_shot_then_comes_back() {
        let mut d = Director::new(Settings::default(), 1, true);
        let cuts = run(&mut d, 34_000, |t| {
            vec![if t >= 4_000 { Some(-20.0) } else { QUIET }]
        });
        assert_eq!(
            cuts,
            [
                (4_250, Shot::Voice(0)),
                (24_250, Shot::Wide),
                (27_250, Shot::Voice(0))
            ]
        );
    }

    #[test]
    fn a_pause_keeps_the_shot_and_silence_cuts_nothing() {
        let mut d = Director::new(Settings::default(), 2, true);
        let cuts = run(&mut d, 20_000, |t| match t {
            4_000..8_000 => vec![Some(-20.0), QUIET],
            // A breath of 400 ms between two phrases, then silence.
            8_000..8_400 => vec![QUIET, QUIET],
            8_400..11_000 => vec![Some(-20.0), QUIET],
            _ => vec![QUIET, QUIET],
        });
        assert_eq!(cuts, [(4_250, Shot::Voice(0))]);
    }

    #[test]
    fn a_rising_floor_does_not_turn_a_hum_into_a_voice() {
        // A steady hum of −40 dBFS from the start is the microphone's floor, not speech.
        let mut d = Director::new(Settings::default(), 1, true);
        let cuts = run(&mut d, 10_000, |_| vec![Some(-40.0)]);
        assert!(cuts.is_empty(), "{cuts:?}");
    }

    #[test]
    fn without_a_wide_shot_two_voices_keep_the_shot() {
        let mut d = Director::new(Settings::default(), 2, false);
        let cuts = run(&mut d, 30_000, |t| match t {
            0..1_000 => vec![QUIET, QUIET],
            _ => vec![Some(-20.0), Some(-21.0)],
        });
        assert!(cuts.is_empty(), "{cuts:?}");
    }

    #[test]
    fn an_input_chosen_by_the_operator_stays_while_nobody_speaks() {
        let mut d = Director::new(Settings::default(), 1, true);
        let other = OnAir {
            shot: None,
            since_ms: 0,
        };
        for t in (0..10_000).step_by(50) {
            assert_eq!(d.step(t, &[QUIET], other), None);
        }
        let mut cut = None;
        for t in (10_000..12_000).step_by(50) {
            cut = cut.or(d.step(t, &[Some(-20.0)], other).map(|s| (t, s)));
        }
        assert_eq!(cut, Some((10_250, Shot::Voice(0))));
    }
}
