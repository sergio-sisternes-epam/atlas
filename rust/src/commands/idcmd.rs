//! Port of `scripts/atlas_cli/commands/idcmd.py`.

use crate::cli::Matches;
use crate::core::identity::parse_pointer;
use crate::out;
use serde_json::json;

pub fn run(m: &Matches) -> i32 {
    let pointer = m.str("pointer").unwrap_or_default();
    match parse_pointer(&pointer) {
        Err(e) => {
            if m.json() {
                out::json1(&json!({"ok": false, "error": e.0}));
            } else {
                out::eprintln(&format!("atlas id: {e}"));
            }
            2
        }
        Ok(p) => {
            if m.json() {
                out::json1(&json!({"ok": true, "id": p.atlas_id, "path": p.in_store, "fragment": p.fragment}));
            } else {
                out::println(&p.atlas_id);
                if !p.in_store.is_empty() {
                    out::println(&p.in_store);
                }
            }
            0
        }
    }
}
