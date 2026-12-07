//! The title functions of the compat API (Phase 8A step 7, H5): fields (`SetText`,
//! `SetImage`, `SetColor`, `SetTextColour`, visibility), countdowns, presets, animations, and
//! VMA's own `AdjustTitleNumber`.
//!
//! A field is named by `SelectedName` (`Nom` or `Nom.Text`: what follows the first `.` is
//! ignored, as `.Text` / `.Source` of the reference) or by `SelectedIndex` (its rank in the
//! template, from 0); without either, the first field of the right kind. A countdown is one
//! of the template's clocks: `SelectedIndex` its rank among them (from 0), `SelectedName` its
//! number (`1`, or `Chrono1`); without either, the first.

use vma_core::InputId;
use vma_engine::{ClockAction, Command, TitleFieldKind, TitleMotion, TitleState, valid_field_name};

use super::{CompatError, Ctx};

pub(super) fn resolve(cx: &Ctx<'_>, name: &str) -> Option<Result<Vec<Command>, CompatError>> {
    let known = matches!(
        name,
        "settext"
            | "settextcolour"
            | "settextcolor"
            | "setcolor"
            | "setcolour"
            | "setimage"
            | "settextvisible"
            | "settextvisibleon"
            | "settextvisibleoff"
            | "setimagevisible"
            | "setimagevisibleon"
            | "setimagevisibleoff"
            | "setcountdown"
            | "startcountdown"
            | "pausecountdown"
            | "stopcountdown"
            | "adjustcountdown"
            | "changecountdown"
            | "selecttitlepreset"
            | "nexttitlepreset"
            | "previoustitlepreset"
            | "titlebeginanimation"
            | "adjusttitlenumber"
            | "datasourcenextrow"
            | "datasourcepreviousrow"
            | "datasourceselectrow"
            | "datasourceautonexton"
            | "datasourceautonextoff"
            | "datasourceautonextonoff"
    );
    known.then(|| title_call(cx, name))
}

fn title_call(cx: &Ctx<'_>, name: &str) -> Result<Vec<Command>, CompatError> {
    let input = cx.required_input()?;
    let title = cx
        .state
        .input(input)
        .and_then(|i| i.title.as_ref())
        .ok_or_else(|| {
            CompatError::Refused(format!(
                "input {} is not a title",
                cx.call.param("Input").unwrap_or("")
            ))
        })?;
    let one = |c: Command| Ok(vec![c]);
    let set = |field: String, value: String| {
        one(Command::SetTitleFields {
            input,
            fields: vec![(field, value)],
        })
    };
    use TitleFieldKind::{Colour, Image, Number, Text};
    match name {
        "settext" => {
            let field = field(cx, title, &[Text, Number])?;
            set(field, cx.call.param("Value").unwrap_or("").to_owned())
        }
        "setimage" => {
            let field = field(cx, title, &[Image])?;
            set(field, cx.call.param("Value").unwrap_or("").to_owned())
        }
        "settextcolour" | "settextcolor" | "setcolor" | "setcolour" => {
            // A text's colour is a colour field of the template (« CouleurTexte » first).
            let text = name.starts_with("settext");
            let field = match (text, selected(cx)) {
                (true, None) => title
                    .template
                    .fields
                    .iter()
                    .find(|f| f.kind == Colour && f.name.eq_ignore_ascii_case("CouleurTexte"))
                    .map(|f| f.name.clone())
                    .map_or_else(|| field(cx, title, &[Colour]), Ok)?,
                _ => field(cx, title, &[Colour])?,
            };
            let value = cx.value()?;
            let colour = colour(value).ok_or_else(|| cx.invalid("Value", value))?;
            set(field, colour)
        }
        "settextvisible" | "settextvisibleon" | "settextvisibleoff" | "setimagevisible"
        | "setimagevisibleon" | "setimagevisibleoff" => {
            let kinds: &[TitleFieldKind] = if name.starts_with("settext") {
                &[Text, Number]
            } else {
                &[Image]
            };
            let field = field(cx, title, kinds)?;
            let shown = !title.hidden.iter().any(|h| h.eq_ignore_ascii_case(&field));
            let visible = if name.ends_with("on") {
                true
            } else if name.ends_with("off") {
                false
            } else {
                !shown
            };
            one(Command::SetTitleFieldVisible {
                input,
                field,
                visible,
            })
        }
        "setcountdown" | "changecountdown" => {
            let value = cx.value()?;
            let ms = duration(value).ok_or_else(|| cx.invalid("Value", value))?;
            let action = if name == "setcountdown" {
                ClockAction::Set { ms }
            } else {
                ClockAction::Value { ms }
            };
            clock(cx, title, input, action)
        }
        "startcountdown" => clock(cx, title, input, ClockAction::Start),
        "pausecountdown" => clock(cx, title, input, ClockAction::Stop),
        "stopcountdown" => clock(cx, title, input, ClockAction::Reset),
        "adjustcountdown" => {
            let value = cx.value()?;
            let seconds: f64 = value
                .trim()
                .replace(',', ".")
                .parse()
                .map_err(|_| cx.invalid("Value", value))?;
            if !seconds.is_finite() || seconds.abs() > 360_000.0 {
                return Err(cx.invalid("Value", value));
            }
            let delta_ms = (seconds * 1000.0).round() as i64;
            clock(cx, title, input, ClockAction::Adjust { delta_ms })
        }
        "selecttitlepreset" => {
            let value = cx.value()?;
            let index: usize = value
                .trim()
                .parse()
                .map_err(|_| cx.invalid("Value", value))?;
            one(Command::SelectTitlePreset { input, index })
        }
        "nexttitlepreset" | "previoustitlepreset" => one(Command::StepTitlePreset {
            input,
            forward: name == "nexttitlepreset",
        }),
        // Data sources (step 8): the title's own; `Value` of SelectRow: the row from 0 (or
        // the last of « source,table,row »).
        "datasourcenextrow" | "datasourcepreviousrow" => one(Command::StepDataRow {
            input,
            forward: name == "datasourcenextrow",
        }),
        "datasourceselectrow" => {
            let value = cx.value()?;
            let row: usize = value
                .rsplit(',')
                .next()
                .unwrap_or(value)
                .trim()
                .parse()
                .map_err(|_| cx.invalid("Value", value))?;
            one(Command::SelectDataRow { input, row })
        }
        "datasourceautonexton" | "datasourceautonextoff" | "datasourceautonextonoff" => {
            let mut source = title
                .source
                .clone()
                .ok_or_else(|| CompatError::Refused("this title has no data source".into()))?;
            let on = match name {
                "datasourceautonexton" => true,
                "datasourceautonextoff" => false,
                _ => source.auto_secs == 0,
            };
            // Back on: the last time set, else 5 s.
            source.auto_secs = if on {
                title_auto_secs(cx)?.unwrap_or(5)
            } else {
                0
            };
            one(Command::SetTitleSource {
                input,
                source: Some(source),
            })
        }
        "titlebeginanimation" => {
            let value = cx.value()?;
            let motion = match value.trim().to_ascii_lowercase().as_str() {
                "transitionin" => TitleMotion::In,
                "transitionout" => TitleMotion::Out,
                _ => {
                    return Err(CompatError::Unsupported(format!(
                        "TitleBeginAnimation {value}"
                    )));
                }
            };
            one(Command::TitleAnimate {
                input,
                motion,
                at_ns: None,
            })
        }
        // VMA's own: a number field plus `Value` (1 by default; −1, +2…).
        _ => {
            let field = field(cx, title, &[Number, Text])?;
            let delta: f64 = match cx.call.param("Value") {
                None => 1.0,
                Some(v) => v
                    .trim()
                    .replace(',', ".")
                    .parse()
                    .map_err(|_| cx.invalid("Value", v))?,
            };
            let current = title.value(&field).unwrap_or_default();
            let now: f64 = if current.trim().is_empty() {
                0.0
            } else {
                current.trim().replace(',', ".").parse().map_err(|_| {
                    CompatError::Refused(format!("field {field} is not a number: {current:?}"))
                })?
            };
            let next = now + delta;
            if !next.is_finite() {
                return Err(cx.invalid("Value", cx.call.param("Value").unwrap_or("")));
            }
            let text = if next.fract() == 0.0 && next.abs() < 1e15 {
                format!("{}", next as i64)
            } else {
                format!("{next}")
            };
            set(field, text)
        }
    }
}

/// `Value` of `DataSourceAutoNextOn`: seconds between rows, if given.
fn title_auto_secs(cx: &Ctx<'_>) -> Result<Option<u32>, CompatError> {
    match cx.call.param("Value") {
        None => Ok(None),
        Some(v) => v
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|s| (1..=vma_engine::TitleSource::MAX_AUTO_SECS).contains(s))
            .map(Some)
            .ok_or_else(|| cx.invalid("Value", v)),
    }
}

/// `SelectedName` without what follows its first `.`, or `SelectedIndex`.
enum Selected<'a> {
    Name(&'a str),
    Index(&'a str),
}

fn selected<'a>(cx: &Ctx<'a>) -> Option<Selected<'a>> {
    if let Some(name) = cx.call.param("SelectedName") {
        let name = name.split('.').next().unwrap_or(name).trim();
        return Some(Selected::Name(name));
    }
    cx.call.param("SelectedIndex").map(Selected::Index)
}

/// The field a call names, as the template writes it.
fn field(
    cx: &Ctx<'_>,
    title: &TitleState,
    kinds: &[TitleFieldKind],
) -> Result<String, CompatError> {
    let fields = &title.template.fields;
    match selected(cx) {
        Some(Selected::Name(name)) => {
            if let Some(f) = fields.iter().find(|f| f.name.eq_ignore_ascii_case(name)) {
                return Ok(f.name.clone());
            }
            if fields.is_empty() && valid_field_name(name) {
                // Not laid out yet: the name as given.
                return Ok(name.to_owned());
            }
            Err(cx.invalid("SelectedName", name))
        }
        Some(Selected::Index(index)) => index
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| fields.get(n))
            .map(|f| f.name.clone())
            .ok_or_else(|| cx.invalid("SelectedIndex", index)),
        None => fields
            .iter()
            .find(|f| kinds.contains(&f.kind))
            .map(|f| f.name.clone())
            .ok_or_else(|| cx.missing("SelectedName")),
    }
}

/// A clock action on the clock the call names.
fn clock(
    cx: &Ctx<'_>,
    title: &TitleState,
    input: InputId,
    action: ClockAction,
) -> Result<Vec<Command>, CompatError> {
    let clocks = &title.template.clocks;
    let clock = match selected(cx) {
        Some(Selected::Index(text)) => text
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| clocks.get(n).copied())
            .ok_or_else(|| cx.invalid("SelectedIndex", text))?,
        Some(Selected::Name(text)) => {
            let digits = text.trim_start_matches(|c: char| !c.is_ascii_digit());
            digits
                .parse::<u8>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|n| *n < vma_engine::TITLE_CLOCKS)
                .ok_or_else(|| cx.invalid("SelectedName", text))?
        }
        None => clocks.first().copied().unwrap_or(0),
    };
    Ok(vec![Command::TitleClock {
        input,
        clock,
        action,
        at_ns: None,
    }])
}

/// A duration: `ss`, `mm:ss`, `hh:mm:ss`, seconds with decimals.
fn duration(text: &str) -> Option<u32> {
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let mut seconds: f64 = last.trim().replace(',', ".").parse().ok()?;
    if seconds < 0.0 || (!rest.is_empty() && seconds >= 60.0) {
        return None;
    }
    for (k, part) in rest.iter().rev().enumerate() {
        let v: u32 = part.trim().parse().ok()?;
        if k == 0 && rest.len() > 1 && v >= 60 {
            return None;
        }
        seconds += f64::from(v) * if k == 0 { 60.0 } else { 3600.0 };
    }
    let ms = (seconds * 1000.0).round();
    (ms <= f64::from(vma_engine::MAX_CLOCK_MS)).then_some(ms as u32)
}

/// A colour as a template writes it: `#RRGGBB` or `#RRGGBBAA` (`#` optional).
fn colour(text: &str) -> Option<String> {
    let hex = text.trim().trim_start_matches('#');
    let ok = matches!(hex.len(), 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    ok.then(|| format!("#{}", hex.to_ascii_uppercase()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::compat::call::Call;
    use crate::compat::functions::resolve as compat;
    use vma_core::{FrameRate, Resolution};
    use vma_engine::{Event, Format, InputSpec, State, TemplateInfo, TitleField, TitleTemplate};

    /// A state with a colour input (1) and a lower third laid out (2).
    fn state() -> (State, InputId) {
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Color {
                    color: vma_core::Rgb8::BLACK,
                },
                name: None,
            })
            .unwrap();
        state
            .apply(&Command::AddInput {
                spec: InputSpec::Title {
                    template: TitleTemplate::Builtin("bandeau".into()),
                },
                name: None,
            })
            .unwrap();
        let id = state.inputs[1].id;
        let field = |name: &str, kind, default: &str| TitleField {
            name: name.into(),
            kind,
            default: default.into(),
        };
        state.apply_event(&Event::TitleTemplate {
            input: id,
            template: TemplateInfo {
                fields: vec![
                    field("Nom", TitleFieldKind::Text, "Prénom Nom"),
                    field("Fonction", TitleFieldKind::Text, "Fonction"),
                    field("Couleur", TitleFieldKind::Colour, "#C81E2D"),
                    field("CouleurTexte", TitleFieldKind::Colour, "#FFFFFF"),
                    field("Logo", TitleFieldKind::Image, ""),
                    field("Score", TitleFieldKind::Number, "3"),
                ],
                clocks: vec![2],
                data: Vec::new(),
            },
        });
        (state, id)
    }

    fn run(state: &State, function: &str, query: &str) -> Result<Vec<Command>, CompatError> {
        compat(&Call::new(function, query), state)
    }

    fn fields(input: InputId, field: &str, value: &str) -> Vec<Command> {
        vec![Command::SetTitleFields {
            input,
            fields: vec![(field.into(), value.into())],
        }]
    }

    /// H5: fields by name (suffix ignored), by rank, or the first of their kind.
    #[test]
    fn fields_are_set_by_name_rank_or_kind() {
        let (state, id) = state();
        assert_eq!(
            run(
                &state,
                "SetText",
                "Input=2&SelectedName=Nom.Text&Value=Zoë Martin"
            )
            .unwrap(),
            fields(id, "Nom", "Zoë Martin")
        );
        assert_eq!(
            run(&state, "SetText", "Input=2&SelectedIndex=1&Value=Gardienne").unwrap(),
            fields(id, "Fonction", "Gardienne")
        );
        assert_eq!(
            run(&state, "settext", "Input=2&Value=x").unwrap(),
            fields(id, "Nom", "x"),
            "the first text field"
        );
        assert_eq!(
            run(
                &state,
                "SetImage",
                "Input=2&SelectedName=Logo.Source&Value=/l.png"
            )
            .unwrap(),
            fields(id, "Logo", "/l.png")
        );
        assert_eq!(
            run(&state, "SetTextColour", "Input=2&Value=ff0000").unwrap(),
            fields(id, "CouleurTexte", "#FF0000")
        );
        assert_eq!(
            run(&state, "SetColor", "Input=2&Value=#00ff0080").unwrap(),
            fields(id, "Couleur", "#00FF0080")
        );
        assert!(matches!(
            run(&state, "SetColor", "Input=2&Value=rouge"),
            Err(CompatError::Invalid { .. })
        ));
        assert!(matches!(
            run(&state, "SetText", "Input=2&SelectedName=Inconnu&Value=x"),
            Err(CompatError::Invalid { .. })
        ));
        assert!(matches!(
            run(&state, "SetText", "Input=1&Value=x"),
            Err(CompatError::Refused(_))
        ));
        assert_eq!(
            run(&state, "SetTextVisibleOff", "Input=2&SelectedName=Fonction").unwrap(),
            [Command::SetTitleFieldVisible {
                input: id,
                field: "Fonction".into(),
                visible: false
            }]
        );
        assert_eq!(
            run(&state, "SetImageVisible", "Input=2").unwrap(),
            [Command::SetTitleFieldVisible {
                input: id,
                field: "Logo".into(),
                visible: false
            }],
            "shown: toggled off"
        );
        assert_eq!(
            run(
                &state,
                "AdjustTitleNumber",
                "Input=2&SelectedName=Score&Value=-1"
            )
            .unwrap(),
            fields(id, "Score", "2")
        );
        assert_eq!(
            run(&state, "AdjustTitleNumber", "Input=2&SelectedName=Score").unwrap(),
            fields(id, "Score", "4")
        );
    }

    /// H5: countdowns on the template's clocks; presets; animations.
    #[test]
    fn countdowns_presets_and_animations() {
        let (state, id) = state();
        let clock = |clock, action| {
            vec![Command::TitleClock {
                input: id,
                clock,
                action,
                at_ns: None,
            }]
        };
        assert_eq!(
            run(&state, "SetCountdown", "Input=2&Value=00:10:00").unwrap(),
            clock(2, ClockAction::Set { ms: 600_000 }),
            "the template's first clock"
        );
        assert_eq!(
            run(&state, "ChangeCountdown", "Input=2&Value=1:30.5").unwrap(),
            clock(2, ClockAction::Value { ms: 90_500 })
        );
        assert_eq!(
            run(&state, "StartCountdown", "Input=2&SelectedName=Chrono4").unwrap(),
            clock(3, ClockAction::Start)
        );
        assert_eq!(
            run(&state, "PauseCountdown", "Input=2").unwrap(),
            clock(2, ClockAction::Stop)
        );
        assert_eq!(
            run(&state, "StopCountdown", "Input=2").unwrap(),
            clock(2, ClockAction::Reset)
        );
        assert_eq!(
            run(&state, "AdjustCountdown", "Input=2&Value=-10").unwrap(),
            clock(2, ClockAction::Adjust { delta_ms: -10_000 })
        );
        assert!(run(&state, "SetCountdown", "Input=2&Value=1:75").is_err());
        assert_eq!(
            run(&state, "SelectTitlePreset", "Input=2&Value=3").unwrap(),
            [Command::SelectTitlePreset {
                input: id,
                index: 3
            }]
        );
        assert_eq!(
            run(&state, "PreviousTitlePreset", "Input=2").unwrap(),
            [Command::StepTitlePreset {
                input: id,
                forward: false
            }]
        );
        assert_eq!(
            run(&state, "TitleBeginAnimation", "Input=2&Value=TransitionOut").unwrap(),
            [Command::TitleAnimate {
                input: id,
                motion: TitleMotion::Out,
                at_ns: None
            }]
        );
        assert!(matches!(
            run(&state, "TitleBeginAnimation", "Input=2&Value=Page1"),
            Err(CompatError::Unsupported(_))
        ));
    }

    /// H5: the rows of a title's data source.
    #[test]
    fn data_source_rows() {
        let (mut state, id) = state();
        assert_eq!(
            run(&state, "DataSourceNextRow", "Input=2").unwrap(),
            [Command::StepDataRow {
                input: id,
                forward: true
            }]
        );
        assert_eq!(
            run(
                &state,
                "DataSourceSelectRow",
                "Input=2&Value=Joueurs,Feuille1,4"
            )
            .unwrap(),
            [Command::SelectDataRow { input: id, row: 4 }]
        );
        assert!(matches!(
            run(&state, "DataSourceAutoNextOn", "Input=2"),
            Err(CompatError::Refused(_))
        ));
        let source = vma_engine::TitleSource::new(vma_engine::DataLocation::Url(
            "https://exemple.fr/joueurs.csv".into(),
        ));
        state
            .apply(&Command::SetTitleSource {
                input: id,
                source: Some(source.clone()),
            })
            .unwrap();
        let auto = |secs| {
            vec![Command::SetTitleSource {
                input: id,
                source: Some(vma_engine::TitleSource {
                    auto_secs: secs,
                    ..source.clone()
                }),
            }]
        };
        assert_eq!(
            run(&state, "DataSourceAutoNextOnOff", "Input=2").unwrap(),
            auto(5)
        );
        assert_eq!(
            run(&state, "DataSourceAutoNextOn", "Input=2&Value=12").unwrap(),
            auto(12)
        );
        assert_eq!(
            run(&state, "DataSourceAutoNextOff", "Input=2").unwrap(),
            auto(0)
        );
    }
}
