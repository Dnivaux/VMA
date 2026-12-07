//! The compat functions an operator can put on a shortcut (`raccourcis.md`): name, category,
//! the parameters each reads, in French for the editor. One table for the shortcuts and the
//! API: [`resolve`](super::resolve) runs them, a test checks that it knows every one here.
//! Aliases (`ActiveInput`, `ReplayMarkInLive`…) and the functions that manage inputs
//! (`AddInput`, `RemoveInput`, `SetInputName`) are left out of the editor.

use std::sync::LazyLock;

use vma_engine::{Shortcut, ShortcutInput, State};

use super::call::Call;
use super::functions::{CompatError, resolve};

/// What a function does with a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    /// It does not read it.
    No,
    /// It reads it if given.
    Optional,
    /// It needs it.
    Required,
}

/// The groups of the editor's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Transitions,
    Overlays,
    Outputs,
    Sound,
    Playback,
    Replay,
    Ptz,
    Titles,
    Match,
}

impl Category {
    pub const ALL: [Self; 9] = [
        Self::Transitions,
        Self::Overlays,
        Self::Outputs,
        Self::Sound,
        Self::Playback,
        Self::Titles,
        Self::Match,
        Self::Replay,
        Self::Ptz,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Transitions => "Transitions et Preview",
            Self::Overlays => "Overlays",
            Self::Outputs => "Enregistrement, stream, sorties",
            Self::Sound => "Son",
            Self::Playback => "Lecture des vidéos",
            Self::Replay => "Replay",
            Self::Ptz => "Caméras PTZ",
            Self::Titles => "Titres",
            Self::Match => "Match (propres à VMA)",
        }
    }
}

/// A function of the editor's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionInfo {
    /// As the API names it (any case works there).
    pub name: String,
    pub category: Category,
    /// What it does, in French.
    pub label: String,
    pub input: Arg,
    pub value: Arg,
    /// What `Value` holds (French), with an example; empty without one.
    pub value_hint: &'static str,
    pub example: &'static str,
    /// It reads `Duration` (milliseconds).
    pub duration: bool,
    /// It reads `SelectedName` (a title's field or clock: « Champ » in the editor).
    pub selected: bool,
}

/// Every function of the editor, in the order of the list.
pub fn functions() -> &'static [FunctionInfo] {
    static TABLE: LazyLock<Vec<FunctionInfo>> = LazyLock::new(table);
    &TABLE
}

/// The function named `name` (any case).
pub fn function(name: &str) -> Option<&'static FunctionInfo> {
    functions()
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(name))
}

/// The call a shortcut makes.
pub fn shortcut_call(shortcut: &Shortcut) -> Call {
    let mut params = Vec::new();
    match shortcut.input {
        Some(ShortcutInput::Key(key)) => params.push(("Input".to_owned(), key.to_string())),
        Some(ShortcutInput::Number(n)) => params.push(("Input".to_owned(), n.to_string())),
        None => {}
    }
    if let Some(value) = &shortcut.value {
        params.push(("Value".to_owned(), value.clone()));
    }
    if let Some(ms) = shortcut.duration_ms {
        params.push(("Duration".to_owned(), ms.to_string()));
    }
    if let Some(selected) = &shortcut.selected {
        params.push(("SelectedName".to_owned(), selected.clone()));
    }
    Call::with_params(shortcut.function.clone(), params)
}

/// The commands a shortcut stands for, given the show `state`.
pub fn resolve_shortcut(
    shortcut: &Shortcut,
    state: &State,
) -> Result<Vec<vma_engine::Command>, CompatError> {
    resolve(&shortcut_call(shortcut), state)
}

fn table() -> Vec<FunctionInfo> {
    use Arg::{No, Optional, Required};
    use Category::*;
    let mut t = Vec::new();
    let mut add = |name: &str,
                   category: Category,
                   label: &str,
                   input: Arg,
                   value: Arg,
                   value_hint: &'static str,
                   example: &'static str| {
        t.push(FunctionInfo {
            name: name.to_owned(),
            category,
            label: label.to_owned(),
            input,
            value,
            value_hint,
            example,
            duration: false,
            selected: false,
        });
    };
    let volume = "volume de 0 à 100";
    let speed = "vitesse de 0 à 1 (rien : la moitié)";
    let buses = "bus : M, A, B (séparés par des virgules)";

    // Transitions and Preview.
    add(
        "Cut",
        Transitions,
        "Cut (vers l'input donné, sinon la Preview)",
        Optional,
        No,
        "",
        "",
    );
    add(
        "CutDirect",
        Transitions,
        "Cut direct de l'input au Program",
        Required,
        No,
        "",
        "",
    );
    add(
        "PreviewInput",
        Transitions,
        "Input en Preview",
        Required,
        No,
        "",
        "",
    );
    add(
        "PreviewInputNext",
        Transitions,
        "Input suivant en Preview",
        No,
        No,
        "",
        "",
    );
    add(
        "PreviewInputPrevious",
        Transitions,
        "Input précédent en Preview",
        No,
        No,
        "",
        "",
    );
    add("QuickPlay", Transitions, "Quick Play", Optional, No, "", "");
    add(
        "FadeToBlack",
        Transitions,
        "Fondu au noir (FTB)",
        No,
        No,
        "",
        "",
    );
    add(
        "SetFader",
        Transitions,
        "T-Bar à une position",
        No,
        Required,
        "position de 0 à 255",
        "128",
    );
    for n in 1..=4 {
        add(
            &format!("Transition{n}"),
            Transitions,
            &format!("Bouton de transition {n}"),
            No,
            No,
            "",
            "",
        );
    }
    for n in 1..=vma_engine::StingerSlot::COUNT {
        add(
            &format!("Stinger{n}"),
            Transitions,
            &format!("Stinger {n}"),
            Optional,
            No,
            "",
            "",
        );
    }
    for n in 1..=4 {
        add(
            &format!("SetTransitionEffect{n}"),
            Transitions,
            &format!("Effet du bouton {n}"),
            No,
            Required,
            "Fade, Cut, Stinger1, Stinger2",
            "Fade",
        );
        add(
            &format!("SetTransitionDuration{n}"),
            Transitions,
            &format!("Durée du bouton {n}"),
            No,
            Required,
            "durée en millisecondes",
            "1000",
        );
    }

    // Overlays.
    for n in 1..=4 {
        add(
            &format!("OverlayInput{n}"),
            Overlays,
            &format!("Overlay {n} : entrer ou sortir l'input"),
            Required,
            No,
            "",
            "",
        );
        add(
            &format!("OverlayInput{n}In"),
            Overlays,
            &format!("Overlay {n} : entrer l'input"),
            Required,
            No,
            "",
            "",
        );
        add(
            &format!("OverlayInput{n}Out"),
            Overlays,
            &format!("Overlay {n} : sortir"),
            No,
            No,
            "",
            "",
        );
        add(
            &format!("OverlayInput{n}Off"),
            Overlays,
            &format!("Overlay {n} : couper sans transition"),
            No,
            No,
            "",
            "",
        );
        add(
            &format!("OverlayInput{n}Last"),
            Overlays,
            &format!("Overlay {n} : remettre le dernier input"),
            No,
            No,
            "",
            "",
        );
    }
    add(
        "OverlayInputAllOff",
        Overlays,
        "Couper tous les overlays",
        No,
        No,
        "",
        "",
    );

    // Outputs.
    add(
        "StartRecording",
        Outputs,
        "Démarrer l'enregistrement",
        No,
        No,
        "",
        "",
    );
    add(
        "StopRecording",
        Outputs,
        "Arrêter l'enregistrement",
        No,
        No,
        "",
        "",
    );
    add(
        "StartStopRecording",
        Outputs,
        "Démarrer ou arrêter l'enregistrement",
        No,
        No,
        "",
        "",
    );
    let stream = "numéro du flux, à partir de 0 (rien : tous)";
    add(
        "StartStreaming",
        Outputs,
        "Démarrer le stream",
        No,
        Optional,
        stream,
        "0",
    );
    add(
        "StopStreaming",
        Outputs,
        "Arrêter le stream",
        No,
        Optional,
        stream,
        "0",
    );
    add(
        "StartStopStreaming",
        Outputs,
        "Démarrer ou arrêter le stream",
        No,
        Optional,
        stream,
        "0",
    );
    add(
        "Fullscreen",
        Outputs,
        "Plein écran : allumer ou éteindre",
        No,
        No,
        "",
        "",
    );
    add(
        "FullscreenOn",
        Outputs,
        "Plein écran : allumer",
        No,
        No,
        "",
        "",
    );
    add(
        "FullscreenOff",
        Outputs,
        "Plein écran : éteindre",
        No,
        No,
        "",
        "",
    );
    add(
        "StartMultiCorder",
        Outputs,
        "Démarrer les enregistrements ISO",
        No,
        No,
        "",
        "",
    );
    add(
        "StopMultiCorder",
        Outputs,
        "Arrêter les enregistrements ISO",
        No,
        No,
        "",
        "",
    );
    add(
        "StartStopMultiCorder",
        Outputs,
        "Démarrer ou arrêter les ISO",
        No,
        No,
        "",
        "",
    );

    // Sound.
    for (prefix, what) in [
        ("Audio", "Son de l'input"),
        ("AudioAuto", "Son qui suit la vidéo"),
        ("Solo", "Solo de l'input"),
    ] {
        add(
            prefix,
            Sound,
            &format!("{what} : basculer"),
            Required,
            No,
            "",
            "",
        );
        add(
            &format!("{prefix}On"),
            Sound,
            &format!("{what} : oui"),
            Required,
            No,
            "",
            "",
        );
        add(
            &format!("{prefix}Off"),
            Sound,
            &format!("{what} : non"),
            Required,
            No,
            "",
            "",
        );
    }
    add(
        "AudioBus",
        Sound,
        "Envoi vers un bus : basculer",
        Required,
        Required,
        buses,
        "A",
    );
    add(
        "AudioBusOn",
        Sound,
        "Envoi vers un bus : oui",
        Required,
        Required,
        buses,
        "A",
    );
    add(
        "AudioBusOff",
        Sound,
        "Envoi vers un bus : non",
        Required,
        Required,
        buses,
        "A",
    );
    add(
        "SetVolume",
        Sound,
        "Volume de l'input",
        Required,
        Required,
        volume,
        "80",
    );
    add(
        "SetMasterVolume",
        Sound,
        "Volume du Master",
        No,
        Required,
        volume,
        "80",
    );
    add(
        "SetBusAVolume",
        Sound,
        "Volume du bus A",
        No,
        Required,
        volume,
        "80",
    );
    add(
        "SetBusBVolume",
        Sound,
        "Volume du bus B",
        No,
        Required,
        volume,
        "80",
    );
    for (prefix, what) in [
        ("MasterAudio", "Master"),
        ("BusAAudio", "Bus A"),
        ("BusBAudio", "Bus B"),
    ] {
        add(
            prefix,
            Sound,
            &format!("{what} : couper ou rétablir"),
            No,
            No,
            "",
            "",
        );
        add(
            &format!("{prefix}On"),
            Sound,
            &format!("{what} : rétablir"),
            No,
            No,
            "",
            "",
        );
        add(
            &format!("{prefix}Off"),
            Sound,
            &format!("{what} : couper"),
            No,
            No,
            "",
            "",
        );
    }

    // Playback.
    add("Play", Playback, "Lire", Required, No, "", "");
    add("Pause", Playback, "Pause", Required, No, "", "");
    add(
        "PlayPause",
        Playback,
        "Lire ou mettre en pause",
        Required,
        No,
        "",
        "",
    );
    add(
        "Restart",
        Playback,
        "Revenir au début",
        Required,
        No,
        "",
        "",
    );
    add("Loop", Playback, "Boucle : basculer", Required, No, "", "");
    add("LoopOn", Playback, "Boucle : oui", Required, No, "", "");
    add("LoopOff", Playback, "Boucle : non", Required, No, "", "");
    add(
        "SetPosition",
        Playback,
        "Aller à une position",
        Required,
        Required,
        "position en millisecondes",
        "0",
    );

    // Replay.
    add(
        "ReplayStartRecording",
        Replay,
        "Démarrer l'enregistrement du replay",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayStopRecording",
        Replay,
        "Arrêter l'enregistrement du replay",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayStartStopRecording",
        Replay,
        "Démarrer ou arrêter l'enregistrement du replay",
        No,
        No,
        "",
        "",
    );
    add("ReplayMarkIn", Replay, "Marquer le début", No, No, "", "");
    add("ReplayMarkOut", Replay, "Marquer la fin", No, No, "", "");
    add(
        "ReplayMarkCancel",
        Replay,
        "Annuler la marque",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayMarkInOut",
        Replay,
        "Événement des dernières secondes",
        No,
        Required,
        "durée en secondes",
        "8",
    );
    add("ReplayPlay", Replay, "Lire", No, No, "", "");
    add("ReplayPause", Replay, "Pause", No, No, "", "");
    add(
        "ReplayPlayPause",
        Replay,
        "Lire ou mettre en pause",
        No,
        No,
        "",
        "",
    );
    add("ReplayPlayForward", Replay, "Lire en avant", No, No, "", "");
    add(
        "ReplayPlayBackward",
        Replay,
        "Lire en arrière",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplaySetDirectionForward",
        Replay,
        "Sens : en avant",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplaySetDirectionBackward",
        Replay,
        "Sens : en arrière",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayChangeDirection",
        Replay,
        "Changer de sens",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayPlayLastEvent",
        Replay,
        "Lire le dernier événement",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplayPlayLastEventToOutput",
        Replay,
        "Rejouer le dernier événement à l'antenne",
        No,
        No,
        "",
        "",
    );
    let event = "numéro de l'événement, 0 = le plus récent";
    add(
        "ReplayPlayEvent",
        Replay,
        "Lire un événement",
        No,
        Required,
        event,
        "0",
    );
    add(
        "ReplayPlayEventToOutput",
        Replay,
        "Rejouer un événement à l'antenne",
        No,
        Required,
        event,
        "0",
    );
    add(
        "ReplaySetSpeed",
        Replay,
        "Vitesse",
        No,
        Required,
        "vitesse de 0 à 1 (0,5 = 50 %)",
        "0.5",
    );
    add(
        "ReplayChangeSpeed",
        Replay,
        "Changer la vitesse de",
        No,
        Required,
        "de -1 à 1",
        "0.1",
    );
    add(
        "ReplayJumpFrames",
        Replay,
        "Avancer ou reculer d'images",
        No,
        Required,
        "images (négatif : en arrière)",
        "-5",
    );
    add(
        "ReplayDeleteLastEvent",
        Replay,
        "Effacer le dernier événement",
        No,
        No,
        "",
        "",
    );
    add(
        "ReplaySetLastEventText",
        Replay,
        "Commentaire du dernier événement",
        No,
        Required,
        "texte",
        "But",
    );
    add(
        "ReplayLastEventSingleCameraOn",
        Replay,
        "Angle du dernier événement",
        No,
        Required,
        "caméra, à partir de 1",
        "1",
    );

    // PTZ.
    for (suffix, what) in [
        ("Up", "haut"),
        ("Down", "bas"),
        ("Left", "gauche"),
        ("Right", "droite"),
        ("UpLeft", "haut à gauche"),
        ("UpRight", "haut à droite"),
        ("DownLeft", "bas à gauche"),
        ("DownRight", "bas à droite"),
    ] {
        add(
            &format!("PTZMove{suffix}"),
            Ptz,
            &format!("Déplacer vers le {what}"),
            Required,
            Optional,
            speed,
            "0.5",
        );
    }
    add(
        "PTZMoveStop",
        Ptz,
        "Arrêter le déplacement",
        Required,
        No,
        "",
        "",
    );
    add(
        "PTZZoomIn",
        Ptz,
        "Zoom avant",
        Required,
        Optional,
        speed,
        "0.5",
    );
    add(
        "PTZZoomOut",
        Ptz,
        "Zoom arrière",
        Required,
        Optional,
        speed,
        "0.5",
    );
    add("PTZZoomStop", Ptz, "Arrêter le zoom", Required, No, "", "");
    add(
        "PTZFocusFar",
        Ptz,
        "Mise au point plus loin",
        Required,
        Optional,
        speed,
        "0.5",
    );
    add(
        "PTZFocusNear",
        Ptz,
        "Mise au point plus près",
        Required,
        Optional,
        speed,
        "0.5",
    );
    add(
        "PTZFocusStop",
        Ptz,
        "Arrêter la mise au point",
        Required,
        No,
        "",
        "",
    );
    add(
        "PTZFocusAuto",
        Ptz,
        "Mise au point automatique",
        Required,
        No,
        "",
        "",
    );
    add(
        "PTZFocusManual",
        Ptz,
        "Mise au point manuelle",
        Required,
        No,
        "",
        "",
    );
    add("PTZHome", Ptz, "Position d'origine", Required, No, "", "");
    add(
        "PTZMoveToVirtualInputPosition",
        Ptz,
        "Aller à la position de l'input virtuel",
        Required,
        No,
        "",
        "",
    );
    add(
        "PTZMoveToVirtualInputPositionByIndex",
        Ptz,
        "Aller à la position de l'input virtuel n",
        Required,
        Required,
        "rang de l'input virtuel, à partir de 0",
        "0",
    );
    add(
        "PTZCreateVirtualInput",
        Ptz,
        "Nouvel input virtuel",
        Required,
        No,
        "",
        "",
    );
    add(
        "PTZUpdateVirtualInput",
        Ptz,
        "Mettre à jour la position de l'input virtuel",
        Required,
        No,
        "",
        "",
    );

    if let Some(fade) = t.iter().position(|f| f.name == "CutDirect") {
        t.insert(
            fade,
            FunctionInfo {
                name: "Fade".to_owned(),
                category: Transitions,
                label: "Fondu (vers l'input donné, sinon la Preview)".to_owned(),
                input: Optional,
                value: No,
                value_hint: "",
                example: "",
                duration: true,
                selected: false,
            },
        );
    }
    t.extend(titles());
    t.extend(match_functions());
    t
}

/// The title functions (Phase 8A step 7): all read a field or a clock (`SelectedName`).
/// VMA's own match functions (Phase 8B): `SelectedName` is the team (« Champ » in the
/// editor: `Home` or `Away`).
fn match_functions() -> Vec<FunctionInfo> {
    use Arg::{No, Optional, Required};
    let f = |name: &str,
             label: &str,
             value: Arg,
             value_hint: &'static str,
             example: &'static str,
             selected: bool| FunctionInfo {
        name: name.to_owned(),
        category: Category::Match,
        label: label.to_owned(),
        input: No,
        value,
        value_hint,
        example,
        duration: false,
        selected,
    };
    vec![
        f(
            "ScoreAdjust",
            "Score : ajouter (Home ou Away)",
            Optional,
            "ajout : 1 (rien), -1, 2…",
            "1",
            true,
        ),
        f(
            "ScoreSet",
            "Score : donner la valeur",
            Required,
            "le score",
            "0",
            true,
        ),
        f(
            "MatchClockStart",
            "Chrono du match : départ",
            No,
            "",
            "",
            false,
        ),
        f(
            "MatchClockStop",
            "Chrono du match : arrêt",
            No,
            "",
            "",
            false,
        ),
        f(
            "MatchClockStartStop",
            "Chrono du match : départ ou arrêt",
            No,
            "",
            "",
            false,
        ),
        f(
            "MatchClockAdjust",
            "Chrono du match : corriger",
            Required,
            "secondes (négatif : moins)",
            "1",
            false,
        ),
        f("MatchPeriodNext", "Période suivante", No, "", "", false),
        f(
            "MatchPeriodPrevious",
            "Période précédente",
            No,
            "",
            "",
            false,
        ),
        f(
            "MatchTimeout",
            "Temps mort (Home ou Away)",
            No,
            "",
            "",
            true,
        ),
        f("MatchTimeoutEnd", "Fin du temps mort", No, "", "", false),
        f(
            "MatchSuspension",
            "Exclusion (Home ou Away)",
            Required,
            "numéro du joueur",
            "7",
            true,
        ),
        FunctionInfo {
            input: Required,
            ..f(
                "SetTitlePlayer",
                "Joueur d'un titre (Home ou Away)",
                Optional,
                "numéro (rien : personne)",
                "7",
                true,
            )
        },
    ]
}

fn titles() -> Vec<FunctionInfo> {
    use Arg::{No, Optional, Required};
    let f =
        |name: &str, label: &str, value: Arg, value_hint: &'static str, example: &'static str| {
            FunctionInfo {
                name: name.to_owned(),
                category: Category::Titles,
                label: label.to_owned(),
                input: Required,
                value,
                value_hint,
                example,
                duration: false,
                selected: true,
            }
        };
    let time = "durée : hh:mm:ss, mm:ss ou secondes";
    vec![
        f(
            "SetText",
            "Texte d'un champ",
            Optional,
            "le texte",
            "Zoë Martin",
        ),
        f(
            "SetImage",
            "Image d'un champ",
            Optional,
            "fichier PNG ou JPEG",
            "C:/logos/club.png",
        ),
        f(
            "SetColor",
            "Couleur d'un champ",
            Required,
            "couleur #RRGGBB ou #RRGGBBAA",
            "#C81E2D",
        ),
        f(
            "SetTextColour",
            "Couleur du texte (champ CouleurTexte)",
            Required,
            "couleur #RRGGBB",
            "#FFFFFF",
        ),
        f("SetTextVisible", "Montrer ou cacher un texte", No, "", ""),
        f("SetTextVisibleOn", "Montrer un texte", No, "", ""),
        f("SetTextVisibleOff", "Cacher un texte", No, "", ""),
        f("SetImageVisible", "Montrer ou cacher une image", No, "", ""),
        f("SetImageVisibleOn", "Montrer une image", No, "", ""),
        f("SetImageVisibleOff", "Cacher une image", No, "", ""),
        f(
            "AdjustTitleNumber",
            "Ajouter à un nombre (propre à VMA)",
            Optional,
            "ajout : 1, -1, 2…",
            "1",
        ),
        f(
            "SetCountdown",
            "Régler un chrono (durée)",
            Required,
            time,
            "00:10:00",
        ),
        f(
            "ChangeCountdown",
            "Changer la valeur d'un chrono",
            Required,
            time,
            "05:00",
        ),
        f("StartCountdown", "Démarrer un chrono", No, "", ""),
        f("PauseCountdown", "Arrêter un chrono", No, "", ""),
        f("StopCountdown", "Remettre un chrono à sa durée", No, "", ""),
        f(
            "AdjustCountdown",
            "Corriger un chrono",
            Required,
            "secondes (négatif : moins)",
            "-10",
        ),
        f(
            "SelectTitlePreset",
            "Rappeler un préréglage",
            Required,
            "numéro, à partir de 0",
            "0",
        ),
        f("NextTitlePreset", "Préréglage suivant", No, "", ""),
        f("PreviousTitlePreset", "Préréglage précédent", No, "", ""),
        f(
            "TitleBeginAnimation",
            "Animation d'entrée ou de sortie",
            Required,
            "TransitionIn ou TransitionOut",
            "TransitionIn",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use vma_core::{FrameRate, Resolution, Rgb8};
    use vma_engine::{Command, Format, InputSpec};

    fn state() -> State {
        let mut state = State::new(Format {
            rate: FrameRate::FPS_50,
            resolution: Resolution::HD_1080,
        });
        for n in 0..3 {
            state
                .apply(&Command::AddInput {
                    spec: InputSpec::Color {
                        color: Rgb8::new(n, n, n),
                    },
                    name: None,
                })
                .unwrap();
        }
        state
    }

    fn call(f: &FunctionInfo, input: bool, value: bool) -> Call {
        let mut params = Vec::new();
        if input && f.input != Arg::No {
            params.push(("Input".to_owned(), "2".to_owned()));
        }
        if value && f.value != Arg::No {
            params.push(("Value".to_owned(), f.example.to_owned()));
        }
        if f.duration {
            params.push(("Duration".to_owned(), "500".to_owned()));
        }
        Call::with_params(f.name.clone(), params)
    }

    /// Every function of the editor is one `resolve` knows, with the parameters the table
    /// says (a state that does not allow it, e.g. no PTZ camera, may refuse it), and a
    /// required parameter left out is reported missing.
    #[test]
    fn resolve_knows_every_function_of_the_table() {
        let state = state();
        let mut names = std::collections::HashSet::new();
        for f in functions() {
            assert!(
                names.insert(f.name.to_ascii_lowercase()),
                "{} twice",
                f.name
            );
            assert_eq!(f.value == Arg::No, f.example.is_empty(), "{}", f.name);
            let full = resolve(&call(f, true, true), &state);
            match &full {
                Ok(_) | Err(CompatError::Refused(_)) => {}
                Err(e) => panic!("{}: {e}", f.name),
            }
            if f.input == Arg::Required {
                assert!(
                    matches!(
                        resolve(&call(f, false, true), &state),
                        Err(CompatError::Missing { param: "Input", .. })
                    ),
                    "{} without Input",
                    f.name
                );
            }
            if f.value == Arg::Required && full.is_ok() {
                assert!(
                    matches!(
                        resolve(&call(f, true, false), &state),
                        Err(CompatError::Missing { param: "Value", .. })
                    ),
                    "{} without Value",
                    f.name
                );
            }
        }
        assert!(functions().len() > 130, "{}", functions().len());
        assert!(
            Category::ALL
                .iter()
                .all(|c| functions().iter().any(|f| f.category == *c))
        );
    }

    /// A shortcut's input is named by its key (it follows the input when the inputs are
    /// renumbered) or by its number.
    #[test]
    fn a_shortcut_names_its_input_by_key_or_number() {
        let mut state = state();
        let third = state.inputs[2].clone();
        let mut shortcut = vma_engine::default_shortcuts()[0].clone();
        shortcut.input = Some(ShortcutInput::Key(third.key));
        assert_eq!(
            resolve_shortcut(&shortcut, &state).unwrap(),
            [Command::SetPreview { input: third.id }]
        );
        // The first input removed: the third is now number 2.
        let first = state.inputs[0].id;
        state.apply(&Command::RemoveInput { input: first }).unwrap();
        assert_eq!(
            resolve_shortcut(&shortcut, &state).unwrap(),
            [Command::SetPreview { input: third.id }],
            "still the same input"
        );
        shortcut.input = Some(ShortcutInput::Number(2));
        assert_eq!(
            resolve_shortcut(&shortcut, &state).unwrap(),
            [Command::SetPreview { input: third.id }],
            "number 2 is now the third"
        );
        let fade = Shortcut {
            function: "Fade".into(),
            input: None,
            duration_ms: Some(2000),
            ..shortcut
        };
        assert_eq!(
            resolve_shortcut(&fade, &state).unwrap(),
            [Command::Mix {
                effect: vma_engine::Effect::Fade,
                duration_ms: 2000,
                input: None
            }]
        );
    }

    /// A title shortcut sends its « Champ » as `SelectedName`.
    #[test]
    fn a_title_shortcut_names_its_field() {
        let shortcut = Shortcut {
            function: "SetText".into(),
            input: Some(ShortcutInput::Number(1)),
            value: Some("Zoë".into()),
            selected: Some("Nom".into()),
            ..vma_engine::default_shortcuts()[0].clone()
        };
        let call = shortcut_call(&shortcut);
        assert_eq!(call.param("SelectedName"), Some("Nom"));
        assert!(function("SetText").is_some_and(|f| f.selected));
        assert!(function("Cut").is_some_and(|f| !f.selected));
    }
}
