//! The settings file of `vma-auto` (JSON): which microphone shows which camera, the wide
//! shot, the transition, how the director listens. Inputs are named as in VMA (their name, or
//! their key), so that the file survives a project reopened.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::director::Settings;

/// Where VMA's native API waits for automates (this machine, default port).
pub const DEFAULT_URL: &str = "ws://127.0.0.1:8090/automate";
pub const DEFAULT_NAME: &str = "Réalisateur au son";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_url")]
    pub url: String,
    /// How VMA shows this automate.
    #[serde(default = "default_name")]
    pub name: String,
    /// One per person: the microphone, and the camera that shows that person.
    pub voices: Vec<VoiceConfig>,
    /// The camera that shows everybody (several voices at once, a shot that lasts).
    #[serde(default)]
    pub wide: Option<String>,
    #[serde(default)]
    pub transition: Transition,
    /// The levels listened to: after the fader by default (a muted microphone is not on air,
    /// the operator balances the voices with the faders), or before.
    #[serde(default)]
    pub levels: LevelPoint,
    #[serde(default)]
    pub settings: Settings,
}

fn default_url() -> String {
    DEFAULT_URL.to_owned()
}

fn default_name() -> String {
    DEFAULT_NAME.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceConfig {
    pub microphone: String,
    pub camera: String,
}

/// How the director cuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Transition {
    #[default]
    Cut,
    /// A Fade of this length.
    Fade { ms: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelPoint {
    Before,
    #[default]
    After,
}

impl LevelPoint {
    pub fn field(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{path} cannot be read: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("{path} is not a valid settings file: {source}")]
    Parse {
        path: String,
        source: serde_json::Error,
    },
    #[error("{0}")]
    Invalid(String),
}

impl Config {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        let config: Self = serde_json::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.display().to_string(),
            source,
        })?;
        config.check()?;
        Ok(config)
    }

    fn check(&self) -> Result<(), ConfigError> {
        if self.voices.is_empty() {
            return Err(ConfigError::Invalid("no voice in the settings".into()));
        }
        let s = &self.settings;
        if s.min_shot_ms == 0 || s.max_shot_ms <= s.min_shot_ms {
            return Err(ConfigError::Invalid(
                "the longest shot must be longer than the shortest".into(),
            ));
        }
        Ok(())
    }

    /// A file to start from: three people and a wide shot, the default settings.
    pub fn example() -> Self {
        Self {
            url: default_url(),
            name: default_name(),
            voices: (1..=3)
                .map(|n| VoiceConfig {
                    microphone: format!("Micro {n}"),
                    camera: format!("Caméra {n}"),
                })
                .collect(),
            wide: Some("Caméra large".into()),
            transition: Transition::Cut,
            levels: LevelPoint::After,
            settings: Settings::default(),
        }
    }

    /// The command that puts `input` (its id in VMA) on air.
    pub fn command(&self, input: u64) -> Value {
        match self.transition {
            Transition::Cut => json!({ "CutDirect": { "input": input } }),
            Transition::Fade { ms } => {
                json!({ "Mix": { "effect": "Fade", "duration_ms": ms, "input": input } })
            }
        }
    }
}

/// An input of VMA's state named `name`: by its name first, else by its key. Its id and key.
pub fn find_input<'a>(state: &'a Value, name: &str) -> Option<(u64, &'a str)> {
    let inputs = state.get("inputs")?.as_array()?;
    let pick = |field: &str| {
        inputs
            .iter()
            .find(|i| i.get(field).and_then(Value::as_str) == Some(name))
    };
    let input = pick("name").or_else(|| pick("key"))?;
    Some((
        input.get("id")?.as_u64()?,
        input.get("key").and_then(Value::as_str).unwrap_or(""),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_reads_back_and_a_short_file_takes_the_defaults() {
        let text = serde_json::to_string_pretty(&Config::example()).unwrap();
        assert_eq!(
            serde_json::from_str::<Config>(&text).unwrap(),
            Config::example()
        );
        let short: Config = serde_json::from_str(
            r#"{"voices":[{"microphone":"Anne","camera":"Cam A"}],
                "transition":{"fade":{"ms":400}},"settings":{"min_shot_ms":2000}}"#,
        )
        .unwrap();
        assert_eq!(short.url, DEFAULT_URL);
        assert_eq!(short.wide, None);
        assert_eq!(short.settings.min_shot_ms, 2_000);
        assert_eq!(short.settings.max_shot_ms, 20_000);
        assert_eq!(
            short.command(4),
            json!({ "Mix": { "effect": "Fade", "duration_ms": 400, "input": 4 } })
        );
        assert!(serde_json::from_str::<Config>(r#"{"voices":[],"micro":1}"#).is_err());
    }

    #[test]
    fn inputs_are_found_by_name_then_key() {
        let state = json!({ "inputs": [
            { "id": 3, "key": "k-3", "name": "Anne" },
            { "id": 5, "key": "k-5", "name": "Cam A" },
        ]});
        assert_eq!(find_input(&state, "Cam A"), Some((5, "k-5")));
        assert_eq!(find_input(&state, "k-3"), Some((3, "k-3")));
        assert_eq!(find_input(&state, "Bob"), None);
    }
}
