//! `_path_scalars` / `_yaml_scalar` of `mv.py`: locate scalar `path` values
//! in frontmatter with PyYAML-compatible source spans (character offsets).
//!
//! yaml-rust2 only reports scalar start marks, so the end mark is recomputed
//! here following PyYAML's scanner (`scan_plain`, `scan_flow_scalar`,
//! `scan_block_scalar`).

use std::sync::LazyLock;

use regex::Regex;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

use crate::pyjson;
use crate::pyyaml::{self, LoadOpts, YVal};

static PLAIN_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_./+@~-]*(?: [A-Za-z0-9_./+@~-]+)*$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Plain,
    Single,
    Double,
    Literal,
    Folded,
}

#[derive(Debug, Clone)]
pub struct PathNode {
    pub value: String,
    pub style: Style,
    pub start: usize,
    pub end: usize,
}

enum Frame {
    Map {
        flow: bool,
        expect_key: bool,
        key: Option<(String, usize, usize)>,
    },
    Seq,
}

fn is_break(c: char) -> bool {
    matches!(c, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_ws_or_end(c: Option<char>) -> bool {
    match c {
        None => true,
        Some(c) => c == ' ' || c == '\t' || is_break(c),
    }
}

struct Src {
    c: Vec<char>,
}

impl Src {
    fn at(&self, i: usize) -> Option<char> {
        self.c.get(i).copied()
    }

    fn column(&self, i: usize) -> usize {
        let mut col = 0;
        let mut j = i;
        while j > 0 && !is_break(self.c[j - 1]) {
            j -= 1;
            col += 1;
        }
        col
    }

    /// Consume one line break at `i`; returns the new position.
    fn line_break(&self, i: usize) -> usize {
        match self.at(i) {
            Some('\r') if self.at(i + 1) == Some('\n') => i + 2,
            Some(c) if is_break(c) => i + 1,
            _ => i,
        }
    }

    fn doc_separator(&self, i: usize) -> bool {
        let p: String = self.c.iter().skip(i).take(3).collect();
        (p == "---" || p == "...") && is_ws_or_end(self.at(i + 3)) && self.column(i) == 0
    }

    fn quoted_end(&self, start: usize, double: bool) -> usize {
        let q = if double { '"' } else { '\'' };
        let mut i = start + 1;
        while let Some(c) = self.at(i) {
            if double && c == '\\' {
                i += 2;
                continue;
            }
            if c == q {
                if !double && self.at(i + 1) == Some('\'') {
                    i += 2;
                    continue;
                }
                return i + 1;
            }
            i += 1;
        }
        self.c.len()
    }

    fn plain_end(&self, start: usize, indent: usize, flow: bool) -> usize {
        let mut i = start;
        let mut end = start;
        loop {
            if self.at(i) == Some('#') {
                break;
            }
            let mut length = 0;
            loop {
                let ch = self.at(i + length);
                let stop = match ch {
                    None => true,
                    Some(c) if c == ' ' || c == '\t' || is_break(c) => true,
                    Some(':') => {
                        let nx = self.at(i + length + 1);
                        is_ws_or_end(nx) || (flow && matches!(nx, Some(',' | '[' | ']' | '{' | '}')))
                    }
                    Some(c) => flow && matches!(c, ',' | '?' | '[' | ']' | '{' | '}'),
                };
                if stop {
                    break;
                }
                length += 1;
            }
            if length == 0 {
                break;
            }
            i += length;
            end = i;
            // scan_plain_spaces
            let mut j = i;
            while self.at(j) == Some(' ') {
                j += 1;
            }
            let had_spaces = j > i;
            let mut got = had_spaces;
            if self.at(j).is_some_and(is_break) {
                j = self.line_break(j);
                if self.doc_separator(j) {
                    break;
                }
                loop {
                    match self.at(j) {
                        Some(' ') => j += 1,
                        Some(c) if is_break(c) => {
                            j = self.line_break(j);
                            if self.doc_separator(j) {
                                return end;
                            }
                        }
                        _ => break,
                    }
                }
                got = true;
            }
            i = j;
            if !got || self.at(i) == Some('#') || (!flow && self.column(i) < indent) {
                break;
            }
        }
        end
    }

    fn block_breaks(&self, mut i: usize, indent: usize) -> (usize, usize) {
        let mut end = i;
        while self.column(i) < indent && self.at(i) == Some(' ') {
            i += 1;
        }
        while self.at(i).is_some_and(is_break) {
            i = self.line_break(i);
            end = i;
            while self.column(i) < indent && self.at(i) == Some(' ') {
                i += 1;
            }
        }
        (i, end)
    }

    fn block_end(&self, start: usize, parent_indent: i64) -> usize {
        let mut i = start + 1;
        let mut increment: Option<usize> = None;
        for _ in 0..2 {
            match self.at(i) {
                Some('+' | '-') => i += 1,
                Some(c) if c.is_ascii_digit() && c != '0' => {
                    increment = c.to_digit(10).map(|d| d as usize);
                    i += 1;
                }
                _ => {}
            }
        }
        while self.at(i) == Some(' ') {
            i += 1;
        }
        if self.at(i) == Some('#') {
            while self.at(i).is_some_and(|c| !is_break(c)) {
                i += 1;
            }
        }
        i = self.line_break(i);
        let min_indent = (parent_indent + 1).max(1) as usize;
        let (mut i, mut end, indent) = match increment {
            None => {
                let mut end = i;
                let mut max_indent = 0;
                while let Some(c) = self.at(i) {
                    if c == ' ' {
                        i += 1;
                        max_indent = max_indent.max(self.column(i));
                    } else if is_break(c) {
                        i = self.line_break(i);
                        end = i;
                    } else {
                        break;
                    }
                }
                (i, end, min_indent.max(max_indent))
            }
            Some(inc) => {
                let indent = min_indent + inc - 1;
                let (i, end) = self.block_breaks(i, indent);
                (i, end, indent)
            }
        };
        while self.column(i) == indent && self.at(i).is_some() {
            while self.at(i).is_some_and(|c| !is_break(c)) {
                i += 1;
            }
            i = self.line_break(i);
            let (ni, nend) = self.block_breaks(i, indent);
            i = ni;
            end = nend;
        }
        end
    }
}

fn is_str_tag(handle: &str, suffix: &str) -> bool {
    (handle == "!!" || handle == "tag:yaml.org,2002:") && suffix == "str"
}

/// `_path_scalars`: scalar `path` values (resolving to `str`) in any mapping.
pub fn path_scalars(frontmatter: &str) -> Vec<PathNode> {
    try_path_scalars(frontmatter).unwrap_or_default()
}

/// `_collect_path_scalars(yaml.compose(frontmatter))`; `None` when PyYAML's
/// composer would raise.
pub fn try_path_scalars(frontmatter: &str) -> Option<Vec<PathNode>> {
    let src = Src {
        c: frontmatter.chars().collect(),
    };
    let mut parser = Parser::new_from_str(frontmatter);
    let mut stack: Vec<Frame> = Vec::new();
    let mut found = Vec::new();
    let mut docs = 0;
    let plain_opts = LoadOpts::default();
    loop {
        let Ok((ev, mark)) = parser.next_token() else {
            return None;
        };
        let mut completed: Option<Option<(String, usize, usize)>> = None;
        match ev {
            Event::StreamEnd => break,
            Event::DocumentStart => {
                docs += 1;
                if docs > 1 {
                    return None;
                }
            }
            Event::MappingStart(..) => {
                let parent_flow = stack.iter().any(|f| matches!(f, Frame::Map { flow: true, .. }));
                let flow = parent_flow || src.at(mark.index()) == Some('{') || in_flow_seq(&src, mark.index());
                stack.push(Frame::Map {
                    flow,
                    expect_key: true,
                    key: None,
                });
            }
            Event::SequenceStart(..) => stack.push(Frame::Seq),
            Event::MappingEnd | Event::SequenceEnd => {
                stack.pop();
                completed = Some(None);
            }
            Event::Alias(_) => completed = Some(None),
            Event::Scalar(value, style, _, tag) => {
                let start = mark.index();
                if let Some(Frame::Map {
                    flow,
                    expect_key: false,
                    key: Some((k, key_col, key_start)),
                }) = stack.last()
                    && k == "path"
                {
                    let is_str = match &tag {
                        Some(t) => is_str_tag(&t.handle, &t.suffix),
                        None => {
                            style != TScalarStyle::Plain
                                || matches!(pyyaml::resolve_plain(&value, &plain_opts), YVal::Str(_))
                        }
                    };
                    let start = match style {
                        // yaml-rust2 marks block scalars at their content; PyYAML at the indicator.
                        TScalarStyle::Literal | TScalarStyle::Folded => (*key_start..start)
                            .find(|&i| matches!(src.at(i), Some('|' | '>')))
                            .unwrap_or(start),
                        _ => start,
                    };
                    if is_str && start < src.c.len() {
                        let (st, end) = match style {
                            TScalarStyle::Plain => (Style::Plain, src.plain_end(start, key_col + 1, *flow)),
                            TScalarStyle::SingleQuoted => (Style::Single, src.quoted_end(start, false)),
                            TScalarStyle::DoubleQuoted => (Style::Double, src.quoted_end(start, true)),
                            TScalarStyle::Literal => (Style::Literal, src.block_end(start, *key_col as i64)),
                            TScalarStyle::Folded => (Style::Folded, src.block_end(start, *key_col as i64)),
                        };
                        found.push(PathNode {
                            value: value.clone(),
                            style: st,
                            start,
                            end: end.min(src.c.len()),
                        });
                    }
                }
                completed = Some(Some((value, src.column(start), start)));
            }
            _ => {}
        }
        if let Some(scalar) = completed
            && let Some(Frame::Map { expect_key, key, .. }) = stack.last_mut()
        {
            if *expect_key {
                *key = scalar;
                *expect_key = false;
            } else {
                *key = None;
                *expect_key = true;
            }
        }
    }
    Some(found)
}

/// Whether `index` sits inside an open `[` flow sequence on the same line
/// (single-pair mappings inside flow sequences have no `{`).
fn in_flow_seq(src: &Src, index: usize) -> bool {
    let mut depth = 0i32;
    let mut j = index;
    while j > 0 {
        j -= 1;
        match src.c[j] {
            c if is_break(c) => return false,
            ']' => depth += 1,
            '[' => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

/// `_yaml_scalar`: render `value` in the original scalar style when safe.
pub fn yaml_scalar(value: &str, style: Style, original: &str) -> String {
    if style == Style::Single {
        return format!("'{}'", value.replace('\'', "''"));
    }
    if style == Style::Plain
        && PLAIN_PATH_RE.is_match(value)
        && matches!(pyyaml::safe_load(value), Ok(Some(YVal::Str(ref s))) if s == value)
    {
        return value.to_string();
    }
    let rendered = pyjson::dumps_with(
        &serde_json::Value::String(value.into()),
        &pyjson::Opts::default().unicode(),
    );
    if matches!(style, Style::Literal | Style::Folded) {
        let trimmed = original.trim_end_matches(|c: char| c.is_whitespace()).len();
        format!("{rendered}{}", &original[trimmed..])
    } else {
        rendered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(fm: &str) -> Vec<(String, Style, String)> {
        let c: Vec<char> = fm.chars().collect();
        path_scalars(fm)
            .into_iter()
            .map(|n| (n.value, n.style, c[n.start..n.end].iter().collect()))
            .collect()
    }

    #[test]
    fn spans_match_pyyaml() {
        let fm = "relates_to:\n  - path: a/b.md # c\n    rel: x\n  - path: 'q''s.md'\n  - {path: \"é/x.md\", rel: y}\npath: |\n  lit.md\n\nk: 1\n";
        let got = spans(fm);
        assert_eq!(got[0], ("a/b.md".into(), Style::Plain, "a/b.md".into()));
        assert_eq!(got[1], ("q's.md".into(), Style::Single, "'q''s.md'".into()));
        assert_eq!(got[2], ("é/x.md".into(), Style::Double, "\"é/x.md\"".into()));
        assert_eq!(got[3], ("lit.md\n".into(), Style::Literal, "|\n  lit.md\n\n".into()));
        assert!(spans("path: 12\n").is_empty());
        assert!(spans("path: [x\n").is_empty());
    }

    #[test]
    fn plain_multiline_and_rendering() {
        let got = spans("path: a b\n  c\nx: 1\n");
        assert_eq!(got[0].2, "a b\n  c");
        assert_eq!(yaml_scalar("a b", Style::Plain, ""), "a b");
        assert_eq!(yaml_scalar("yes", Style::Plain, ""), "\"yes\"");
        assert_eq!(yaml_scalar("x", Style::Literal, "|\n  y\n\n"), "\"x\"\n\n");
    }
}
