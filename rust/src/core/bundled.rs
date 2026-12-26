//! Atlas package resources compiled into the binary. An installed `atlas-rs`
//! has no skill checkout beside it ([`crate::core::schema::skill_root`] is
//! `None`), so it reads these copies instead of `references/` on disk.

/// `references/SCHEMA.contract.json`.
pub const CONTRACT: &str = include_str!("../../../references/SCHEMA.contract.json");

/// `references/contracts/<CONTRACT_VERSION>/CONTRACT.json`.
pub const LOCKED_CONTRACT: &str = include_str!("../../../references/contracts/0.14.0/CONTRACT.json");

/// `references/templates/*.md`, in `sorted(os.listdir())` order.
pub const TEMPLATES: &[(&str, &[u8])] = &[
    (
        "decision.md",
        include_bytes!("../../../references/templates/decision.md"),
    ),
    (
        "document.md",
        include_bytes!("../../../references/templates/document.md"),
    ),
    (
        "experience.md",
        include_bytes!("../../../references/templates/experience.md"),
    ),
    ("frame.md", include_bytes!("../../../references/templates/frame.md")),
    ("gist.md", include_bytes!("../../../references/templates/gist.md")),
    ("lesson.md", include_bytes!("../../../references/templates/lesson.md")),
    ("memory.md", include_bytes!("../../../references/templates/memory.md")),
    (
        "protostar.md",
        include_bytes!("../../../references/templates/protostar.md"),
    ),
    ("recipe.md", include_bytes!("../../../references/templates/recipe.md")),
    ("schema.md", include_bytes!("../../../references/templates/schema.md")),
    ("work.md", include_bytes!("../../../references/templates/work.md")),
];

/// The bundled `references/templates/<name>`.
pub fn template(name: &str) -> Option<&'static [u8]> {
    TEMPLATES.iter().find(|(n, _)| *n == name).map(|(_, data)| *data)
}

/// How output names a bundled template, which has no file on disk.
pub fn template_label(name: &str) -> String {
    format!("<bundled>/references/templates/{name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn references() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("references")
    }

    #[test]
    fn bundle_matches_the_package_references() {
        let dir = references().join("templates");
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".md"))
            .collect();
        on_disk.sort();
        let bundled: Vec<&str> = TEMPLATES.iter().map(|(n, _)| *n).collect();
        assert_eq!(bundled, on_disk, "add new references/templates files to TEMPLATES");
        for (name, data) in TEMPLATES {
            assert_eq!(*data, std::fs::read(dir.join(name)).unwrap().as_slice(), "{name}");
        }
        assert_eq!(
            CONTRACT,
            std::fs::read_to_string(references().join("SCHEMA.contract.json")).unwrap()
        );
        let locked = references()
            .join("contracts")
            .join(crate::core::capabilities::CONTRACT_VERSION)
            .join("CONTRACT.json");
        assert_eq!(LOCKED_CONTRACT, std::fs::read_to_string(locked).unwrap());
        assert_eq!(template("decision.md"), Some(TEMPLATES[0].1));
        assert_eq!(template("missing.md"), None);
    }
}
