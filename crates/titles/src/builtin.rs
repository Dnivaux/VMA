//! The templates VMA comes with (ADR 0021 § 2), in the binary: name → JSON. Phase 8A step 5
//! adds the general ones, 8B the sport ones.

/// Names and JSON of the templates in the binary.
pub const BUILTIN_TEMPLATES: [(&str, &str); 1] =
    [("bandeau", include_str!("../templates/bandeau.json"))];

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
