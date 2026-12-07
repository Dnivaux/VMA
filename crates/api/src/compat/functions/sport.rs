//! VMA's own functions for the match (Phase 8B, `phase-8.md` § 1): the score, the match clock,
//! the period, time-outs and suspensions, for the shortcuts, Companion (its « HTTP request »
//! action) and the web page. A team is `SelectedName` (`Home` or `Away`; `1`, `2`,
//! `Domicile`, `Visiteur` too); without it, the home team.

use vma_engine::{ClockAction, Command, MatchAction, TeamSide};

use super::{CompatError, Ctx};

pub(super) fn resolve(cx: &Ctx<'_>, name: &str) -> Option<Result<Vec<Command>, CompatError>> {
    let known = matches!(
        name,
        "scoreadjust"
            | "scoreset"
            | "matchclockstart"
            | "matchclockstop"
            | "matchclockstartstop"
            | "matchclockadjust"
            | "matchperiodnext"
            | "matchperiodprevious"
            | "matchtimeout"
            | "matchtimeoutend"
            | "matchsuspension"
            | "settitleplayer"
    );
    known.then(|| match_call(cx, name))
}

fn match_call(cx: &Ctx<'_>, name: &str) -> Result<Vec<Command>, CompatError> {
    let gesture = |action| {
        Ok(vec![Command::Match {
            action,
            at_ns: None,
        }])
    };
    let clock = |action| gesture(MatchAction::Clock(action));
    match name {
        "scoreadjust" => {
            let delta = cx.number::<i32>("Value")?.unwrap_or(1);
            gesture(MatchAction::Score {
                side: team(cx)?,
                delta,
                scorer: None,
            })
        }
        "scoreset" => {
            let value = cx.value()?;
            let value = value
                .trim()
                .parse::<u16>()
                .map_err(|_| cx.invalid("Value", value))?;
            gesture(MatchAction::ScoreSet {
                side: team(cx)?,
                value,
            })
        }
        "matchclockstart" => clock(ClockAction::Start),
        "matchclockstop" => clock(ClockAction::Stop),
        "matchclockstartstop" => clock(ClockAction::Toggle),
        "matchclockadjust" => {
            let value = cx.value()?;
            let secs = value
                .trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && s.abs() <= 100.0 * 3600.0)
                .ok_or_else(|| cx.invalid("Value", value))?;
            clock(ClockAction::Adjust {
                delta_ms: (secs * 1000.0).round() as i64,
            })
        }
        "matchperiodnext" => gesture(MatchAction::Period { forward: true }),
        "matchperiodprevious" => gesture(MatchAction::Period { forward: false }),
        "matchtimeout" => gesture(MatchAction::Timeout { side: team(cx)? }),
        "matchtimeoutend" => gesture(MatchAction::TimeoutEnd),
        "matchsuspension" => {
            let value = cx.value()?;
            let number = value
                .trim()
                .trim_start_matches('#')
                .parse::<u16>()
                .map_err(|_| cx.invalid("Value", value))?;
            gesture(MatchAction::Suspension {
                side: team(cx)?,
                number,
            })
        }
        "settitleplayer" => {
            // The player a title is about: `Input` the title, `SelectedName` the team, `Value`
            // the number (none: no player).
            let input = cx.required_input()?;
            if cx
                .state
                .input(input)
                .and_then(|i| i.title.as_ref())
                .is_none()
            {
                return Err(CompatError::Refused(format!(
                    "input {} is not a title",
                    cx.call.param("Input").unwrap_or("")
                )));
            }
            let player = cx
                .call
                .param("Value")
                .map(|v| {
                    v.trim()
                        .trim_start_matches('#')
                        .parse::<u16>()
                        .map_err(|_| cx.invalid("Value", v))
                })
                .transpose()?;
            Ok(vec![Command::SetTitleSubject {
                input,
                subject: Some(vma_engine::TitleSubject {
                    team: team(cx)?,
                    player,
                    player2: None,
                }),
            }])
        }
        _ => Err(CompatError::Unsupported(cx.name())),
    }
}

/// `SelectedName`: the team (the home team without it).
fn team(cx: &Ctx<'_>) -> Result<TeamSide, CompatError> {
    match cx.call.param("SelectedName") {
        None => Ok(TeamSide::Home),
        Some(text) => TeamSide::parse(text).ok_or_else(|| cx.invalid("SelectedName", text)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::super::{CompatError, resolve};
    use crate::compat::call::Call;
    use vma_core::{FrameRate, Resolution};
    use vma_engine::{ClockAction, Command, Format, MatchAction, State, TeamSide};

    fn state() -> State {
        State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        })
    }

    fn run(function: &str, params: &[(&str, &str)]) -> Result<Vec<Command>, CompatError> {
        let params = params
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        resolve(&Call::with_params(function.to_owned(), params), &state())
    }

    fn action(function: &str, params: &[(&str, &str)]) -> MatchAction {
        match run(function, params).unwrap().as_slice() {
            [
                Command::Match {
                    action,
                    at_ns: None,
                },
            ] => *action,
            other => panic!("{other:?}"),
        }
    }

    /// H9 (the compat API): each match function is the gesture it names.
    #[test]
    fn match_functions_are_gestures() {
        assert_eq!(
            action("ScoreAdjust", &[("SelectedName", "Away")]),
            MatchAction::Score {
                side: TeamSide::Away,
                delta: 1,
                scorer: None
            }
        );
        assert_eq!(
            action("scoreAdjust", &[("Value", "-1")]),
            MatchAction::Score {
                side: TeamSide::Home,
                delta: -1,
                scorer: None
            },
            "home without SelectedName"
        );
        assert_eq!(
            action("ScoreSet", &[("SelectedName", "visiteur"), ("Value", "12")]),
            MatchAction::ScoreSet {
                side: TeamSide::Away,
                value: 12
            }
        );
        assert_eq!(
            action("MatchClockStartStop", &[]),
            MatchAction::Clock(ClockAction::Toggle)
        );
        assert_eq!(
            action("MatchClockAdjust", &[("Value", "-1,5")]),
            MatchAction::Clock(ClockAction::Adjust { delta_ms: -1500 })
        );
        assert_eq!(
            action("MatchPeriodNext", &[]),
            MatchAction::Period { forward: true }
        );
        assert_eq!(
            action("MatchTimeout", &[("SelectedName", "2")]),
            MatchAction::Timeout {
                side: TeamSide::Away
            }
        );
        assert_eq!(
            action(
                "MatchSuspension",
                &[("SelectedName", "Home"), ("Value", "#7")]
            ),
            MatchAction::Suspension {
                side: TeamSide::Home,
                number: 7
            }
        );
        assert!(matches!(
            run("MatchSuspension", &[]),
            Err(CompatError::Missing { param: "Value", .. })
        ));
        assert!(matches!(
            run("ScoreAdjust", &[("SelectedName", "Lyon")]),
            Err(CompatError::Invalid {
                param: "SelectedName",
                ..
            })
        ));
    }
}
