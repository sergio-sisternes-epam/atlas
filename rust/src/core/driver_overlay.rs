//! Port of `scripts/atlas_cli/core/driver_overlay.py`: a small registry of
//! retrieval drivers behind one interface.
//!
//! Built-in drivers (`sqlite-fts5` for BM25 search, `native-graph` for
//! traversal) run everywhere and are always the defaults. External drivers are
//! optional, platform-gated and never selected implicitly; callers fall back to
//! the built-in for the same capability when an external driver is unavailable
//! or fails.

use crate::core::drivers::nanograph::NanographDriver;
use crate::core::index_location;
use serde_json::{Map, Value, json};
use std::path::Path;

pub type Obj = Map<String, Value>;

pub const CAPABILITIES: [&str; 2] = ["bm25_search", "graph_traversal"];
pub const DEFAULT_DRIVER: [(&str, &str); 2] = [("bm25_search", "sqlite-fts5"), ("graph_traversal", "native-graph")];

/// One row per platform slot (`platform`, `machine`, external drivers, planned).
/// `(platform, machine, external drivers, planned)`.
pub type MatrixRow = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    Option<&'static str>,
);

pub const PLATFORM_MATRIX: [MatrixRow; 5] = [
    ("darwin", "arm64", &[("nanograph", "supported")], None),
    ("darwin", "x86_64", &[], Some("none")),
    ("linux", "x86_64", &[], Some("none")),
    ("linux", "aarch64", &[], Some("none")),
    ("win32", "AMD64", &[], Some("none")),
];

/// A driver failed at run time; callers fall back to the built-in.
#[derive(Debug, Clone, PartialEq)]
pub struct DriverError(pub String);

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    pub available: bool,
    pub reason: String,
    pub version: Option<String>,
    pub binary: Option<String>,
}

impl Detection {
    pub fn new(available: bool, reason: impl Into<String>) -> Self {
        Detection {
            available,
            reason: reason.into(),
            version: None,
            binary: None,
        }
    }

    pub fn as_dict(&self) -> Obj {
        let mut m = Obj::new();
        m.insert("available".into(), json!(self.available));
        m.insert("reason".into(), json!(self.reason));
        m.insert("version".into(), json!(self.version));
        m.insert("binary".into(), json!(self.binary));
        m
    }
}

/// arm64 and aarch64 are the same machine; everything else is kept as reported.
pub fn normalise_machine(machine: &str) -> String {
    let text = crate::core::pyval::strip(machine);
    let lower = text.to_lowercase();
    if lower == "arm64" || lower == "aarch64" {
        return "arm64".into();
    }
    if text.is_empty() { "unknown".into() } else { text.into() }
}

fn real_platform() -> (String, String) {
    let plat = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let machine = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "AMD64",
        ("windows", "aarch64") => "ARM64",
        ("macos", "aarch64") => "arm64",
        (_, arch) => arch,
    };
    (plat.to_string(), machine.to_string())
}

/// (sys.platform, normalised machine). The single platform probe.
pub fn current_platform() -> (String, String) {
    let (p, m) = real_platform();
    (p, normalise_machine(&m))
}

pub fn platform_label(plat: Option<&(String, String)>) -> String {
    let cur;
    let (p, m) = match plat {
        Some(p) => p,
        None => {
            cur = current_platform();
            &cur
        }
    };
    format!("{p}-{m}")
}

pub fn platform_matches(rows: &[(&str, &str)], plat: &(String, String)) -> bool {
    if rows.is_empty() {
        return true;
    }
    rows.iter()
        .any(|(rp, rm)| *rp == plat.0 && normalise_machine(rm) == plat.1)
}

/// `index_dir` / `index_location` for drivers that keep an index.
pub fn index_info(store: Option<&Path>, index_type: Option<&str>) -> Obj {
    let (Some(store), Some(t)) = (store, index_type) else {
        return Obj::new();
    };
    match index_location::describe(store, t) {
        Ok(Value::Object(m)) => m,
        _ => Obj::new(),
    }
}

fn describe_driver(
    id: &str,
    capabilities: &[&str],
    platforms: &[(&str, &str)],
    external: bool,
    detect: Detection,
    index_type: Option<&str>,
    store: Option<&Path>,
) -> Value {
    let mut caps: Vec<&str> = capabilities.to_vec();
    caps.sort();
    let plats: Vec<String> = if platforms.is_empty() {
        vec!["all".into()]
    } else {
        platforms.iter().map(|(p, m)| format!("{p}-{m}")).collect()
    };
    let mut default_for: Vec<&str> = DEFAULT_DRIVER
        .iter()
        .filter(|(_, d)| *d == id)
        .map(|(c, _)| *c)
        .collect();
    default_for.sort();
    let mut m = Obj::new();
    m.insert("id".into(), json!(id));
    m.insert("capabilities".into(), json!(caps));
    m.insert("platforms".into(), json!(plats));
    m.insert("external".into(), json!(external));
    m.insert("default_for".into(), json!(default_for));
    m.insert("detect".into(), Value::Object(detect.as_dict()));
    m.extend(index_info(store, index_type));
    Value::Object(m)
}

/// `SqliteFts5Driver.detect`.
pub fn fts5_detect() -> Detection {
    if crate::core::recall_config::fts5_available() {
        Detection::new(true, "ok")
    } else {
        Detection::new(false, "sqlite3 lacks FTS5")
    }
}

pub fn describe_all(store: Option<&Path>) -> Obj {
    let plat = current_platform();
    let mut platform = Obj::new();
    platform.insert("sys_platform".into(), json!(plat.0));
    platform.insert("machine".into(), json!(plat.1));
    platform.insert("label".into(), json!(platform_label(Some(&plat))));
    let defaults: Obj = DEFAULT_DRIVER.iter().map(|(c, d)| (c.to_string(), json!(d))).collect();
    let mut nano = NanographDriver::new();
    let drivers = vec![
        describe_driver(
            "sqlite-fts5",
            &["bm25_search"],
            &[],
            false,
            fts5_detect(),
            Some("fts5"),
            store,
        ),
        describe_driver(
            "native-graph",
            &["graph_traversal"],
            &[],
            false,
            Detection::new(true, "ok"),
            None,
            store,
        ),
        describe_driver(
            NanographDriver::ID,
            &NanographDriver::CAPABILITIES,
            &NanographDriver::PLATFORMS,
            true,
            nano.detect(),
            Some("nanograph"),
            store,
        ),
    ];
    let matrix: Vec<Value> = PLATFORM_MATRIX
        .iter()
        .map(|(p, m, ext, planned)| {
            let ext: Obj = ext.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
            json!({"platform": p, "machine": m, "external": ext, "planned": planned})
        })
        .collect();
    let mut out = Obj::new();
    out.insert("platform".into(), Value::Object(platform));
    out.insert("defaults".into(), Value::Object(defaults));
    out.insert("drivers".into(), Value::Array(drivers));
    out.insert("matrix".into(), Value::Array(matrix));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_normalisation() {
        assert_eq!(normalise_machine(" AArch64 "), "arm64");
        assert_eq!(normalise_machine(""), "unknown");
        assert!(platform_matches(
            &[("darwin", "aarch64")],
            &("darwin".into(), "arm64".into())
        ));
        assert!(!platform_matches(
            &[("darwin", "arm64")],
            &("linux".into(), "x86_64".into())
        ));
    }
}
