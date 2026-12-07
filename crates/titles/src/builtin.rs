//! The templates VMA comes with (ADR 0021 § 2), in the binary: name → JSON. The general
//! ones (Phase 8A step 5): lower third, title, clock, ticker, place and date, corner logo;
//! the sport ones (Phase 8B step 3), which read the teams and the match: scores, presentation,
//! roster, player, goal, suspension, time-out, half-time, officials, substitution, statistics.

/// Names and JSON of the templates in the binary.
pub const BUILTIN_TEMPLATES: [(&str, &str); 18] = [
    ("bandeau", include_str!("../templates/bandeau.json")),
    ("titre", include_str!("../templates/titre.json")),
    ("chrono", include_str!("../templates/chrono.json")),
    ("defilant", include_str!("../templates/defilant.json")),
    ("lieu-date", include_str!("../templates/lieu-date.json")),
    ("logo", include_str!("../templates/logo.json")),
    ("score", include_str!("../templates/score.json")),
    ("score-large", include_str!("../templates/score-large.json")),
    (
        "presentation",
        include_str!("../templates/presentation.json"),
    ),
    ("composition", include_str!("../templates/composition.json")),
    ("joueur", include_str!("../templates/joueur.json")),
    ("but", include_str!("../templates/but.json")),
    ("exclusion", include_str!("../templates/exclusion.json")),
    ("temps-mort", include_str!("../templates/temps-mort.json")),
    ("mi-temps", include_str!("../templates/mi-temps.json")),
    ("arbitres", include_str!("../templates/arbitres.json")),
    ("changement", include_str!("../templates/changement.json")),
    ("statistique", include_str!("../templates/statistique.json")),
];

/// The JSON of the template named `name` (any case).
pub fn builtin(name: &str) -> Option<&'static str> {
    BUILTIN_TEMPLATES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name.trim()))
        .map(|(_, json)| *json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_template_reads() {
        for (name, json) in BUILTIN_TEMPLATES {
            let t = crate::Template::parse(json).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!t.name.is_empty());
        }
        assert!(builtin("Bandeau").is_some());
        assert!(builtin("rien").is_none());
    }
}
