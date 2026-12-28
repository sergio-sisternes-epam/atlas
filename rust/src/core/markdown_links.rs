//! Port of `scripts/atlas_cli/core/markdown_links.py`: Markdown
//! reference-definition and inline-link destinations and their source spans.
//!
//! Offsets are character (code point) offsets into the text, as in Python.
//! Each `_PATTERN` of the Python module is a small hand-written matcher here
//! with the same leftmost-first result (including `pos`/`endpos` semantics).

use std::collections::HashSet;

use crate::core::pycasefold::casefold;
use crate::core::pyhtml;
use crate::core::pyval::{isspace, strip};
use crate::core::raw::pyutil::unquote;

/// `string.punctuation`.
const PUNCTUATION: &str = "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";
const MAX_LABEL_LENGTH: usize = 999;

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

fn is_punct(c: char) -> bool {
    PUNCTUATION.contains(c)
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `_PUNCTUATION_ESCAPE.match(t, i)` with `endpos = end`.
fn punct_escape(t: &[char], i: usize, end: usize) -> bool {
    i + 1 < end && t[i] == '\\' && is_punct(t[i + 1])
}

/// Length of a `_LINE_END` match at `i` (`endpos = end`).
fn line_end(t: &[char], i: usize, end: usize) -> Option<usize> {
    if i >= end {
        return None;
    }
    match t[i] {
        '\r' if i + 1 < end && t[i + 1] == '\n' => Some(2),
        '\r' | '\n' => Some(1),
        _ => None,
    }
}

/// End of a `_BLANK_LINE` match at `i` (`endpos = end`).
fn blank_line_at(t: &[char], i: usize, end: usize) -> Option<usize> {
    let mut j = i + line_end(t, i, end)?;
    while j < end && is_blank(t[j]) {
        j += 1;
    }
    line_end(t, j, end)?;
    Some(j)
}

/// `_BLANK_LINE.search(t, start, end)` is not `None`.
fn blank_line_search(t: &[char], start: usize, end: usize) -> bool {
    let end = end.min(t.len());
    (start..end).any(|i| blank_line_at(t, i, end).is_some())
}

/// End of the (always successful) `_INLINE_SPACE.match(t, i)`.
fn inline_space(t: &[char], i: usize) -> usize {
    let n = t.len();
    let mut j = i;
    while j < n && is_blank(t[j]) {
        j += 1;
    }
    if let Some(l) = line_end(t, j, n) {
        j += l;
        while j < n && is_blank(t[j]) {
            j += 1;
        }
    }
    j
}

/// `_REFERENCE_LABEL.match(t, i, end)`: `(match_end, label_start, label_end)`.
fn reference_label(t: &[char], i: usize, end: usize) -> Option<(usize, usize, usize)> {
    let end = end.min(t.len());
    if i >= end || t[i] != '[' {
        return None;
    }
    let mut j = i + 1;
    while j < end {
        match t[j] {
            '\\' if j + 1 < end => j += 2,
            '\\' | '[' => return None,
            ']' => return Some((j + 1, i + 1, j)),
            _ => j += 1,
        }
    }
    None
}

/// `_DEFINITION.match(line)`: `(label_start, label_end, match_end)`.
fn definition_match(line: &[char]) -> Option<(usize, usize, usize)> {
    let i = definition_start(line)?;
    let mut j = i + 1;
    loop {
        match line.get(j)? {
            '\\' if line.get(j + 1).is_some_and(|c| *c != '\n') => j += 2,
            '\\' | '\n' => return None,
            ']' => break,
            _ => j += 1,
        }
    }
    (j > i + 1 && line.get(j + 1) == Some(&':')).then_some((i + 1, j, j + 2))
}

/// `_DEFINITION_START.match(line)`: the offset of the `[`.
fn definition_start(line: &[char]) -> Option<usize> {
    let spaces = line.iter().take(3).take_while(|c| **c == ' ').count();
    (line.get(spaces) == Some(&'[')).then_some(spaces)
}

/// `_FENCE.match(line)`: `(run, match_end)`.
fn fence_match(line: &[char]) -> Option<(Vec<char>, usize)> {
    let spaces = line.iter().take(3).take_while(|c| **c == ' ').count();
    let c = *line.get(spaces)?;
    if c != '`' && c != '~' {
        return None;
    }
    let run = line[spaces..].iter().take_while(|x| **x == c).count();
    (run >= 3).then(|| (line[spaces..spaces + run].to_vec(), spaces + run))
}

/// End of the quoted part of `_TITLE` starting at `s`, then `[ \t]*(?=\r?$)`.
fn title_tail(t: &[char], s: usize) -> Option<usize> {
    let n = t.len();
    let close = match t.get(s)? {
        '"' => '"',
        '\'' => '\'',
        '(' => ')',
        _ => return None,
    };
    let mut j = s + 1;
    loop {
        match *t.get(j)? {
            '\\' if t.get(j + 1).is_some_and(|c| *c != '\n') => j += 2,
            '\\' => return None,
            c if c == close => break,
            _ => j += 1,
        }
    }
    j += 1;
    while j < n && is_blank(t[j]) {
        j += 1;
    }
    let k = if t.get(j) == Some(&'\r') { j + 1 } else { j };
    (k == n || t[k] == '\n').then_some(j)
}

/// `_TITLE.match(t, p)` (MULTILINE): the match end.
fn title_at(t: &[char], p: usize) -> Option<usize> {
    let n = t.len();
    let mut j = p;
    while j < n && is_blank(t[j]) {
        j += 1;
    }
    let mut k = j;
    if k < n && t[k] == '\r' {
        k += 1;
    }
    if k < n && t[k] == '\n' {
        k += 1;
        while k < n && is_blank(t[k]) {
            k += 1;
        }
        if let Some(e) = title_tail(t, k) {
            return Some(e);
        }
    }
    if j > p { title_tail(t, j) } else { None }
}

/// `str.splitlines(keepends=True)` as `(start, end)` character offsets.
fn line_spans(t: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        i += 1;
        if matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            if c == '\r' && t.get(i) == Some(&'\n') {
                i += 1;
            }
            out.push((start, i));
            start = i;
        }
    }
    if start < t.len() {
        out.push((start, t.len()));
    }
    out
}

fn collect(t: &[char]) -> String {
    t.iter().collect()
}

/// `split_local_destination(destination)`: split off the fragment before
/// decoding percent escapes in the path.
pub fn split_local_destination(destination: &str) -> (String, String) {
    match destination.split_once('#') {
        Some((path, fragment)) => (unquote(path), format!("#{fragment}")),
        None => (unquote(destination), String::new()),
    }
}

/// `encode_local_path(path)`: escape URI delimiters, leaving Markdown escapes
/// to the destination renderer.
pub fn encode_local_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            '%' => out.push_str("%25"),
            '#' => out.push_str("%23"),
            '?' => out.push_str("%3F"),
            c => out.push(c),
        }
    }
    out
}

/// `decode_reference_destination(destination)`.
pub fn decode_reference_destination(destination: &str) -> String {
    if destination.starts_with('<') {
        let chars: Vec<char> = destination.chars().collect();
        let inner = if chars.len() >= 2 {
            collect(&chars[1..chars.len() - 1])
        } else {
            String::new()
        };
        return decode_markdown(&inner);
    }
    decode_markdown(destination)
}

/// Length of an `&...;` reference of `_ESCAPE_OR_REFERENCE` at `t[i] == '&'`.
fn char_reference(t: &[char], i: usize) -> Option<usize> {
    let mut j = i + 1;
    if t.get(j) == Some(&'#') {
        j += 1;
        let hex = matches!(t.get(j), Some('x' | 'X'));
        if hex {
            let n = t[j + 1..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
            if n > 0 && t.get(j + 1 + n) == Some(&';') {
                return Some(j + 2 + n - i);
            }
            return None;
        }
        let n = t[j..].iter().take_while(|c| c.is_ascii_digit()).count();
        return (n > 0 && t.get(j + n) == Some(&';')).then_some(j + n + 1 - i);
    }
    if !t.get(j).is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let n = t[j + 1..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
    (n > 0 && t.get(j + 1 + n) == Some(&';')).then_some(j + 2 + n - i)
}

/// `_decode_markdown(text)`: backslash escapes and character references.
fn decode_markdown(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < t.len() {
        if punct_escape(&t, i, t.len()) {
            out.push(t[i + 1]);
            i += 2;
            continue;
        }
        if t[i] == '&'
            && let Some(n) = char_reference(&t, i)
        {
            out.push_str(&pyhtml::unescape(&collect(&t[i..i + n])));
            i += n;
            continue;
        }
        out.push(t[i]);
        i += 1;
    }
    out
}

/// `encode_reference_destination(destination, angled=...)`.
pub fn encode_reference_destination(destination: &str, angled: bool) -> String {
    let angled = angled || destination.chars().any(isspace);
    let escape = if angled { "\\<>`&" } else { "\\<>`&()" };
    let mut encoded = String::with_capacity(destination.len());
    for c in destination.chars() {
        if escape.contains(c) {
            encoded.push('\\');
        }
        encoded.push(c);
    }
    if angled { format!("<{encoded}>") } else { encoded }
}

struct Opener {
    start: usize,
    image: bool,
    active: bool,
}

/// `_normalize_label(label)`.
fn normalize_label(label: &[char]) -> String {
    let folded = casefold(&decode_markdown(&collect(label)));
    folded
        .split(isspace)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `_label_length(label)`: CRLF counts as one character.
fn label_length(label: &[char]) -> usize {
    label.len() - label.windows(2).filter(|w| w[0] == '\r' && w[1] == '\n').count()
}

/// `_resolved_reference_end(text, start, after, labels)`.
fn resolved_reference_end(t: &[char], start: usize, after: usize, labels: &HashSet<String>) -> Option<usize> {
    let mut explicit = reference_label(t, after, t.len());
    if let Some((end, ls, le)) = explicit
        && (label_length(&t[ls..le]) > MAX_LABEL_LENGTH || blank_line_search(t, after, end))
    {
        explicit = None;
    }
    let label = match explicit {
        Some((_, ls, le)) if le > ls => &t[ls..le],
        _ => {
            // Shortcuts and collapsed references use the link text as a label.
            let (end, ls, le) = reference_label(t, start, after)?;
            if end != after || label_length(&t[ls..le]) > MAX_LABEL_LENGTH {
                return None;
            }
            &t[ls..le]
        }
    };
    if !labels.contains(&normalize_label(label)) {
        return None;
    }
    Some(explicit.map_or(after, |(end, _, _)| end))
}

enum Token {
    Escape,
    Open(bool),
    Close,
    Blank,
}

/// `_LABEL_TOKEN.search(t, from)`: `(start, end, token)`.
fn label_token(t: &[char], from: usize) -> Option<(usize, usize, Token)> {
    let n = t.len();
    for i in from..n {
        if punct_escape(t, i, n) {
            return Some((i, i + 2, Token::Escape));
        }
        if t[i] == '!' && t.get(i + 1) == Some(&'[') {
            return Some((i, i + 2, Token::Open(true)));
        }
        if t[i] == '[' {
            return Some((i, i + 1, Token::Open(false)));
        }
        if t[i] == ']' {
            return Some((i, i + 1, Token::Close));
        }
        if let Some(end) = blank_line_at(t, i, n) {
            return Some((i, end, Token::Blank));
        }
    }
    None
}

/// Inline-link destination spans `(start, end, destination)`, including
/// balanced parentheses.
pub fn inline_destinations(text: &str) -> Vec<(usize, usize, String)> {
    let t: Vec<char> = text.chars().collect();
    let blocks = reference_definitions(&t);
    let mut labels: HashSet<String> = blocks
        .iter()
        .filter(|b| label_length(&b.4) <= MAX_LABEL_LENGTH)
        .map(|b| normalize_label(&b.4))
        .collect();
    labels.remove("");
    let mut definitions = blocks.iter();
    let mut definition = definitions.next();
    let mut openers: Vec<Opener> = Vec::new();
    let mut search_from = 0;
    let mut out = Vec::new();
    while let Some((tok_start, tok_end, token)) = label_token(&t, search_from) {
        search_from = tok_end;
        while definition.is_some_and(|d| d.1 <= tok_start) {
            definition = definitions.next();
        }
        if let Some(d) = definition
            && d.0 <= tok_start
        {
            openers.clear();
            search_from = d.1;
            continue;
        }
        match token {
            Token::Escape => continue,
            Token::Open(image) => {
                openers.push(Opener {
                    start: tok_end - 1,
                    image,
                    active: true,
                });
                continue;
            }
            Token::Blank => {
                openers.clear();
                continue;
            }
            Token::Close => {}
        }
        let Some(opener) = openers.pop() else {
            continue;
        };
        if !opener.active {
            continue;
        }
        let inline = inline_destination(&t, search_from);
        let after = match inline {
            Some((_, _, after)) => Some(after),
            None if !labels.is_empty() => resolved_reference_end(&t, opener.start, search_from, &labels),
            None => None,
        };
        let Some(after) = after else {
            continue;
        };
        search_from = after;
        if !opener.image {
            for enclosing in openers.iter_mut().rev() {
                if !enclosing.image {
                    if !enclosing.active {
                        break;
                    }
                    enclosing.active = false;
                }
            }
        }
        if let Some((start, end, _)) = inline {
            out.push((start, end, collect(&t[start..end])));
        }
    }
    out
}

/// `_skip_inline_space(text, start)`.
fn skip_inline_space(t: &[char], start: usize) -> Option<usize> {
    let end = inline_space(t, start);
    if end < t.len() && (t[end] == '\r' || t[end] == '\n') {
        None
    } else {
        Some(end)
    }
}

/// `_inline_destination(text, after)`: `(start, end, close + 1)`.
fn inline_destination(t: &[char], after: usize) -> Option<(usize, usize, usize)> {
    let n = t.len();
    if t.get(after) != Some(&'(') {
        return None;
    }
    let start = skip_inline_space(t, after + 1)?;
    let mut end = start;
    if end < n && t[end] == '<' {
        end += 1;
        while end < n && !matches!(t[end], '>' | '\r' | '\n') {
            end += if punct_escape(t, end, n) { 2 } else { 1 };
        }
        if end >= n || t[end] != '>' {
            return None;
        }
        end += 1;
    } else {
        let mut depth = 0usize;
        while end < n && !matches!(t[end], ' ' | '\t' | '\r' | '\n') {
            let c = t[end];
            if punct_escape(t, end, n) {
                end += 2;
                continue;
            }
            if c == '<' {
                break;
            }
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            end += 1;
        }
        if depth != 0 {
            return None;
        }
    }
    let mut close = skip_inline_space(t, end)?;
    if close < n && t[close] != ')' {
        let delimiter = t[close];
        if !matches!(delimiter, '"' | '\'' | '(') {
            return None;
        }
        let title_close = if delimiter == '(' { ')' } else { delimiter };
        close += 1;
        let title_start = close;
        let mut depth = usize::from(delimiter == '(');
        while close < n {
            if t[close] == '\\' && close + 1 < n {
                close += 2;
                continue;
            }
            if delimiter == '(' && t[close] == '(' {
                depth += 1;
            } else if t[close] == title_close {
                if delimiter != '(' || depth == 1 {
                    break;
                }
                depth -= 1;
            }
            close += 1;
        }
        if close >= n || blank_line_search(t, title_start, close) {
            return None;
        }
        close = skip_inline_space(t, close + 1)?;
    }
    if close >= n || t[close] != ')' {
        return None;
    }
    Some((start, end, close + 1))
}

/// Destination spans `(start, end, destination)` for reference definitions
/// outside fenced code.
pub fn reference_destinations(text: &str) -> Vec<(usize, usize, String)> {
    let t: Vec<char> = text.chars().collect();
    reference_definitions(&t)
        .into_iter()
        .map(|(_, _, start, end, _)| (start, end, collect(&t[start..end])))
        .collect()
}

/// `_definition_label(text, line, offset)`: `(label, after_colon)`.
fn definition_label(t: &[char], line: &[char], offset: usize) -> Option<(Vec<char>, usize)> {
    // Preserve legacy single-line destinations even for labels too long to resolve.
    if let Some((ls, le, end)) = definition_match(line) {
        return Some((line[ls..le].to_vec(), offset + end));
    }
    let start = offset + definition_start(line)?;
    let (end, ls, le) = reference_label(t, start, start + 2 * MAX_LABEL_LENGTH + 2)?;
    let label = &t[ls..le];
    if end > offset + line.len()
        && !strip(&collect(label)).is_empty()
        && label_length(label) <= MAX_LABEL_LENGTH
        && t.get(end) == Some(&':')
        && !blank_line_search(t, start, end)
    {
        return Some((label.to_vec(), end + 1));
    }
    None
}

type Definition = (usize, usize, usize, usize, Vec<char>);

/// `_reference_definitions(text)`: definition block and destination bounds,
/// and the raw label.
fn reference_definitions(t: &[char]) -> Vec<Definition> {
    let mut out = Vec::new();
    let lines = line_spans(t);
    let line = |i: usize| &t[lines[i].0..lines[i].1];
    let mut offset = 0usize;
    let mut fence: Option<Vec<char>> = None;
    let mut index = 0usize;
    while index < lines.len() {
        let current = line(index);
        let mut block_end = offset + current.len();
        let marker = fence_match(current);
        if let Some((run, mend)) = &marker {
            match &fence {
                None => fence = Some(run.clone()),
                Some(f) => {
                    if run[0] == f[0] && run.len() >= f.len() && strip(&collect(&current[*mend..])).is_empty() {
                        fence = None;
                    }
                }
            }
        }
        let mut definition = if fence.is_none() && marker.is_none() {
            definition_label(t, current, offset)
        } else {
            None
        };
        let mut destination_index = index;
        let mut destination_offset = offset;
        while definition
            .as_ref()
            .is_some_and(|d| d.1 > destination_offset + line(destination_index).len())
        {
            destination_offset += line(destination_index).len();
            destination_index += 1;
            if fence_match(line(destination_index)).is_some() {
                definition = None;
            }
        }
        if let Some((label, after_colon)) = definition {
            let mut destination_line = line(destination_index);
            let mut start = after_colon - destination_offset;
            if strip(&collect(&destination_line[start..])).is_empty() && destination_index + 1 < lines.len() {
                let following = line(destination_index + 1);
                if fence_match(following).is_none() {
                    destination_offset += destination_line.len();
                    destination_line = following;
                    start = 0;
                }
            }
            let dl = destination_line;
            let n = dl.len();
            while start < n && is_blank(dl[start]) {
                start += 1;
            }
            let mut end = start;
            if start < n && dl[start] == '<' {
                end += 1;
                while end < n && dl[end] != '>' && dl[end] != '\n' {
                    if punct_escape(dl, end, n) {
                        end += 1;
                    }
                    end += 1;
                }
                if end >= n || dl[end] != '>' {
                    end = start;
                } else {
                    end += 1;
                }
            } else {
                let mut depth: i64 = 0;
                while end < n && !isspace(dl[end]) {
                    let c = dl[end];
                    if punct_escape(dl, end, n) {
                        end += 2;
                        continue;
                    }
                    if c == '<' || c == '>' {
                        break;
                    }
                    if c == '(' {
                        depth += 1;
                    } else if c == ')' {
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
            if end > start {
                let mut title = title_at(t, destination_offset + end);
                if title.is_some_and(|e| blank_line_search(t, destination_offset + end, e)) {
                    title = None;
                }
                if title.is_some() || strip(&collect(&dl[end.min(n)..])).is_empty() {
                    block_end = (destination_offset + n).max(title.unwrap_or(0));
                    out.push((
                        offset,
                        block_end,
                        destination_offset + start,
                        destination_offset + end,
                        label,
                    ));
                }
            }
        }
        while offset < block_end {
            offset += line(index).len();
            index += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values computed with scripts/atlas_cli/core/markdown_links.py.
    #[test]
    fn destinations_match_python() {
        type Spans = Vec<(usize, usize, String)>;
        let cases: Vec<(&str, Spans, Spans)> = vec![
            (
                "[a](b.md) ![i](c d.md) [e](<f g.md> \"t\") [h]( i.md\n 'u' )",
                vec![],
                vec![
                    (4, 8, "b.md".to_string()),
                    (27, 35, "<f g.md>".to_string()),
                    (46, 50, "i.md".to_string()),
                ],
            ),
            (
                "[a](b(c)d.md) [x](y(z.md) [k](\\(p\\).md)",
                vec![],
                vec![(4, 12, "b(c)d.md".to_string()), (30, 38, "\\(p\\).md".to_string())],
            ),
            (
                "[ref]\n\n[ref]: <x y.md> \"t\"\n",
                vec![(14, 22, "<x y.md>".to_string())],
                vec![],
            ),
            (
                "[Ref Label][ref label]\n[REF LABEL]:\n  dest.md\n  'title'\n",
                vec![(38, 45, "dest.md".to_string())],
                vec![],
            ),
            (
                "[multi\nline]: target.md\n[multi line]",
                vec![(14, 23, "target.md".to_string())],
                vec![],
            ),
            (
                "```\n[a]: in-fence.md\n```\n[b]: out.md\n",
                vec![(30, 36, "out.md".to_string())],
                vec![],
            ),
            ("[a [b](c.md)](d.md)", vec![], vec![(7, 11, "c.md".to_string())]),
            (
                "![a [b](c.md)](d.md)",
                vec![],
                vec![(8, 12, "c.md".to_string()), (15, 19, "d.md".to_string())],
            ),
            ("[a]: x.md 'unterminated\n\n[a]", vec![], vec![]),
            ("[a](b.md\n\n)", vec![], vec![]),
            (
                "[a]:\r\n  crlf.md\r\n[a]\r\n",
                vec![(8, 15, "crlf.md".to_string())],
                vec![],
            ),
            ("[a]: <b\\>c.md>\n[a]", vec![(5, 14, "<b\\>c.md>".to_string())], vec![]),
        ];
        for (text, refs, inline) in cases {
            assert_eq!(reference_destinations(text), refs, "reference_destinations({text:?})");
            assert_eq!(inline_destinations(text), inline, "inline_destinations({text:?})");
        }
    }

    #[test]
    fn long_labels_match_python() {
        let label = "x".repeat(999);
        let text = format!("[{label}]: long.md\n[{label}]");
        assert_eq!(reference_destinations(&text), vec![(1003, 1010, "long.md".to_string())]);
        let long = format!("[{label}x]: toolong.md\n[{label}x](a.md)");
        assert_eq!(inline_destinations(&long), vec![(2018, 2022, "a.md".to_string())]);
        let wrapped = format!("[\n{}\n]:\nz.md\n", "y".repeat(1500));
        assert_eq!(reference_destinations(&wrapped), vec![]);
    }

    #[test]
    fn helpers_match_python() {
        assert_eq!(
            decode_reference_destination("<a\\>b&amp;c&#x2F;d&notit;>"),
            "a>b&c/d\u{ac}it;"
        );
        assert_eq!(decode_reference_destination("a\\(b\\)&bogus;"), "a(b)&bogus;");
        assert_eq!(decode_reference_destination("<>"), "");
        assert_eq!(decode_reference_destination("<"), "");
        assert_eq!(encode_reference_destination("a b.md", false), "<a b.md>");
        assert_eq!(encode_reference_destination("a(b)<c>.md", false), "a\\(b\\)\\<c\\>.md");
        assert_eq!(
            encode_reference_destination("x&y`z\\\\.md", true),
            "<x\\&y\\`z\\\\\\\\.md>"
        );
        assert_eq!(
            split_local_destination("a%20b.md#frag%20x"),
            ("a b.md".to_string(), "#frag%20x".to_string())
        );
        assert_eq!(
            split_local_destination("%E2%82%AC%C3.md"),
            ("\u{20ac}\u{fffd}.md".to_string(), "".to_string())
        );
        assert_eq!(
            split_local_destination("plain.md"),
            ("plain.md".to_string(), "".to_string())
        );
        assert_eq!(encode_local_path("a%b#c?d.md"), "a%25b%23c%3Fd.md");
        assert_eq!(
            normalize_label(&"  Stra\\u00dfe\n &AMP;  Ref ".chars().collect::<Vec<_>>()),
            "stra\\u00dfe & ref"
        );
        assert_eq!(normalize_label(&"STRASSE".chars().collect::<Vec<_>>()), "strasse");
    }
}
