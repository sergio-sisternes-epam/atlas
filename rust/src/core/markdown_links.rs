//! Port of `scripts/atlas_cli/core/markdown_links.py`: Markdown
//! reference-definition destinations and their source spans.

use crate::core::pyval::{isspace, strip};
use regex::Regex;
use std::sync::LazyLock;

static DEFINITION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}\[(?:\\.|[^\]\\\n])+\]:[ \t]*").unwrap());
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})").unwrap());
static TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^[ \t]+(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\((?:\\.|[^)\\])*\))[ \t]*\z"#).unwrap()
});

/// `str.splitlines(keepends=True)`.
pub fn splitlines_keepends(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut iter = s.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let is_break = matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if is_break {
            let mut end = i + c.len_utf8();
            if c == '\r'
                && let Some(&(j, '\n')) = iter.peek()
            {
                end = j + 1;
                iter.next();
            }
            out.push(&s[start..end]);
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Destination spans `(start, end, destination)` for reference definitions
/// outside fenced code. Offsets are character (code point) offsets into
/// `text`, as in Python.
pub fn reference_destinations(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let lines = splitlines_keepends(text);
    let mut offset = 0usize;
    let mut fence: Option<String> = None;
    for index in 0..lines.len() {
        let line = lines[index];
        let marker = FENCE.captures(line);
        if let Some(m) = &marker {
            let run = m.get(1).unwrap().as_str();
            let mend = m.get(0).unwrap().end();
            match &fence {
                None => fence = Some(run.to_string()),
                Some(f) => {
                    if run.as_bytes()[0] == f.as_bytes()[0] && run.len() >= f.len() && strip(&line[mend..]).is_empty() {
                        fence = None;
                    }
                }
            }
        }
        let matched = if fence.is_none() && marker.is_none() {
            DEFINITION.find(line)
        } else {
            None
        };
        if let Some(m) = matched {
            let line_c: Vec<char> = line.chars().collect();
            let mut start = char_len(&line[..m.end()]);
            let mut dest: Vec<char> = line_c.clone();
            let mut dest_offset = offset;
            if strip(&line[m.end()..]).is_empty() && index + 1 < lines.len() {
                let next = lines[index + 1];
                dest = next.chars().collect();
                dest_offset += line_c.len();
                start = dest.len() - char_len(next.trim_start_matches([' ', '\t']));
            }
            let n = dest.len();
            let mut end = start;
            if start < n && dest[start] == '<' {
                end += 1;
                while end < n && dest[end] != '>' && dest[end] != '\n' {
                    if dest[end] == '\\' {
                        end += 1;
                    }
                    end += 1;
                }
                if end >= n || dest[end] != '>' {
                    end = start;
                } else {
                    end += 1;
                }
            } else {
                let mut depth: i64 = 0;
                while end < n && !isspace(dest[end]) {
                    let ch = dest[end];
                    if ch == '\\' && end + 1 < n {
                        end += 2;
                        continue;
                    }
                    if ch == '<' || ch == '>' {
                        break;
                    }
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                        if depth < 0 {
                            break;
                        }
                    }
                    end += 1;
                }
                if depth != 0 {
                    end = start;
                }
            }
            // Python slicing clamps out-of-range ends.
            let end_c = end.min(n);
            let rest: String = dest[end_c..].iter().collect();
            let rest = rest.trim_end_matches(['\r', '\n']);
            if end > start && (strip(rest).is_empty() || TITLE.is_match(rest)) {
                let d: String = dest[start.min(n)..end_c].iter().collect();
                out.push((dest_offset + start, dest_offset + end, d));
            }
        }
        offset += char_len(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_reference_destinations() {
        let text = "é\n[a]: <x y.md> \"t\"\n```\n[b]: in-fence.md\n```\n[c]:\n  c(1).md\n[d]: bad(.md\n";
        let got = reference_destinations(text);
        assert_eq!(
            got,
            vec![(7, 15, "<x y.md>".to_string()), (52, 59, "c(1).md".to_string())]
        );
        let got = reference_destinations("[a]: x\\\n[b]: <a\\>\n[c]: a\\ b \"t\" x\n");
        assert_eq!(got, vec![(5, 8, "x\\\n".to_string())]);
    }
}
