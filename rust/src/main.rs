//! `atlas-rs` — experimental native Rust port of the Atlas CLI.
//!
//! Coexists with the Python CLI (`scripts/atlas.py`), which stays the
//! default. Exit codes, `--json` payloads and stdout/stderr conventions follow
//! the Python implementation; see `rust/PARITY.md`.

#![allow(dead_code)]

mod cli;
mod commands;
mod core;
mod fsx;
mod out;
mod pyjson;
mod pyyaml;
mod pyyaml_dump;
mod util;

fn main() {
    let mut args = std::env::args();
    let argv0 = args.next().unwrap_or_else(|| "atlas-rs".into());
    let prog = std::path::Path::new(&argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "atlas-rs".into());
    let prog = prog.strip_suffix(".exe").map(String::from).unwrap_or(prog);
    let argv: Vec<String> = args.collect();
    let code = match cli::parse(&prog, &argv) {
        cli::Outcome::Exit(c) => c,
        cli::Outcome::Run(m) => commands::dispatch(&m),
    };
    out::flush();
    std::process::exit(code);
}
