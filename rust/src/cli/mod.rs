//! Click-compatible command-line front end.
//!
//! The Python CLI is built with click 8.1; this module reproduces the parts of
//! click's behaviour that scripts and agents depend on: option/argument
//! parsing, type conversion errors, usage errors (exit 2), help layout and the
//! `--version` banner. Command implementations live in `crate::commands`.

pub mod spec;
pub mod textwrap;

use std::collections::HashMap;
use std::io::Write;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const HELP_WIDTH: usize = 78;

#[derive(Clone, Debug)]
pub enum Ty {
    Text,
    Int,
    IntRange(Option<i64>, Option<i64>),
    Choice(&'static [&'static str], bool),
}

#[derive(Clone, Debug)]
pub enum Kind {
    Value(Ty),
    Flag,
    /// `--apply/--dry-run` style boolean pair: (on, off).
    BoolPair(&'static str, &'static str),
}

#[derive(Clone, Debug)]
pub struct Opt {
    pub dest: &'static str,
    pub decls: Vec<&'static str>,
    pub kind: Kind,
    pub multiple: bool,
    pub required: bool,
    pub default: Option<&'static str>,
    pub show_default: bool,
    pub help: &'static str,
    pub metavar: Option<&'static str>,
}

impl Opt {
    pub fn help(mut self, h: &'static str) -> Self {
        self.help = h;
        self
    }
    pub fn default(mut self, d: &'static str) -> Self {
        self.default = Some(d);
        self
    }
    pub fn show_default(mut self) -> Self {
        self.show_default = true;
        self
    }
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
    pub fn multiple(mut self) -> Self {
        self.multiple = true;
        self
    }
    pub fn metavar(mut self, m: &'static str) -> Self {
        self.metavar = Some(m);
        self
    }
    pub fn ty(mut self, t: Ty) -> Self {
        self.kind = Kind::Value(t);
        self
    }
}

/// `--name TEXT` value option stored under `dest`.
pub fn opt(decl: &'static str, dest: &'static str) -> Opt {
    Opt {
        dest,
        decls: vec![decl],
        kind: Kind::Value(Ty::Text),
        multiple: false,
        required: false,
        default: None,
        show_default: false,
        help: "",
        metavar: None,
    }
}

/// `--name` boolean flag stored under `dest`.
pub fn flag(decl: &'static str, dest: &'static str) -> Opt {
    Opt {
        kind: Kind::Flag,
        ..opt(decl, dest)
    }
}

pub fn bool_pair(on: &'static str, off: &'static str, dest: &'static str) -> Opt {
    Opt {
        kind: Kind::BoolPair(on, off),
        decls: vec![on, off],
        ..opt(on, dest)
    }
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub dest: &'static str,
    pub metavar: &'static str,
    pub required: bool,
    pub default: Option<&'static str>,
}

pub fn arg(dest: &'static str, metavar: &'static str) -> Arg {
    Arg {
        dest,
        metavar,
        required: true,
        default: None,
    }
}

pub fn opt_arg(dest: &'static str, metavar: &'static str, default: Option<&'static str>) -> Arg {
    Arg {
        dest,
        metavar,
        required: false,
        default,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cmd {
    pub name: &'static str,
    pub help: &'static str,
    pub epilog: &'static str,
    pub opts: Vec<Opt>,
    pub args: Vec<Arg>,
    pub subs: Vec<Cmd>,
    pub group: bool,
    /// `atlas evidence <page>` routes unknown first words to this subcommand.
    pub default_sub: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    None,
    Str(String),
    Int(i64),
    Bool(bool),
    List(Vec<String>),
}

/// Parsed parameters of the leaf command (plus the command path).
#[derive(Clone, Debug, Default)]
pub struct Matches {
    pub path: Vec<String>,
    pub vals: HashMap<String, Val>,
}

impl Matches {
    pub fn str(&self, k: &str) -> Option<String> {
        match self.vals.get(k) {
            Some(Val::Str(s)) => Some(s.clone()),
            Some(Val::Int(i)) => Some(i.to_string()),
            _ => None,
        }
    }
    pub fn flag(&self, k: &str) -> bool {
        matches!(self.vals.get(k), Some(Val::Bool(true)))
    }
    pub fn int(&self, k: &str) -> Option<i64> {
        match self.vals.get(k) {
            Some(Val::Int(i)) => Some(*i),
            _ => None,
        }
    }
    pub fn list(&self, k: &str) -> Vec<String> {
        match self.vals.get(k) {
            Some(Val::List(l)) => l.clone(),
            _ => Vec::new(),
        }
    }
    pub fn json(&self) -> bool {
        self.flag("as_json")
    }
}

pub enum Outcome {
    Run(Matches),
    Exit(i32),
}

struct Ctx<'a> {
    prog: String,
    path: Vec<&'a str>,
}

impl Ctx<'_> {
    fn command_path(&self) -> String {
        let mut s = self.prog.clone();
        for p in &self.path {
            s.push(' ');
            s.push_str(p);
        }
        s
    }
}

fn eprint_str(s: &str) {
    let mut e = std::io::stderr();
    let _ = e.write_all(s.as_bytes());
    let _ = e.flush();
}

fn print_str(s: &str) {
    let mut o = std::io::stdout();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

fn usage_line(cmd: &Cmd, ctx: &Ctx) -> String {
    let mut pieces = vec!["[OPTIONS]".to_string()];
    if cmd.group {
        pieces.push("COMMAND [ARGS]...".to_string());
    } else {
        for a in &cmd.args {
            if a.required {
                pieces.push(a.metavar.to_string());
            } else {
                pieces.push(format!("[{}]", a.metavar));
            }
        }
    }
    let prefix = format!("Usage: {} ", ctx.command_path());
    let args = pieces.join(" ");
    let indent = " ".repeat(prefix.chars().count());
    if HELP_WIDTH >= prefix.chars().count() + 20 {
        format!("{}\n", textwrap::fill(&args, HELP_WIDTH, &prefix, &indent))
    } else {
        let ind = " ".repeat(4 + "Usage: ".len());
        format!("{}\n{}\n", prefix, textwrap::fill(&args, HELP_WIDTH, &ind, &ind))
    }
}

fn usage_error(cmd: &Cmd, ctx: &Ctx, msg: &str) -> Outcome {
    let mut s = usage_line(cmd, ctx);
    s.push_str(&format!(
        "Try '{} -h' for help.\n\nError: {}\n",
        ctx.command_path(),
        msg
    ));
    eprint_str(&s);
    Outcome::Exit(2)
}

fn bare_error(msg: &str) -> Outcome {
    eprint_str(&format!("Error: {msg}\n"));
    Outcome::Exit(2)
}

fn metavar(o: &Opt) -> Option<String> {
    if let Some(m) = o.metavar {
        return Some(m.to_string());
    }
    match &o.kind {
        Kind::Value(Ty::Text) => Some("TEXT".into()),
        Kind::Value(Ty::Int) => Some("INTEGER".into()),
        Kind::Value(Ty::IntRange(..)) => Some("INTEGER RANGE".into()),
        Kind::Value(Ty::Choice(c, _)) => Some(format!("[{}]", c.join("|"))),
        _ => None,
    }
}

fn describe_range(min: Option<i64>, max: Option<i64>) -> String {
    match (min, max) {
        (Some(a), Some(b)) => format!("{a}<=x<={b}"),
        (Some(a), None) => format!("x>={a}"),
        (None, Some(b)) => format!("x<={b}"),
        (None, None) => String::new(),
    }
}

fn opt_row(o: &Opt) -> (String, String) {
    let first = match &o.kind {
        Kind::BoolPair(on, off) => format!("{on} / {off}"),
        _ => {
            let mut decls = o.decls.clone();
            decls.sort_by_key(|d| if d.starts_with("--") { 2 } else { 1 });
            let mut s = decls.join(", ");
            if let Some(m) = metavar(o) {
                s.push(' ');
                s.push_str(&m);
            }
            s
        }
    };
    let mut extra = Vec::new();
    if o.show_default
        && let Some(d) = o.default
    {
        extra.push(format!("default: {d}"));
    }
    if let Kind::Value(Ty::IntRange(a, b)) = o.kind {
        extra.push(describe_range(a, b));
    }
    if o.required {
        extra.push("required".into());
    }
    let mut help = o.help.to_string();
    if !extra.is_empty() {
        let e = format!("[{}]", extra.join("; "));
        help = if help.is_empty() { e } else { format!("{help}  {e}") };
    }
    (first, help)
}

fn write_dl(out: &mut String, rows: &[(String, String)], indent: usize) {
    let w0 = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    let first_col = w0.min(30) + 2;
    for (first, second) in rows {
        out.push_str(&" ".repeat(indent));
        out.push_str(first);
        if second.is_empty() {
            out.push('\n');
            continue;
        }
        let flen = first.chars().count();
        if flen <= first_col - 2 {
            out.push_str(&" ".repeat(first_col - flen));
        } else {
            out.push('\n');
            out.push_str(&" ".repeat(first_col + indent));
        }
        let text_width = (HELP_WIDTH as isize - first_col as isize - 2).max(10) as usize;
        let wrapped = textwrap::wrap_paragraphs(second, text_width, "", "");
        let mut lines = wrapped.lines();
        if let Some(l0) = lines.next() {
            out.push_str(l0);
            out.push('\n');
            for l in lines {
                if l.is_empty() {
                    out.push('\n');
                } else {
                    out.push_str(&" ".repeat(first_col + indent));
                    out.push_str(l);
                    out.push('\n');
                }
            }
        } else {
            out.push('\n');
        }
    }
}

/// click's `make_default_short_help`.
pub fn short_help(help: &str, max_len: usize) -> String {
    let para = match help.find("\n\n") {
        Some(i) => &help[..i],
        None => help,
    };
    let words: Vec<&str> = para.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    let mut total = 0usize;
    let last = words.len() - 1;
    let mut i = 0usize;
    let mut truncated = false;
    while i < words.len() {
        let w = words[i];
        total += w.chars().count() + usize::from(i > 0);
        if total > max_len {
            truncated = true;
            break;
        }
        if w.ends_with('.') {
            return words[..=i].join(" ");
        }
        if total == max_len && i != last {
            truncated = true;
            break;
        }
        i += 1;
    }
    if !truncated {
        return words.join(" ");
    }
    total += 3;
    while i > 0 {
        total -= words[i].chars().count() + usize::from(i > 0);
        if total <= max_len {
            break;
        }
        i -= 1;
    }
    format!("{}...", words[..i].join(" "))
}

fn help_opt() -> Opt {
    Opt {
        decls: vec!["-h", "--help"],
        ..flag("--help", "__help")
    }
    .help("Show this message and exit.")
}

fn format_help(cmd: &Cmd, ctx: &Ctx, is_root: bool) -> String {
    let mut out = usage_line(cmd, ctx);
    if !cmd.help.is_empty() {
        out.push('\n');
        out.push_str(&textwrap::wrap_paragraphs(cmd.help, HELP_WIDTH, "  ", "  "));
        out.push('\n');
    }
    let mut rows: Vec<(String, String)> = cmd.opts.iter().map(opt_row).collect();
    if is_root {
        rows.push(("--version".into(), "Show the version and exit.".into()));
    }
    rows.push(opt_row(&help_opt()));
    out.push_str("\nOptions:\n");
    write_dl(&mut out, &rows, 2);
    if cmd.group && !cmd.subs.is_empty() {
        let mut subs: Vec<&Cmd> = cmd.subs.iter().collect();
        subs.sort_by_key(|c| c.name);
        let maxn = subs.iter().map(|c| c.name.len()).max().unwrap_or(0);
        let limit = HELP_WIDTH - 6 - maxn;
        let crow: Vec<(String, String)> = subs
            .iter()
            .map(|c| (c.name.to_string(), short_help(c.help, limit)))
            .collect();
        out.push_str("\nCommands:\n");
        write_dl(&mut out, &crow, 2);
    }
    if !cmd.epilog.is_empty() {
        out.push('\n');
        out.push_str(&textwrap::wrap_paragraphs(cmd.epilog, HELP_WIDTH, "  ", "  "));
        out.push('\n');
    }
    out
}

fn find_opt<'a>(cmd: &'a Cmd, name: &str) -> Option<&'a Opt> {
    cmd.opts.iter().find(|o| o.decls.contains(&name))
}

/// Python `int(raw)` for base-10 text: surrounding whitespace, an optional
/// sign, and single underscores only between digits (PEP 515).
fn py_int(raw: &str) -> Option<i64> {
    let t = raw.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    if digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    t.replace('_', "").parse().ok()
}

fn convert(o: &Opt, raw: &str) -> Result<Val, String> {
    let name = o.decls[0];
    match &o.kind {
        Kind::Value(Ty::Text) => Ok(Val::Str(raw.to_string())),
        Kind::Value(Ty::Int) | Kind::Value(Ty::IntRange(..)) => {
            let v: i64 = match py_int(raw) {
                Some(v) => v,
                None => {
                    let what = if matches!(o.kind, Kind::Value(Ty::IntRange(..))) {
                        "integer range"
                    } else {
                        "integer"
                    };
                    return Err(format!("Invalid value for '{name}': '{raw}' is not a valid {what}."));
                }
            };
            if let Kind::Value(Ty::IntRange(a, b)) = o.kind
                && (a.is_some_and(|a| v < a) || b.is_some_and(|b| v > b))
            {
                return Err(format!(
                    "Invalid value for '{name}': {v} is not in the range {}.",
                    describe_range(a, b)
                ));
            }
            Ok(Val::Int(v))
        }
        Kind::Value(Ty::Choice(choices, case_sensitive)) => {
            for c in choices.iter() {
                if *c == raw || (!case_sensitive && c.to_lowercase() == raw.to_lowercase()) {
                    return Ok(Val::Str(c.to_string()));
                }
            }
            let quoted: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
            Err(format!(
                "Invalid value for '{name}': '{raw}' is not one of {}.",
                quoted.join(", ")
            ))
        }
        _ => Ok(Val::Bool(true)),
    }
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` (no junk heuristics; the
/// inputs are short option names).
fn seq_ratio(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    #[allow(clippy::needless_range_loop)]
    fn longest(a: &[char], b: &[char], alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
        let (mut bi, mut bj, mut bs) = (alo, blo, 0usize);
        let mut prev: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut cur: HashMap<usize, usize> = HashMap::new();
            for j in blo..bhi {
                if a[i] == b[j] {
                    let k = j.checked_sub(1).and_then(|p| prev.get(&p)).copied().unwrap_or(0) + 1;
                    cur.insert(j, k);
                    if k > bs {
                        bi = i + 1 - k;
                        bj = j + 1 - k;
                        bs = k;
                    }
                }
            }
            prev = cur;
        }
        (bi, bj, bs)
    }
    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    let mut matched = 0usize;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(&a, &b, alo, ahi, blo, bhi);
        if k > 0 {
            matched += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    let total = a.len() + b.len();
    if total == 0 {
        1.0
    } else {
        2.0 * matched as f64 / total as f64
    }
}

/// `difflib.get_close_matches(word, possibilities)` (n=3, cutoff=0.6).
fn close_matches(word: &str, possibilities: &[&str]) -> Vec<String> {
    let mut scored: Vec<(f64, &str)> = possibilities
        .iter()
        .map(|p| (seq_ratio(word, p), *p))
        .filter(|(s, _)| *s >= 0.6)
        .collect();
    scored.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap().then(y.1.cmp(x.1)));
    scored.into_iter().take(3).map(|(_, p)| p.to_string()).collect()
}

/// Parse argv (without the program name) against the command tree.
pub fn parse(prog: &str, argv: &[String]) -> Outcome {
    let root = spec::tree();
    let mut ctx = Ctx {
        prog: prog.to_string(),
        path: Vec::new(),
    };
    parse_cmd(&root, &mut ctx, argv, true)
}

/// Click's eager flags. They take no value and run only once the whole command
/// line has parsed, the first one given first.
#[derive(Clone, Copy)]
enum Eager {
    Help,
    Version,
}

fn parse_cmd<'a>(cmd: &'a Cmd, ctx: &mut Ctx<'a>, argv: &[String], is_root: bool) -> Outcome {
    let mut raw_vals: Vec<(&Opt, Option<String>, bool)> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut eager: Option<Eager> = None;
    let mut i = 0usize;
    let mut only_pos = false;
    while i < argv.len() {
        let tok = &argv[i];
        if cmd.group && !positionals.is_empty() {
            break;
        }
        if !only_pos && tok == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if !only_pos && tok.starts_with('-') && tok.len() > 1 {
            let (name, inline) = match tok.find('=') {
                Some(p) if tok.starts_with("--") => (&tok[..p], Some(tok[p + 1..].to_string())),
                _ => (tok.as_str(), None),
            };
            let flag = if name == "-h" || name == "--help" {
                Some(Eager::Help)
            } else if is_root && name == "--version" {
                Some(Eager::Version)
            } else {
                None
            };
            if let Some(flag) = flag {
                if inline.is_some() {
                    return bare_error(&format!("Option '{name}' does not take a value."));
                }
                eager.get_or_insert(flag);
                i += 1;
                continue;
            }
            let Some(o) = find_opt(cmd, name) else {
                let mut longs: Vec<&str> = cmd
                    .opts
                    .iter()
                    .flat_map(|o| o.decls.iter().copied())
                    .filter(|d| d.starts_with("--"))
                    .collect();
                longs.push("--help");
                if is_root {
                    longs.push("--version");
                }
                let mut close = close_matches(name, &longs);
                if close.len() > 1 {
                    close.sort();
                }
                let mut msg = format!("No such option: {name}");
                if close.len() == 1 {
                    msg.push_str(&format!(" Did you mean {}?", close[0]));
                } else if !close.is_empty() {
                    msg.push_str(&format!(" (Possible options: {})", close.join(", ")));
                }
                return usage_error(cmd, ctx, &msg);
            };
            match &o.kind {
                Kind::Flag => {
                    if inline.is_some() {
                        return bare_error(&format!("Option '{name}' does not take a value."));
                    }
                    raw_vals.push((o, None, true));
                }
                Kind::BoolPair(on, _) => {
                    if inline.is_some() {
                        return bare_error(&format!("Option '{name}' does not take a value."));
                    }
                    raw_vals.push((o, None, name == *on));
                }
                Kind::Value(_) => {
                    let v = if let Some(v) = inline {
                        v
                    } else if i + 1 < argv.len() {
                        i += 1;
                        argv[i].clone()
                    } else {
                        return bare_error(&format!("Option '{name}' requires an argument."));
                    };
                    raw_vals.push((o, Some(v), true));
                }
            }
            i += 1;
            continue;
        }
        positionals.push(tok.clone());
        i += 1;
    }
    let rest: Vec<String> = argv[i..].to_vec();

    match eager {
        Some(Eager::Help) => {
            print_str(&format_help(cmd, ctx, is_root));
            return Outcome::Exit(0);
        }
        Some(Eager::Version) => {
            print_str(&format!("atlas, version {VERSION}\n"));
            return Outcome::Exit(0);
        }
        None => {}
    }

    let mut vals: HashMap<String, Val> = HashMap::new();
    // click processes parameters given on the command line first (in
    // invocation order), then the remaining ones in declaration order
    // (arguments are declared before options throughout the Atlas CLI).
    let mut order: Vec<&Opt> = Vec::new();
    for (o, _, _) in &raw_vals {
        if !order.iter().any(|x| std::ptr::eq(*x, *o)) {
            order.push(o);
        }
    }
    for o in &order {
        let given: Vec<&(&Opt, Option<String>, bool)> =
            raw_vals.iter().filter(|(x, _, _)| std::ptr::eq(*x, *o)).collect();
        let v = match &o.kind {
            Kind::Flag => Val::Bool(true),
            Kind::BoolPair(..) => Val::Bool(given.last().map(|g| g.2).unwrap_or(false)),
            Kind::Value(_) if o.multiple => {
                let mut l = Vec::new();
                for (_, raw, _) in &given {
                    match convert(o, raw.as_deref().unwrap_or("")) {
                        Ok(Val::Str(s)) => l.push(s),
                        Ok(Val::Int(n)) => l.push(n.to_string()),
                        Ok(_) => {}
                        Err(e) => return usage_error(cmd, ctx, &e),
                    }
                }
                Val::List(l)
            }
            Kind::Value(_) => {
                let (_, raw, _) = given.last().unwrap();
                match convert(o, raw.as_deref().unwrap_or("")) {
                    Ok(v) => v,
                    Err(e) => return usage_error(cmd, ctx, &e),
                }
            }
        };
        vals.insert(o.dest.to_string(), v);
    }

    if !cmd.group {
        let mut pos = positionals.clone().into_iter();
        for a in &cmd.args {
            match pos.next() {
                Some(v) => {
                    vals.insert(a.dest.to_string(), Val::Str(v));
                }
                None => {
                    if a.required {
                        return usage_error(cmd, ctx, &format!("Missing argument '{}'.", a.metavar));
                    }
                    vals.insert(
                        a.dest.to_string(),
                        a.default.map(|d| Val::Str(d.to_string())).unwrap_or(Val::None),
                    );
                }
            }
        }
    }

    for o in &cmd.opts {
        if vals.contains_key(o.dest) {
            continue;
        }
        let v = match &o.kind {
            Kind::Flag => Val::Bool(false),
            Kind::BoolPair(..) => Val::Bool(o.default == Some("true")),
            Kind::Value(_) => {
                if o.required {
                    let mut msg = format!("Missing option '{}'.", o.decls[0]);
                    if let Kind::Value(Ty::Choice(c, _)) = &o.kind {
                        msg.push_str(&format!(" Choose from:\n\t{}", c.join(",\n\t")));
                    }
                    return usage_error(cmd, ctx, &msg);
                } else if o.multiple {
                    Val::List(Vec::new())
                } else if let Some(d) = o.default {
                    match convert(o, d) {
                        Ok(v) => v,
                        Err(e) => return usage_error(cmd, ctx, &e),
                    }
                } else {
                    Val::None
                }
            }
        };
        vals.insert(o.dest.to_string(), v);
    }

    if cmd.group {
        let mut sub_argv: Vec<String> = positionals.clone();
        sub_argv.extend(rest);
        if sub_argv.is_empty() {
            print_str(&format_help(cmd, ctx, is_root));
            return Outcome::Exit(0);
        }
        if let Some(def) = cmd.default_sub
            && !cmd.subs.iter().any(|s| s.name == sub_argv[0])
            && !sub_argv[0].starts_with('-')
        {
            sub_argv.insert(0, def.to_string());
        }
        let name = sub_argv[0].clone();
        let Some(sub) = cmd.subs.iter().find(|s| s.name == name) else {
            return usage_error(cmd, ctx, &format!("No such command '{name}'."));
        };
        ctx.path.push(sub.name);
        return parse_cmd(sub, ctx, &sub_argv[1..], false);
    }

    let extra: Vec<String> = positionals.into_iter().skip(cmd.args.len()).collect();
    if !extra.is_empty() {
        let word = if extra.len() == 1 { "argument" } else { "arguments" };
        return usage_error(cmd, ctx, &format!("Got unexpected extra {word} ({})", extra.join(" ")));
    }
    Outcome::Run(Matches {
        path: ctx.path.iter().map(|s| s.to_string()).collect(),
        vals,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Option<Matches> {
        match parse("atlas-rs", &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()) {
            Outcome::Run(m) => Some(m),
            Outcome::Exit(_) => None,
        }
    }

    #[test]
    fn parses_nested_command_with_options() {
        let m = run(&[
            "graph",
            "neighbours",
            "p.md",
            "--hops",
            "2",
            "--kind",
            "a",
            "--kind=b",
            "--json",
        ])
        .unwrap();
        assert_eq!(m.path, vec!["graph", "neighbours"]);
        assert_eq!(m.str("page").as_deref(), Some("p.md"));
        assert_eq!(m.int("hops"), Some(2));
        assert_eq!(m.list("kinds"), vec!["a", "b"]);
        assert!(m.json());
        assert_eq!(m.int("max_nodes"), Some(200));
        assert_eq!(m.str("direction").as_deref(), Some("both"));
    }

    #[test]
    fn evidence_defaults_to_show() {
        let m = run(&["evidence", "notes/a.md", "--edge", "1"]).unwrap();
        assert_eq!(m.path, vec!["evidence", "show"]);
        assert_eq!(m.int("edge"), Some(1));
    }

    #[test]
    fn usage_errors_do_not_run() {
        assert!(run(&["id"]).is_none());
        assert!(run(&["graph", "neighbours", "x", "--hops", "9"]).is_none());
        assert!(run(&["nope"]).is_none());
    }

    fn exit_code(args: &[&str]) -> Option<i32> {
        match parse("atlas-rs", &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()) {
            Outcome::Run(_) => None,
            Outcome::Exit(code) => Some(code),
        }
    }

    #[test]
    fn eager_flags_take_no_value_and_wait_for_the_whole_command_line() {
        for args in [
            &["--help=x"][..],
            &["--help="],
            &["recall", "--help=x"],
            &["recall", "run", "--help=x"],
            &["--version=x"],
            &["--version="],
            &["--version", "--bogus"],
            &["--version", "--help=x"],
            &["--help", "--bogus"],
            &["--bogus", "--version"],
        ] {
            assert_eq!(exit_code(args), Some(2), "{args:?}");
        }
        // A group stops parsing at its command, as click does.
        for args in [
            &["--version"][..],
            &["--version", "--help"],
            &["--help", "--version"],
            &["--version", "recall", "--bogus"],
        ] {
            assert_eq!(exit_code(args), Some(0), "{args:?}");
        }
    }

    #[test]
    fn int_underscores_follow_python_int() {
        assert_eq!(py_int(" 1_0 "), Some(10));
        assert_eq!(py_int("-1_000"), Some(-1000));
        for bad in ["_1", "1_", "1__0", "+_1", "-1_", "_", ""] {
            assert_eq!(py_int(bad), None, "{bad:?}");
        }
        for bad in ["_1", "1_", "1__0"] {
            assert!(run(&["recall", "run", "q", "--limit", bad]).is_none(), "{bad:?}");
        }
        assert_eq!(
            run(&["recall", "run", "q", "--limit", "1_0"]).unwrap().int("limit"),
            Some(10)
        );
    }

    #[test]
    fn case_insensitive_choice_normalises() {
        let m = run(&["store", "init", "--strategy", "DEDICATED"]).unwrap();
        assert_eq!(m.str("strategy").as_deref(), Some("dedicated"));
    }

    #[test]
    fn short_help_matches_click() {
        assert_eq!(
            short_help(
                "login | list | logout | status. Records host/backend only, never a PAT.",
                60
            ),
            "login | list | logout | status."
        );
        assert_eq!(
            short_help(
                "Alias for validate (compile success = validate green + staging empty).",
                59
            ),
            "Alias for validate (compile success = validate green +..."
        );
    }
}
