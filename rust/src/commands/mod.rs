//! Native ports of `scripts/atlas_cli/commands/*.py`.

pub mod authcmd;
pub mod evidence;
pub mod graph;
pub mod idcmd;
pub mod index;
pub mod ingest;
pub mod init;
pub mod jdex_cmd;
pub mod memory_migrate;
pub mod migrate;
pub mod mount;
pub mod mv;
pub mod promote;
pub mod recall;
pub mod resolve;
pub mod schema_cmd;
pub mod search;
pub mod storecmd;
pub mod validate;

use crate::cli::Matches;

/// Print a "not yet ported" diagnostic (exit 1). Only used while a command
/// is being ported.
pub fn not_implemented(m: &Matches) -> i32 {
    eprintln!(
        "atlas-rs: '{}' is not implemented in the native engine",
        m.path.join(" ")
    );
    1
}

/// Route a parsed command path to its implementation.
pub fn dispatch(m: &Matches) -> i32 {
    let p: Vec<&str> = m.path.iter().map(String::as_str).collect();
    match p.as_slice() {
        ["validate"] | ["compile"] => validate::run(m),
        ["id"] => idcmd::run(m),
        ["auth"] => authcmd::run(m),
        ["mount"] => mount::run(m),
        ["resolve"] => resolve::run(m),
        ["init"] => init::run(m),
        ["store", "init"] => storecmd::run_init(m),
        ["store", "rehost"] => storecmd::run_rehost(m),
        ["migrate"] => migrate::run(m),
        ["memory-migrate"] => memory_migrate::run(m),
        ["promote"] => promote::run(m),
        ["schema", "new"] => schema_cmd::run_new(m),
        ["schema", "install"] => schema_cmd::run_install(m),
        ["schema", "uninstall"] => schema_cmd::run_uninstall(m),
        ["schema", "memory-rung"] => schema_cmd::run_memory_rung(m),
        ["schema", "upgrade"] => schema_cmd::run_upgrade(m),
        ["recall", "run"] => search::run_scoped(m),
        ["recall", "profiles"] => recall::run_profiles(m),
        ["recall", "show"] => recall::run_show(m),
        ["recall", "status"] => recall::run_status(m),
        ["recall", "validate"] => recall::run_validate(m),
        ["recall", "activate"] => recall::run_activate(m),
        ["recall", "disable"] => recall::run_disable(m),
        ["recall", "index", "build"] => recall::run_index_build(m),
        ["index", "set"] => index::run_set(m),
        ["index", "unset"] => index::run_unset(m),
        ["index", "show"] => index::run_show(m),
        ["index", "status"] => index::run_status(m),
        ["index", "build"] => index::run_build(m),
        ["graph", "nodes"] => graph::run_nodes(m),
        ["graph", "edges"] => graph::run_edges(m),
        ["graph", "neighbours"] => graph::run_neighbours(m),
        ["graph", "drivers"] => graph::run_drivers(m),
        ["graph", "export"] => graph::run_export(m),
        ["ingest"] => ingest::run(m),
        ["evidence", "show"] => evidence::show(m),
        ["evidence", "selector"] => evidence::selector(m),
        ["evidence", "inspect"] => evidence::inspect(m),
        ["evidence", "verify"] => evidence::verify(m),
        ["mv"] => mv::run(m),
        ["jdex", "migrate"] => jdex_cmd::migrate(m),
        ["jdex", "compliance"] => jdex_cmd::compliance(m),
        ["jdex", "check"] => jdex_cmd::check(m),
        ["jdex", "verify"] => jdex_cmd::verify(m),
        ["jdex", "archive"] => jdex_cmd::archive(m),
        _ => not_implemented(m),
    }
}
