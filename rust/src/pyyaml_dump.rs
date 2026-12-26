//! PyYAML `safe_dump`-compatible emitter (block style) for the YAML files and
//! snippets the Python CLI writes (redirects, ingest envelopes, evidence edges).
//!
//! This is a port of PyYAML 6's `SafeRepresenter` + `Serializer` + `Emitter`
//! restricted to JSON-shaped data: the value is turned into the same event
//! stream PyYAML builds and then fed through a state machine mirroring
//! `yaml/emitter.py`, including scalar analysis, style selection and line
//! folding, so the output is byte-for-byte identical.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct DumpOpts {
    pub sort_keys: bool,
    pub allow_unicode: bool,
    pub default_flow_style: bool,
    pub width: usize,
}

impl Default for DumpOpts {
    fn default() -> Self {
        DumpOpts {
            sort_keys: true,
            allow_unicode: false,
            default_flow_style: false,
            width: 80,
        }
    }
}

/// `yaml.safe_dump(v, sort_keys=..., allow_unicode=..., default_flow_style=..., width=...)`.
pub fn safe_dump(v: &Value, o: &DumpOpts) -> String {
    let mut events = vec![Ev::StreamStart, Ev::DocStart];
    represent(v, o, &mut events);
    events.push(Ev::DocEnd);
    events.push(Ev::StreamEnd);
    let mut e = Emitter::new(events, o);
    e.run();
    e.out
}

// ---------------------------------------------------------------------------
// Representer + serializer

const STR_TAG: &str = "tag:yaml.org,2002:str";

#[derive(Debug)]
enum Ev {
    StreamStart,
    DocStart,
    DocEnd,
    StreamEnd,
    Scalar {
        tag: &'static str,
        value: Vec<char>,
        implicit: (bool, bool),
    },
    SeqStart {
        flow: bool,
    },
    SeqEnd,
    MapStart {
        flow: bool,
    },
    MapEnd,
}

fn scalar(tag: &'static str, value: &str) -> Ev {
    let detected = resolve(value);
    Ev::Scalar {
        tag,
        value: value.chars().collect(),
        implicit: (detected == tag, tag == STR_TAG),
    }
}

/// `SafeRepresenter.represent_float`.
fn represent_float(f: f64) -> String {
    if f.is_nan() {
        return ".nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { ".inf".into() } else { "-.inf".into() };
    }
    let value = float_repr(f).to_lowercase();
    if !value.contains('.') && value.contains('e') {
        value.replacen('e', ".0e", 1)
    } else {
        value
    }
}

/// Python `repr(float)` for finite values. The shortest round-trip digits
/// come from serde_json's formatter (ryu), which breaks ties to even like
/// CPython's dtoa (e.g. `2171434199828883.2`).
pub(crate) fn float_repr(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let s = Value::from(f).to_string();
    let (neg, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.as_str()),
    };
    let (mant, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
        None => (s, 0),
    };
    let int_len = mant.find('.').unwrap_or(mant.len()) as i32;
    let raw: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let lead = raw.len() - raw.trim_start_matches('0').len();
    let digits = raw.trim_matches('0');
    let decpt = int_len + exp - lead as i32;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if -4 < decpt && decpt <= 16 {
        if decpt <= 0 {
            out.push_str("0.");
            out.push_str(&"0".repeat((-decpt) as usize));
            out.push_str(digits);
        } else if decpt as usize >= digits.len() {
            out.push_str(digits);
            out.push_str(&"0".repeat(decpt as usize - digits.len()));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..decpt as usize]);
            out.push('.');
            out.push_str(&digits[decpt as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let e = decpt - 1;
        out.push_str(&format!("e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()));
    }
    out
}

fn represent(v: &Value, o: &DumpOpts, out: &mut Vec<Ev>) {
    match v {
        Value::Null => out.push(scalar("tag:yaml.org,2002:null", "null")),
        Value::Bool(b) => out.push(scalar("tag:yaml.org,2002:bool", if *b { "true" } else { "false" })),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                out.push(scalar("tag:yaml.org,2002:int", &n.to_string()));
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                out.push(scalar("tag:yaml.org,2002:float", &represent_float(f)));
            }
        }
        Value::String(s) => out.push(scalar(STR_TAG, s)),
        Value::Array(items) => {
            out.push(Ev::SeqStart {
                flow: o.default_flow_style,
            });
            for item in items {
                represent(item, o, out);
            }
            out.push(Ev::SeqEnd);
        }
        Value::Object(map) => {
            out.push(Ev::MapStart {
                flow: o.default_flow_style,
            });
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            if o.sort_keys {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            for (k, val) in entries {
                out.push(scalar(STR_TAG, k));
                represent(val, o, out);
            }
            out.push(Ev::MapEnd);
        }
    }
}

// ---------------------------------------------------------------------------
// Resolver (YAML 1.1 implicit resolvers, PyYAML `Resolver`)

struct Resolvers {
    bool_: Regex,
    float: Regex,
    int: Regex,
    merge: Regex,
    null: Regex,
    timestamp: Regex,
    value: Regex,
    yaml: Regex,
}

fn resolvers() -> &'static Resolvers {
    static R: OnceLock<Resolvers> = OnceLock::new();
    // Python's `$` (no MULTILINE) also matches right before a final "\n".
    let mk = |p: &str| Regex::new(&format!("^(?:{p})\n?\\z")).unwrap();
    R.get_or_init(|| Resolvers {
        bool_: mk("yes|Yes|YES|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF"),
        float: mk(concat!(
            r"[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?",
            r"|\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?",
            r"|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*",
            r"|[-+]?\.(?:inf|Inf|INF)",
            r"|\.(?:nan|NaN|NAN)"
        )),
        int: mk(concat!(
            r"[-+]?0b[0-1_]+",
            r"|[-+]?0[0-7_]+",
            r"|[-+]?(?:0|[1-9][0-9_]*)",
            r"|[-+]?0x[0-9a-fA-F_]+",
            r"|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+"
        )),
        merge: mk("<<"),
        null: mk("~|null|Null|NULL|"),
        timestamp: mk(concat!(
            r"[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]",
            r"|[0-9][0-9][0-9][0-9]-[0-9][0-9]?-[0-9][0-9]?",
            r"(?:[Tt]|[ \t]+)[0-9][0-9]?",
            r":[0-9][0-9]:[0-9][0-9](?:\.[0-9]*)?",
            r"(?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?"
        )),
        value: mk("="),
        yaml: mk(r"!|&|\*"),
    })
}

/// `Resolver.resolve(ScalarNode, value, (True, False))`.
fn resolve(value: &str) -> &'static str {
    let r = resolvers();
    let first = value.chars().next();
    let table: [(&str, &Regex, &str); 8] = [
        ("tag:yaml.org,2002:bool", &r.bool_, "yYnNtTfFoO"),
        ("tag:yaml.org,2002:float", &r.float, "-+0123456789."),
        ("tag:yaml.org,2002:int", &r.int, "-+0123456789"),
        ("tag:yaml.org,2002:merge", &r.merge, "<"),
        ("tag:yaml.org,2002:null", &r.null, "~nN"),
        ("tag:yaml.org,2002:timestamp", &r.timestamp, "0123456789"),
        ("tag:yaml.org,2002:value", &r.value, "="),
        ("tag:yaml.org,2002:yaml", &r.yaml, "!&*"),
    ];
    for (tag, re, firsts) in table {
        let applies = match first {
            None => tag == "tag:yaml.org,2002:null",
            Some(c) => firsts.contains(c),
        };
        if applies && re.is_match(value) {
            return tag;
        }
    }
    STR_TAG
}

// ---------------------------------------------------------------------------
// Emitter

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    StreamStart,
    FirstDocumentStart,
    DocumentStart,
    DocumentEnd,
    DocumentRoot,
    Nothing,
    FirstFlowSequenceItem,
    FlowSequenceItem,
    FirstFlowMappingKey,
    FlowMappingKey,
    FlowMappingSimpleValue,
    FlowMappingValue,
    FirstBlockSequenceItem,
    BlockSequenceItem,
    FirstBlockMappingKey,
    BlockMappingKey,
    BlockMappingSimpleValue,
    BlockMappingValue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    Plain,
    Single,
    Double,
}

#[derive(Clone, Copy, Debug)]
struct Analysis {
    empty: bool,
    multiline: bool,
    allow_flow_plain: bool,
    allow_block_plain: bool,
    allow_single_quoted: bool,
}

fn is_break(c: char) -> bool {
    matches!(c, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_ws(c: char) -> bool {
    matches!(c, '\0' | ' ' | '\t' | '\r') || is_break(c)
}

/// `Emitter.analyze_scalar`.
fn analyze_scalar(scalar: &[char], allow_unicode: bool) -> Analysis {
    if scalar.is_empty() {
        return Analysis {
            empty: true,
            multiline: false,
            allow_flow_plain: false,
            allow_block_plain: true,
            allow_single_quoted: true,
        };
    }
    let mut block_indicators = false;
    let mut flow_indicators = false;
    let mut line_breaks = false;
    let mut special_characters = false;
    let mut leading_space = false;
    let mut leading_break = false;
    let mut trailing_space = false;
    let mut trailing_break = false;
    let mut break_space = false;
    let mut space_break = false;

    if scalar.starts_with(&['-', '-', '-']) || scalar.starts_with(&['.', '.', '.']) {
        block_indicators = true;
        flow_indicators = true;
    }
    let mut preceded_by_whitespace = true;
    let mut followed_by_whitespace = scalar.len() == 1 || is_ws(scalar[1]);
    let mut previous_space = false;
    let mut previous_break = false;

    let n = scalar.len();
    let mut index = 0;
    while index < n {
        let ch = scalar[index];
        if index == 0 {
            if "#,[]{}&*!|>'\"%@`".contains(ch) {
                flow_indicators = true;
                block_indicators = true;
            }
            if ch == '?' || ch == ':' {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '-' && followed_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        } else {
            if ",?[]{}".contains(ch) {
                flow_indicators = true;
            }
            if ch == ':' {
                flow_indicators = true;
                if followed_by_whitespace {
                    block_indicators = true;
                }
            }
            if ch == '#' && preceded_by_whitespace {
                flow_indicators = true;
                block_indicators = true;
            }
        }

        if is_break(ch) {
            line_breaks = true;
        }
        if !(ch == '\n' || ('\x20'..='\x7e').contains(&ch)) {
            let printable = ch == '\u{85}'
                || ('\u{a0}'..='\u{d7ff}').contains(&ch)
                || ('\u{e000}'..='\u{fffd}').contains(&ch)
                || ('\u{10000}'..'\u{10ffff}').contains(&ch);
            if printable && ch != '\u{feff}' {
                if !allow_unicode {
                    special_characters = true;
                }
            } else {
                special_characters = true;
            }
        }

        if ch == ' ' {
            if index == 0 {
                leading_space = true;
            }
            if index == n - 1 {
                trailing_space = true;
            }
            if previous_break {
                break_space = true;
            }
            previous_space = true;
            previous_break = false;
        } else if is_break(ch) {
            if index == 0 {
                leading_break = true;
            }
            if index == n - 1 {
                trailing_break = true;
            }
            if previous_space {
                space_break = true;
            }
            previous_space = false;
            previous_break = true;
        } else {
            previous_space = false;
            previous_break = false;
        }

        index += 1;
        preceded_by_whitespace = is_ws(ch);
        followed_by_whitespace = index + 1 >= n || is_ws(scalar[index + 1]);
    }

    let mut allow_flow_plain = true;
    let mut allow_block_plain = true;
    let mut allow_single_quoted = true;
    if leading_space || leading_break || trailing_space || trailing_break {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if break_space {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if space_break || special_characters {
        allow_flow_plain = false;
        allow_block_plain = false;
        allow_single_quoted = false;
    }
    if line_breaks {
        allow_flow_plain = false;
        allow_block_plain = false;
    }
    if flow_indicators {
        allow_flow_plain = false;
    }
    if block_indicators {
        allow_block_plain = false;
    }
    Analysis {
        empty: false,
        multiline: line_breaks,
        allow_flow_plain,
        allow_block_plain,
        allow_single_quoted,
    }
}

/// `Emitter.prepare_tag` for the `tag:yaml.org,2002:` prefix (always `!!xxx`).
fn prepare_tag(tag: &str) -> String {
    match tag.strip_prefix("tag:yaml.org,2002:") {
        Some(suffix) if !suffix.is_empty() => format!("!!{suffix}"),
        _ => format!("!<{tag}>"),
    }
}

struct Emitter {
    events: Vec<Ev>,
    pos: usize,
    out: String,
    states: Vec<State>,
    state: State,
    indents: Vec<Option<usize>>,
    indent: Option<usize>,
    flow_level: usize,
    root_context: bool,
    simple_key_context: bool,
    mapping_context: bool,
    column: usize,
    whitespace: bool,
    indention: bool,
    open_ended: bool,
    allow_unicode: bool,
    best_indent: usize,
    best_width: usize,
    style: Option<Style>,
}

impl Emitter {
    fn new(events: Vec<Ev>, o: &DumpOpts) -> Self {
        let best_indent = 2;
        let best_width = if o.width > best_indent * 2 { o.width } else { 80 };
        Emitter {
            events,
            pos: 0,
            out: String::new(),
            states: Vec::new(),
            state: State::StreamStart,
            indents: Vec::new(),
            indent: None,
            flow_level: 0,
            root_context: false,
            simple_key_context: false,
            mapping_context: false,
            column: 0,
            whitespace: true,
            indention: true,
            open_ended: false,
            allow_unicode: o.allow_unicode,
            best_indent,
            best_width,
            style: None,
        }
    }

    fn run(&mut self) {
        while self.pos < self.events.len() {
            self.step();
            self.pos += 1;
        }
    }

    fn ev(&self) -> &Ev {
        &self.events[self.pos]
    }

    fn next_ev(&self) -> Option<&Ev> {
        self.events.get(self.pos + 1)
    }

    fn pop_state(&mut self) {
        self.state = self.states.pop().unwrap_or(State::Nothing);
    }

    fn pop_indent(&mut self) {
        self.indent = self.indents.pop().flatten();
    }

    fn increase_indent(&mut self, flow: bool, indentless: bool) {
        self.indents.push(self.indent);
        match self.indent {
            None => self.indent = Some(if flow { self.best_indent } else { 0 }),
            Some(i) if !indentless => self.indent = Some(i + self.best_indent),
            _ => {}
        }
    }

    fn step(&mut self) {
        match self.state {
            State::StreamStart => self.state = State::FirstDocumentStart,
            State::FirstDocumentStart => self.expect_document_start(true),
            State::DocumentStart => self.expect_document_start(false),
            State::DocumentEnd => {
                self.write_indent();
                self.state = State::DocumentStart;
            }
            State::DocumentRoot => {
                self.states.push(State::DocumentEnd);
                self.expect_node(true, false, false, false);
            }
            State::Nothing => {}
            State::FirstFlowSequenceItem | State::FlowSequenceItem => {
                if matches!(self.ev(), Ev::SeqEnd) {
                    self.pop_indent();
                    self.flow_level -= 1;
                    self.write_indicator("]", false, false, false);
                    self.pop_state();
                } else {
                    if self.state == State::FlowSequenceItem {
                        self.write_indicator(",", false, false, false);
                    }
                    if self.column > self.best_width {
                        self.write_indent();
                    }
                    self.states.push(State::FlowSequenceItem);
                    self.expect_node(false, true, false, false);
                }
            }
            State::FirstFlowMappingKey | State::FlowMappingKey => {
                if matches!(self.ev(), Ev::MapEnd) {
                    self.pop_indent();
                    self.flow_level -= 1;
                    self.write_indicator("}", false, false, false);
                    self.pop_state();
                } else {
                    if self.state == State::FlowMappingKey {
                        self.write_indicator(",", false, false, false);
                    }
                    if self.column > self.best_width {
                        self.write_indent();
                    }
                    if self.check_simple_key() {
                        self.states.push(State::FlowMappingSimpleValue);
                        self.expect_node(false, false, true, true);
                    } else {
                        self.write_indicator("?", true, false, false);
                        self.states.push(State::FlowMappingValue);
                        self.expect_node(false, false, true, false);
                    }
                }
            }
            State::FlowMappingSimpleValue => {
                self.write_indicator(":", false, false, false);
                self.states.push(State::FlowMappingKey);
                self.expect_node(false, false, true, false);
            }
            State::FlowMappingValue => {
                if self.column > self.best_width {
                    self.write_indent();
                }
                self.write_indicator(":", true, false, false);
                self.states.push(State::FlowMappingKey);
                self.expect_node(false, false, true, false);
            }
            State::FirstBlockSequenceItem | State::BlockSequenceItem => {
                if self.state == State::BlockSequenceItem && matches!(self.ev(), Ev::SeqEnd) {
                    self.pop_indent();
                    self.pop_state();
                } else {
                    self.write_indent();
                    self.write_indicator("-", true, false, true);
                    self.states.push(State::BlockSequenceItem);
                    self.expect_node(false, true, false, false);
                }
            }
            State::FirstBlockMappingKey | State::BlockMappingKey => {
                if self.state == State::BlockMappingKey && matches!(self.ev(), Ev::MapEnd) {
                    self.pop_indent();
                    self.pop_state();
                } else {
                    self.write_indent();
                    if self.check_simple_key() {
                        self.states.push(State::BlockMappingSimpleValue);
                        self.expect_node(false, false, true, true);
                    } else {
                        self.write_indicator("?", true, false, true);
                        self.states.push(State::BlockMappingValue);
                        self.expect_node(false, false, true, false);
                    }
                }
            }
            State::BlockMappingSimpleValue => {
                self.write_indicator(":", false, false, false);
                self.states.push(State::BlockMappingKey);
                self.expect_node(false, false, true, false);
            }
            State::BlockMappingValue => {
                self.write_indent();
                self.write_indicator(":", true, false, true);
                self.states.push(State::BlockMappingKey);
                self.expect_node(false, false, true, false);
            }
        }
    }

    fn expect_document_start(&mut self, first: bool) {
        match self.ev() {
            Ev::DocStart => {
                if !first {
                    self.write_indent();
                    self.write_indicator("---", true, false, false);
                }
                self.state = State::DocumentRoot;
            }
            Ev::StreamEnd => {
                if self.open_ended {
                    self.write_indicator("...", true, false, false);
                    self.write_indent();
                }
                self.state = State::Nothing;
            }
            _ => {}
        }
    }

    fn expect_node(&mut self, root: bool, _sequence: bool, mapping: bool, simple_key: bool) {
        self.root_context = root;
        self.mapping_context = mapping;
        self.simple_key_context = simple_key;
        let (is_seq, is_map, flow) = match self.ev() {
            Ev::Scalar { .. } => (false, false, false),
            Ev::SeqStart { flow } => (true, false, *flow),
            Ev::MapStart { flow } => (false, true, *flow),
            _ => return,
        };
        if is_seq {
            if self.flow_level > 0 || flow || matches!(self.next_ev(), Some(Ev::SeqEnd)) {
                self.write_indicator("[", true, true, false);
                self.flow_level += 1;
                self.increase_indent(true, false);
                self.state = State::FirstFlowSequenceItem;
            } else {
                let indentless = self.mapping_context && !self.indention;
                self.increase_indent(false, indentless);
                self.state = State::FirstBlockSequenceItem;
            }
        } else if is_map {
            if self.flow_level > 0 || flow || matches!(self.next_ev(), Some(Ev::MapEnd)) {
                self.write_indicator("{", true, true, false);
                self.flow_level += 1;
                self.increase_indent(true, false);
                self.state = State::FirstFlowMappingKey;
            } else {
                self.increase_indent(false, false);
                self.state = State::FirstBlockMappingKey;
            }
        } else {
            self.process_tag();
            self.increase_indent(true, false);
            self.process_scalar();
            self.pop_indent();
            self.pop_state();
        }
    }

    fn check_simple_key(&self) -> bool {
        match self.ev() {
            Ev::Scalar { tag, value, .. } => {
                let a = analyze_scalar(value, self.allow_unicode);
                let length = prepare_tag(tag).chars().count() + value.len();
                length < 128 && !a.empty && !a.multiline
            }
            Ev::SeqStart { .. } => {
                prepare_tag("tag:yaml.org,2002:seq").len() < 128 && matches!(self.next_ev(), Some(Ev::SeqEnd))
            }
            Ev::MapStart { .. } => {
                prepare_tag("tag:yaml.org,2002:map").len() < 128 && matches!(self.next_ev(), Some(Ev::MapEnd))
            }
            _ => false,
        }
    }

    fn choose_scalar_style(&self, value: &[char], implicit: (bool, bool)) -> Style {
        let a = analyze_scalar(value, self.allow_unicode);
        if implicit.0
            && !(self.simple_key_context && (a.empty || a.multiline))
            && ((self.flow_level > 0 && a.allow_flow_plain) || (self.flow_level == 0 && a.allow_block_plain))
        {
            return Style::Plain;
        }
        if a.allow_single_quoted && !(self.simple_key_context && a.multiline) {
            return Style::Single;
        }
        Style::Double
    }

    fn process_tag(&mut self) {
        let (tag, style, implicit) = match self.ev() {
            Ev::Scalar { tag, value, implicit } => (*tag, self.choose_scalar_style(value, *implicit), *implicit),
            _ => return,
        };
        self.style = Some(style);
        if (style == Style::Plain && implicit.0) || (style != Style::Plain && implicit.1) {
            return;
        }
        let t = prepare_tag(tag);
        self.write_indicator(&t, true, false, false);
    }

    fn process_scalar(&mut self) {
        let (text, implicit) = match self.ev() {
            Ev::Scalar { value, implicit, .. } => (value.clone(), *implicit),
            _ => return,
        };
        let style = match self.style.take() {
            Some(s) => s,
            None => self.choose_scalar_style(&text, implicit),
        };
        let split = !self.simple_key_context;
        match style {
            Style::Double => self.write_double_quoted(&text, split),
            Style::Single => self.write_single_quoted(&text, split),
            Style::Plain => self.write_plain(&text, split),
        }
    }

    // Writers.

    fn write_raw(&mut self, chars: &[char]) {
        self.column += chars.len();
        self.out.extend(chars.iter());
    }

    fn write_str(&mut self, s: &str) {
        self.column += s.chars().count();
        self.out.push_str(s);
    }

    fn write_indicator(&mut self, indicator: &str, need_whitespace: bool, whitespace: bool, indention: bool) {
        if !(self.whitespace || !need_whitespace) {
            self.out.push(' ');
            self.column += 1;
        }
        self.whitespace = whitespace;
        self.indention = self.indention && indention;
        self.column += indicator.chars().count();
        self.open_ended = false;
        self.out.push_str(indicator);
    }

    fn write_indent(&mut self) {
        let indent = self.indent.unwrap_or(0);
        if !self.indention || self.column > indent || (self.column == indent && !self.whitespace) {
            self.write_line_break(None);
        }
        if self.column < indent {
            self.whitespace = true;
            for _ in self.column..indent {
                self.out.push(' ');
            }
            self.column = indent;
        }
    }

    fn write_line_break(&mut self, data: Option<char>) {
        self.whitespace = true;
        self.indention = true;
        self.column = 0;
        self.out.push(data.unwrap_or('\n'));
    }

    fn write_breaks(&mut self, breaks: &[char]) {
        for &br in breaks {
            if br == '\n' {
                self.write_line_break(None);
            } else {
                self.write_line_break(Some(br));
            }
        }
    }

    fn write_single_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("'", true, false, false);
        let n = text.len();
        let mut spaces = false;
        let mut breaks = false;
        let mut start = 0;
        let mut end = 0;
        while end <= n {
            let ch = text.get(end).copied();
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > self.best_width && split && start != 0 && end != n {
                        self.write_indent();
                    } else {
                        self.write_raw(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if !ch.is_some_and(is_break) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    self.write_breaks(&text[start..end]);
                    self.write_indent();
                    start = end;
                }
            } else if (ch.is_none() || ch.is_some_and(|c| c == ' ' || is_break(c) || c == '\'')) && start < end {
                self.write_raw(&text[start..end]);
                start = end;
            }
            if ch == Some('\'') {
                self.write_str("''");
                start = end + 1;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = is_break(c);
            }
            end += 1;
        }
        self.write_indicator("'", false, false, false);
    }

    fn write_double_quoted(&mut self, text: &[char], split: bool) {
        self.write_indicator("\"", true, false, false);
        let n = text.len();
        let mut start = 0usize;
        let mut end = 0usize;
        while end <= n {
            let ch = text.get(end).copied();
            let needs_escape = match ch {
                None => true,
                Some(c) => {
                    "\"\\\u{85}\u{2028}\u{2029}\u{feff}".contains(c)
                        || !(('\x20'..='\x7e').contains(&c)
                            || (self.allow_unicode
                                && (('\u{a0}'..='\u{d7ff}').contains(&c) || ('\u{e000}'..='\u{fffd}').contains(&c))))
                }
            };
            if needs_escape {
                if start < end {
                    self.write_raw(&text[start..end]);
                    start = end;
                }
                if let Some(c) = ch {
                    let data = match c {
                        '\0' => "\\0".to_string(),
                        '\x07' => "\\a".to_string(),
                        '\x08' => "\\b".to_string(),
                        '\x09' => "\\t".to_string(),
                        '\x0a' => "\\n".to_string(),
                        '\x0b' => "\\v".to_string(),
                        '\x0c' => "\\f".to_string(),
                        '\x0d' => "\\r".to_string(),
                        '\x1b' => "\\e".to_string(),
                        '"' => "\\\"".to_string(),
                        '\\' => "\\\\".to_string(),
                        '\u{85}' => "\\N".to_string(),
                        '\u{a0}' => "\\_".to_string(),
                        '\u{2028}' => "\\L".to_string(),
                        '\u{2029}' => "\\P".to_string(),
                        c if (c as u32) <= 0xff => format!("\\x{:02X}", c as u32),
                        c if (c as u32) <= 0xffff => format!("\\u{:04X}", c as u32),
                        c => format!("\\U{:08X}", c as u32),
                    };
                    self.write_str(&data);
                    start = end + 1;
                }
            }
            if 0 < end
                && end + 1 < n
                && (ch == Some(' ') || start >= end)
                && self.column as isize + (end as isize - start as isize) > self.best_width as isize
                && split
            {
                if start < end {
                    self.write_raw(&text[start..end]);
                    start = end;
                }
                self.write_str("\\");
                self.write_indent();
                self.whitespace = false;
                self.indention = false;
                if text[start] == ' ' {
                    self.write_str("\\");
                }
            }
            end += 1;
        }
        self.write_indicator("\"", false, false, false);
    }

    fn write_plain(&mut self, text: &[char], split: bool) {
        if self.root_context {
            self.open_ended = true;
        }
        if text.is_empty() {
            return;
        }
        if !self.whitespace {
            self.write_str(" ");
        }
        self.whitespace = false;
        self.indention = false;
        let n = text.len();
        let mut spaces = false;
        let mut breaks = false;
        let mut start = 0;
        let mut end = 0;
        while end <= n {
            let ch = text.get(end).copied();
            if spaces {
                if ch != Some(' ') {
                    if start + 1 == end && self.column > self.best_width && split {
                        self.write_indent();
                        self.whitespace = false;
                        self.indention = false;
                    } else {
                        self.write_raw(&text[start..end]);
                    }
                    start = end;
                }
            } else if breaks {
                if !ch.is_some_and(is_break) {
                    if text[start] == '\n' {
                        self.write_line_break(None);
                    }
                    self.write_breaks(&text[start..end]);
                    self.write_indent();
                    self.whitespace = false;
                    self.indention = false;
                    start = end;
                }
            } else if ch.is_none() || ch.is_some_and(|c| c == ' ' || is_break(c)) {
                self.write_raw(&text[start..end]);
                start = end;
            }
            if let Some(c) = ch {
                spaces = c == ' ';
                breaks = is_break(c);
            }
            end += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dump(v: Value) -> String {
        safe_dump(&v, &DumpOpts::default())
    }

    fn dump_with(v: Value, f: impl FnOnce(&mut DumpOpts)) -> String {
        let mut o = DumpOpts::default();
        f(&mut o);
        safe_dump(&v, &o)
    }

    #[test]
    fn block_mapping_sorted_with_indentless_sequences_and_empty_flow() {
        let v = json!({"b": [1, "two", null], "a": {"x": true, "y": 1.5}, "c": [], "d": {}});
        assert_eq!(
            dump(v),
            "a:\n  x: true\n  y: 1.5\nb:\n- 1\n- two\n- null\nc: []\nd: {}\n"
        );
        assert_eq!(
            dump_with(json!({"z": 1, "a": 2}), |o| o.sort_keys = false),
            "z: 1\na: 2\n"
        );
    }

    #[test]
    fn implicitly_resolving_strings_are_quoted() {
        let v = json!(["yes", "123", "2024-01-01", "", "~", "null", "1e5", "0o17", "<<"]);
        assert_eq!(
            dump(v),
            "- 'yes'\n- '123'\n- '2024-01-01'\n- ''\n- '~'\n- 'null'\n- 1e5\n- 0o17\n- '<<'\n"
        );
    }

    #[test]
    fn indicators_and_edge_whitespace_force_quotes() {
        let v = json!(["- a", "a: b", "a #b", "#x", "it's", " lead", "trail ", "?", "---"]);
        assert_eq!(
            dump(v),
            "- '- a'\n- 'a: b'\n- 'a #b'\n- '#x'\n- it's\n- ' lead'\n- 'trail '\n- '?'\n- '---'\n"
        );
    }

    #[test]
    fn multiline_strings_are_single_quoted_with_blank_line_breaks() {
        let v = json!({"k": "a\nb", "t": "line one\nline two\n"});
        assert_eq!(dump(v), "k: 'a\n\n  b'\nt: 'line one\n\n  line two\n\n  '\n");
    }

    #[test]
    fn double_quoted_escapes_depend_on_allow_unicode() {
        let v = json!(["é😀", "\u{7}\u{0}\u{feff}", "a\u{2028}b"]);
        assert_eq!(dump(v), "- \"\\xE9\\U0001F600\"\n- \"\\a\\0\\uFEFF\"\n- \"a\\Lb\"\n");
        let v = json!(["é😀", "\u{7}\u{feff}"]);
        assert_eq!(dump_with(v, |o| o.allow_unicode = true), "- é😀\n- \"\\a\\uFEFF\"\n");
    }

    #[test]
    fn long_scalars_fold_at_best_width() {
        let v = json!({"long": format!("{}end", "word ".repeat(20))});
        assert_eq!(
            dump(v),
            "long: word word word word word word word word word word word word word word word word\n  word word word word end\n"
        );
        let v = json!({"long": "é ".repeat(50)});
        let expected = concat!(
            "long: \"\\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9\\\n",
            "  \\ \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9\\\n",
            "  \\ \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9 \\xE9\\\n",
            "  \\ \\xE9 \\xE9 \\xE9 \"\n",
        );
        assert_eq!(dump(v), expected);
    }

    #[test]
    fn floats_follow_represent_float() {
        let v = json!([1e16, 1e-05, -0.0, 2171434199828883.2, 1000000000000000i64]);
        assert_eq!(
            dump(v),
            "- 1.0e+16\n- 1.0e-05\n- -0.0\n- 2171434199828883.2\n- 1000000000000000\n"
        );
    }

    #[test]
    fn top_level_plain_scalar_gets_document_end_marker() {
        assert_eq!(dump(json!("plain")), "plain\n...\n");
        assert_eq!(dump(json!("yes")), "'yes'\n");
    }

    #[test]
    fn empty_and_overlong_keys_use_complex_key_syntax() {
        let long = "k".repeat(123);
        let mut m = serde_json::Map::new();
        m.insert(long.clone(), json!(1));
        m.insert(String::new(), json!(2));
        assert_eq!(dump(Value::Object(m)), format!("? ''\n: 2\n? {long}\n: 1\n"));
    }

    #[test]
    fn nested_sequences_and_flow_style() {
        assert_eq!(
            dump(json!({"a": [[1, 2], {"x": [3]}]})),
            "a:\n- - 1\n  - 2\n- x:\n  - 3\n"
        );
        let v = json!({"a": [1, {"b": "c"}], "e": {}});
        assert_eq!(
            dump_with(v, |o| o.default_flow_style = true),
            "{a: [1, {b: c}], e: {}}\n"
        );
    }

    /// Differential check against PyYAML: `PYYAML_DUMP_CASES=<file.jsonl>` where
    /// each line is `{"v": ..., "sort_keys": b, "allow_unicode": b,
    /// "default_flow_style": b, "expected": "<yaml.safe_dump output>"}`.
    #[test]
    #[ignore]
    fn differential_cases_from_env() {
        let Ok(path) = std::env::var("PYYAML_DUMP_CASES") else {
            return;
        };
        let text = std::fs::read_to_string(path).unwrap();
        let (mut ok, mut bad) = (0, 0);
        for line in text.lines().filter(|l| !l.is_empty()) {
            let c: Value = serde_json::from_str(line).unwrap();
            let o = DumpOpts {
                sort_keys: c["sort_keys"].as_bool().unwrap(),
                allow_unicode: c["allow_unicode"].as_bool().unwrap(),
                default_flow_style: c["default_flow_style"].as_bool().unwrap(),
                width: c["width"].as_u64().unwrap_or(80) as usize,
            };
            let got = safe_dump(&c["v"], &o);
            if got == c["expected"].as_str().unwrap() {
                ok += 1;
            } else {
                bad += 1;
                if bad <= 50 {
                    eprintln!("MISMATCH {}", serde_json::json!({"case": c, "got": got}));
                }
            }
        }
        eprintln!("differential: {ok} ok, {bad} mismatches");
        assert_eq!(bad, 0);
    }
}
