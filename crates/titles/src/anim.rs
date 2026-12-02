//! The entry and exit animations of a title (ADR 0021 § 2, 4): each group's opacity, offset
//! and wipe at a moment of the animation. Pure arithmetic, no allocation: the render thread
//! may call it at every picture.

use crate::template::{Animation, AnimationKind, MAX_GROUPS, Side, Template};

/// Where a title is in its life on air.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Hidden,
    /// Its entry animation, `ms` after it began.
    Entering {
        ms: f32,
    },
    Shown,
    /// Its exit animation, `ms` after it began.
    Leaving {
        ms: f32,
    },
}

/// A group at a moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupState {
    pub opacity: f32,
    /// Pixels of the layer.
    pub offset: [f32; 2],
    /// Share of the group's box uncovered (1: whole).
    pub wipe: f32,
    pub wipe_from: Side,
}

impl GroupState {
    pub const SHOWN: Self = Self {
        opacity: 1.0,
        offset: [0.0, 0.0],
        wipe: 1.0,
        wipe_from: Side::Left,
    };
    pub const HIDDEN: Self = Self {
        opacity: 0.0,
        ..Self::SHOWN
    };
}

/// How long the entry animation lasts, in milliseconds (0: none).
pub fn entry_ms(template: &Template) -> u32 {
    template
        .animations
        .entry
        .iter()
        .map(|a| a.delay_ms + a.ms)
        .max()
        .unwrap_or(0)
}

/// How long the exit animation lasts, in milliseconds (0: none).
pub fn exit_ms(template: &Template) -> u32 {
    template
        .animations
        .exit
        .iter()
        .map(|a| a.delay_ms + a.ms)
        .max()
        .unwrap_or(0)
}

/// `t` (0–1) eased out: fast first, gentle at the end.
fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// The direction a group comes from (unit, layer pixels).
fn towards(side: Side) -> [f32; 2] {
    match side {
        Side::Left => [-1.0, 0.0],
        Side::Right => [1.0, 0.0],
        Side::Top => [0.0, -1.0],
        Side::Bottom => [0.0, 1.0],
    }
}

/// A template's animations with their groups resolved, made once (off the render thread):
/// [`group_states`] then allocates nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnimationPlan {
    /// The animation and its group (`None`: every group).
    entry: Vec<(Option<usize>, Animation)>,
    exit: Vec<(Option<usize>, Animation)>,
    groups: usize,
    pub entry_ms: u32,
    pub exit_ms: u32,
}

impl AnimationPlan {
    pub fn new(template: &Template) -> Self {
        let groups = template.groups();
        let resolve = |list: &[Animation]| {
            list.iter()
                .map(|a| {
                    let group = (a.group != "*")
                        .then(|| groups.iter().position(|g| *g == a.group))
                        .flatten();
                    (group, a.clone())
                })
                .collect()
        };
        Self {
            entry: resolve(&template.animations.entry),
            exit: resolve(&template.animations.exit),
            groups: groups.len().min(MAX_GROUPS),
            entry_ms: entry_ms(template),
            exit_ms: exit_ms(template),
        }
    }
}

/// Every group in `phase`; `scale` turns canvas pixels into layer pixels.
pub fn group_states(
    plan: &AnimationPlan,
    scale: [f32; 2],
    phase: Phase,
) -> [GroupState; MAX_GROUPS] {
    let mut states = match phase {
        Phase::Hidden => [GroupState::HIDDEN; MAX_GROUPS],
        _ => [GroupState::SHOWN; MAX_GROUPS],
    };
    let (animations, ms, leaving) = match phase {
        Phase::Hidden | Phase::Shown => return states,
        Phase::Entering { ms } => (&plan.entry, ms, false),
        Phase::Leaving { ms } => (&plan.exit, ms, true),
    };
    for (g, state) in states.iter_mut().enumerate().take(plan.groups) {
        for (_, a) in animations
            .iter()
            .filter(|(group, _)| group.is_none_or(|n| n == g))
        {
            let local = if a.ms == 0 {
                if ms >= a.delay_ms as f32 { 1.0 } else { 0.0 }
            } else {
                (ms - a.delay_ms as f32) / a.ms as f32
            };
            let e = ease_out(local);
            // Entering, the part still to come; leaving, the part gone.
            let away = if leaving { e } else { 1.0 - e };
            match a.kind {
                AnimationKind::Fade => state.opacity *= 1.0 - away,
                AnimationKind::Slide => {
                    let d = towards(a.from);
                    state.offset[0] += d[0] * a.distance * scale[0] * away;
                    state.offset[1] += d[1] * a.distance * scale[1] * away;
                }
                AnimationKind::Wipe => {
                    state.wipe = state.wipe.min(1.0 - away);
                    state.wipe_from = a.from;
                }
            }
        }
    }
    states
}
