//! Port of `scripts/atlas_cli/core/claimtext.py`: deterministic claim-text
//! normalisation and navigation-line detection for exact gist claims.
//!
//! Index arithmetic runs over `char`s, like Python string indexing. Python's
//! `\s` (and `str.isspace`) also covers U+001C..U+001F, so patterns spell it
//! out as `[\s\x1c-\x1f]`.

use crate::core::markdown_links::splitlines_keepends;
use crate::core::pyval::{isspace, strip};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap()
}

static WIKILINK: LazyLock<Regex> = LazyLock::new(|| re(r"!\[\[([^\]]+)\]\]|\[\[([^\]]+)\]\]"));
static WIKILINK_SPAN: LazyLock<Regex> = LazyLock::new(|| re(r"!?\[\[[^\]]+\]\]"));
static BOLD_PAIR: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(r"(?s)(?<![A-Za-z0-9])\*\*(?=[^\s\x1c-\x1f])(.+?)(?<=[^\s\x1c-\x1f])\*\*(?![A-Za-z0-9])")
        .unwrap()
});
static DOUBLE_UNDERSCORE_PAIR: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new(r"(?s)(?<![A-Za-z0-9])__(?=[^\s\x1c-\x1f])(.+?)(?<=[^\s\x1c-\x1f])__(?![A-Za-z0-9])")
        .unwrap()
});
static BLOCKQUOTE_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"\A[ \t]*>+[ \t]?"));
static FENCE_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"\A {0,3}(`+|~+)[ \t]*\n?\z"));
static FENCE_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"\A {0,3}(`{3,}|~{3,})(.*)\n?\z"));
static NEWLINES: LazyLock<Regex> = LazyLock::new(|| re(r"\r\n|\r|\n"));
static WS_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[\s\x1c-\x1f]+"));
static LINK_ONLY_SEPARATORS: LazyLock<Regex> =
    LazyLock::new(|| re(r"\A[\s\x1c-\x1f·•|_\-*→←«»><\x{203a}\x{00bb}/]*\n?\z"));
static BREADCRUMB_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| re(r"\A[ \t]*[>\x{203a}\x{00bb}/][ \t]*\n?\z"));
static BREADCRUMB_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"\A([>\x{203a}\x{00bb}/])[ \t]*(.+)\n?\z"));
static PUNCT: LazyLock<Regex> = LazyLock::new(|| re(r"[.!?;:,]"));
static LABEL_TRIM: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\A[\s\x1c-\x1f«»←→]+|[\s\x1c-\x1f«»←→]+\n?\z"));
static QUOTE_PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"\A[\s\x1c-\x1f]*(?:>[\s\x1c-\x1f]*)+"));
static LIST_RE: LazyLock<Regex> = LazyLock::new(|| re(r"\A[\s\x1c-\x1f]*(?:[-*+]|\d+[.)])[\s\x1c-\x1f]+"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"\A {0,3}#{1,6}(?:[\s\x1c-\x1f]|\n?\z)"));

const NAV_LABELS: [&str; 13] = [
    "back",
    "back to index",
    "back to top",
    "next",
    "previous",
    "prev",
    "up",
    "home",
    "index",
    "top",
    "contents",
    "table of contents",
    "toc",
];

fn cs(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn st(c: &[char]) -> String {
    c.iter().collect()
}

fn char_off(s: &str, byte: usize) -> usize {
    s[..byte].chars().count()
}

fn find_closing_bracket(t: &[char], start: usize) -> Option<usize> {
    let mut depth = 1;
    let mut i = start + 1;
    while i < t.len() {
        if t[i] == '\\' {
            i += 2;
            continue;
        }
        if t[i] == '[' {
            depth += 1;
        } else if t[i] == ']' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Find the closing parenthesis of a CommonMark inline link.
fn find_inline_destination_close(t: &[char], start: usize) -> Option<usize> {
    let n = t.len();
    let mut i = start + 1;
    while i < n && isspace(t[i]) {
        i += 1;
    }
    if i < n && t[i] == '<' {
        i += 1;
        loop {
            if i >= n {
                return None;
            }
            if t[i] == '\\' {
                i += 2;
                continue;
            }
            if t[i] == '>' {
                i += 1;
                break;
            }
            if t[i] == '\r' || t[i] == '\n' {
                return None;
            }
            i += 1;
        }
    } else {
        let mut depth = 0;
        while i < n {
            let c = t[i];
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            } else if isspace(c) && depth == 0 {
                break;
            }
            i += 1;
        }
    }
    while i < n && isspace(t[i]) {
        i += 1;
    }
    if i >= n {
        return None;
    }
    if t[i] == ')' {
        return Some(i);
    }
    if !matches!(t[i], '"' | '\'' | '(') {
        return None;
    }
    let quote = t[i];
    let close_quote = if quote == '(' { ')' } else { quote };
    i += 1;
    loop {
        if i >= n {
            return None;
        }
        let c = t[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == close_quote {
            i += 1;
            break;
        }
        i += 1;
    }
    while i < n && isspace(t[i]) {
        i += 1;
    }
    (i < n && t[i] == ')').then_some(i)
}

/// `(label_start, close, end)` of an inline link starting at `index`, if any.
fn link_at(t: &[char], index: usize) -> Option<(usize, usize, usize)> {
    let label_start = if t[index] == '[' {
        index
    } else if t[index] == '!' && index + 1 < t.len() && t[index + 1] == '[' {
        index + 1
    } else {
        return None;
    };
    let close = find_closing_bracket(t, label_start)?;
    if close + 1 >= t.len() || t[close + 1] != '(' {
        return None;
    }
    let end = find_inline_destination_close(t, close + 1)?;
    Some((label_start, close, end))
}

fn replace_inline_links(t: &[char]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < t.len() {
        match link_at(t, index) {
            Some((label_start, close, end)) => {
                out.push_str(&replace_inline_links(&t[label_start + 1..close]));
                index = end + 1;
            }
            None => {
                out.push(t[index]);
                index += 1;
            }
        }
    }
    out
}

fn strip_inline_links(t: &[char]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < t.len() {
        match link_at(t, index) {
            Some((_, _, end)) => index = end + 1,
            None => {
                out.push(t[index]);
                index += 1;
            }
        }
    }
    out
}

fn inline_link_labels(t: &[char]) -> Vec<String> {
    let mut labels = Vec::new();
    let mut index = 0;
    while index < t.len() {
        match link_at(t, index) {
            Some((label_start, close, end)) => {
                let label = &t[label_start + 1..close];
                let nested = inline_link_labels(label);
                if nested.is_empty() {
                    labels.push(strip(&replace_inline_links(label)).to_string());
                } else {
                    labels.extend(nested);
                }
                index = end + 1;
            }
            None => index += 1,
        }
    }
    labels
}

fn inline_link_spans(t: &[char]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut index = 0;
    while index < t.len() {
        match link_at(t, index) {
            Some((_, _, end)) => {
                spans.push((index, end + 1));
                index = end + 1;
            }
            None => index += 1,
        }
    }
    spans
}

fn find_char(t: &[char], c: char, from: usize) -> Option<usize> {
    (from..t.len()).find(|&i| t[i] == c)
}

/// Protect CommonMark code spans, including runs of differing lengths.
fn protect_inline_code(text: &str, placeholders: &mut Vec<(String, String)>) -> String {
    let t = cs(text);
    let mut out = String::new();
    let mut index = 0;
    while index < t.len() {
        if t[index] != '`' {
            out.push(t[index]);
            index += 1;
            continue;
        }
        let mut opening_end = index;
        while opening_end < t.len() && t[opening_end] == '`' {
            opening_end += 1;
        }
        let opening = st(&t[index..opening_end]);
        let opening_length = opening_end - index;
        let mut search = opening_end;
        let mut closing: Option<(usize, usize)> = None;
        while search < t.len() {
            let Some(next_tick) = find_char(&t, '`', search) else {
                break;
            };
            let mut run_end = next_tick;
            while run_end < t.len() && t[run_end] == '`' {
                run_end += 1;
            }
            if run_end - next_tick == opening_length {
                closing = Some((next_tick, run_end));
                break;
            }
            search = run_end;
        }
        let Some((next_tick, closing_end)) = closing else {
            out.push_str(&opening);
            index = opening_end;
            continue;
        };
        let mut pi = placeholders.len();
        let mut placeholder = format!("\u{e000}{pi}\u{e001}");
        while text.contains(&placeholder) || placeholders.iter().any(|(k, _)| *k == placeholder) {
            pi += 1;
            placeholder = format!("\u{e000}{pi}\u{e001}");
        }
        let content = NEWLINES.replace_all(&st(&t[opening_end..next_tick]), " ").into_owned();
        placeholders.push((
            placeholder.clone(),
            format!("{opening}{content}{}", st(&t[next_tick..closing_end])),
        ));
        out.push_str(&placeholder);
        index = closing_end;
    }
    out
}

/// Strip blockquote prefixes outside fenced blocks and inline code spans.
fn strip_blockquote_prefixes(text: &str) -> String {
    let t = cs(text);
    let n = t.len();
    let mut fence_protected = vec![false; n];
    let mut in_fence = false;
    let mut fence_char = '\0';
    let mut fence_length = 0;
    let lines = splitlines_keepends(text);
    let mut offset = 0;
    for lwe in &lines {
        let lwe_len = lwe.chars().count();
        let line = lwe.trim_end_matches(['\r', '\n']);
        let candidate = match BLOCKQUOTE_LINE.find(line) {
            Some(m) => &line[m.end()..],
            None => line,
        };
        if in_fence {
            fence_protected[offset..offset + lwe_len].fill(true);
            if let Some(c) = FENCE_CLOSE.captures(candidate) {
                let run = c.get(1).unwrap().as_str();
                if run.starts_with(fence_char) && run.len() >= fence_length {
                    in_fence = false;
                    fence_char = '\0';
                    fence_length = 0;
                }
            }
        } else if let Some(c) = FENCE_OPEN.captures(candidate) {
            let run = c.get(1).unwrap().as_str();
            fence_char = run.chars().next().unwrap();
            fence_length = run.len();
            in_fence = true;
            fence_protected[offset..offset + lwe_len].fill(true);
        }
        offset += lwe_len;
    }

    let mut inline_protected = fence_protected.clone();
    let mut index = 0;
    while index < n {
        if inline_protected[index] || t[index] != '`' {
            index += 1;
            continue;
        }
        let mut opening_end = index;
        while opening_end < n && t[opening_end] == '`' {
            opening_end += 1;
        }
        let opening_length = opening_end - index;
        let mut search = opening_end;
        let mut closing_end = None;
        while search < n {
            if fence_protected[search] {
                search += 1;
                continue;
            }
            let Some(next_tick) = find_char(&t, '`', search) else {
                break;
            };
            if fence_protected[next_tick] {
                search = next_tick + 1;
                continue;
            }
            let mut run_end = next_tick;
            while run_end < n && t[run_end] == '`' {
                run_end += 1;
            }
            if run_end - next_tick == opening_length {
                closing_end = Some(run_end);
                break;
            }
            search = run_end;
        }
        let Some(closing_end) = closing_end else {
            index = opening_end;
            continue;
        };
        inline_protected[index..closing_end].fill(true);
        index = closing_end;
    }

    let mut out = String::new();
    let mut offset = 0;
    for lwe in &lines {
        let mut line = lwe.trim_end_matches(['\r', '\n']);
        let newline = &lwe[line.len()..];
        let line_len = line.chars().count();
        if !fence_protected[offset..offset + line_len].iter().any(|b| *b)
            && let Some(m) = BLOCKQUOTE_LINE.find(line)
            && !inline_protected[offset + char_off(line, m.start())]
        {
            line = &line[m.end()..];
        }
        out.push_str(line);
        out.push_str(newline);
        offset += lwe.chars().count();
    }
    out
}

/// Deterministic, idempotent plain text for exact gist claims.
pub fn normalise_claim_text(text: &str) -> String {
    let text = strip_blockquote_prefixes(text);
    let mut placeholders = Vec::new();
    let text = protect_inline_code(&text, &mut placeholders);
    let text = replace_inline_links(&cs(&text));
    let text = BOLD_PAIR.replace_all(&text, "$1").into_owned();
    let text = DOUBLE_UNDERSCORE_PAIR.replace_all(&text, "$1").into_owned();
    let text = WS_RUN.replace_all(&text, " ");
    let mut text = strip(&text).to_string();
    for (placeholder, code) in &placeholders {
        text = text.replace(placeholder.as_str(), code);
    }
    text
}

/// Match an exact claim after whitespace and common Markdown normalisation.
pub fn normalised_contains(needle: &str, haystack: &str) -> bool {
    let n = normalise_claim_text(needle);
    !n.is_empty() && normalise_claim_text(haystack).contains(&n)
}

fn link_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = inline_link_spans(&cs(text));
    spans.extend(
        WIKILINK_SPAN
            .find_iter(text)
            .map(|m| (char_off(text, m.start()), char_off(text, m.end()))),
    );
    spans.sort();
    spans
}

/// Conservative navigation test: nav labels or breadcrumb markup only.
pub fn is_navigation_line(line: &str) -> bool {
    let text = QUOTE_PREFIX.replacen(line, 1, "");
    let text = LIST_RE.replacen(&text, 1, "").into_owned();
    let t = cs(&text);

    let mut labels = inline_link_labels(&t);
    for c in WIKILINK.captures_iter(&text) {
        let label = c
            .get(1)
            .filter(|m| !m.as_str().is_empty())
            .or_else(|| c.get(2).filter(|m| !m.as_str().is_empty()))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        labels.push(label);
    }
    if labels.is_empty() {
        return false;
    }

    let remaining = strip_inline_links(&t);
    let remaining = WIKILINK.replace_all(&remaining, "").into_owned();
    let spans = link_spans(&text);
    if spans.len() >= 2 {
        if !strip(&st(&t[..spans[0].0])).is_empty() {
            return false;
        }
        let gaps_ok = spans
            .windows(2)
            .all(|w| BREADCRUMB_SEPARATOR.is_match(&st(&t[w[0].1..w[1].0.max(w[0].1)])));
        if gaps_ok {
            let last_end = spans[spans.len() - 1].1;
            let tail_s = st(&t[last_end.min(t.len())..]);
            let tail = strip(&tail_s);
            if tail.is_empty() {
                return true;
            }
            if let Some(c) = BREADCRUMB_TAIL.captures(tail) {
                let label = strip(c.get(2).unwrap().as_str());
                if label.split(isspace).filter(|s| !s.is_empty()).count() <= 6
                    && !PUNCT.is_match(label)
                    && link_spans(label).is_empty()
                {
                    return true;
                }
            }
            return false;
        }
    }
    if !LINK_ONLY_SEPARATORS.is_match(&remaining) {
        return false;
    }
    for label in labels {
        let trimmed = LABEL_TRIM.replace_all(&label, "");
        let normalised = strip(&trimmed).to_lowercase();
        if !NAV_LABELS.contains(&normalised.as_str()) {
            return false;
        }
    }
    true
}

/// 1-based line numbers belonging to navigation-only blocks.
pub fn navigation_only_lines(body: &str) -> BTreeSet<usize> {
    let lines = crate::util::splitlines(body);
    let mut result = BTreeSet::new();
    let mut index = 0;
    let mut fence_char = '\0';
    let mut fence_length = 0;
    let blank = |s: &str| strip(s).is_empty();
    while index < lines.len() {
        let line = lines[index];
        if fence_char != '\0' {
            if let Some(c) = FENCE_CLOSE.captures(line) {
                let run = c.get(1).unwrap().as_str();
                if run.starts_with(fence_char) && run.len() >= fence_length {
                    fence_char = '\0';
                    fence_length = 0;
                }
            }
            index += 1;
            continue;
        }
        if let Some(c) = FENCE_OPEN.captures(line) {
            let run = c.get(1).unwrap().as_str();
            fence_char = run.chars().next().unwrap();
            fence_length = run.len();
            index += 1;
            continue;
        }
        if blank(line) || HEADING.is_match(line) {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        let block: Vec<String> = if LIST_RE.is_match(line) {
            while end < lines.len() {
                let l = lines[end];
                if blank(l) || HEADING.is_match(l) || LIST_RE.is_match(l) || FENCE_OPEN.is_match(l) {
                    break;
                }
                end += 1;
            }
            lines[index..end]
                .iter()
                .map(|item| strip(&LIST_RE.replacen(item, 1, "")).to_string())
                .collect()
        } else {
            while end < lines.len() {
                let c = lines[end];
                if blank(c)
                    || HEADING.is_match(c)
                    || LIST_RE.is_match(c)
                    || crate::core::pyval::lstrip(c).starts_with('>')
                    || FENCE_OPEN.is_match(c)
                {
                    break;
                }
                end += 1;
            }
            lines[index..end].iter().map(|l| strip(l).to_string()).collect()
        };
        if !block.is_empty() && block.iter().all(|item| is_navigation_line(item)) {
            result.extend(index + 1..=end);
        }
        index = end;
    }
    result
}

/// Drop navigation-only lines outside fenced code blocks.
pub fn evidence_text(body: &str) -> String {
    let nav_lines = navigation_only_lines(body);
    let mut out: Vec<&str> = Vec::new();
    let mut fence_char = '\0';
    let mut fence_length = 0;
    for (i, line) in crate::util::splitlines(body).into_iter().enumerate() {
        let number = i + 1;
        if fence_char != '\0' {
            if let Some(c) = FENCE_CLOSE.captures(line) {
                let run = c.get(1).unwrap().as_str();
                if run.starts_with(fence_char) && run.len() >= fence_length {
                    fence_char = '\0';
                    fence_length = 0;
                }
            }
            out.push(line);
            continue;
        }
        if let Some(c) = FENCE_OPEN.captures(line) {
            let run = c.get(1).unwrap().as_str();
            fence_char = run.chars().next().unwrap();
            fence_length = run.len();
            out.push(line);
            continue;
        }
        if !nav_lines.contains(&number) {
            out.push(line);
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_claims_and_navigation() {
        let cases = [
            "> **Bold** claim with [a [nested](x) link](http://e.com \"t\") and `co  de`\n> next __line__",
            "```\n> keep\n```\n> strip `a\n> b` x**y**z",
            "![img](<a b.png>) [[wiki]] __x__ ** y**",
        ];
        let expected = [
            "Bold claim with a nested link and `co  de` next line",
            "``` > keep ``` strip `a > b` x**y**z",
            "img [[wiki]] x ** y**",
        ];
        for (c, e) in cases.iter().zip(expected) {
            assert_eq!(normalise_claim_text(c), e, "{c:?}");
        }
        assert!(normalised_contains("bold  claim", "> **bold** claim here"));
        assert!(is_navigation_line("[Home](/) > [Docs](d.md) > Page"));
        assert!(is_navigation_line("« [Back to index](index.md)"));
        assert!(!is_navigation_line("[Docs](d.md) explains things."));
        let body = "Intro\n\n- [Next](n.md)\n- [Previous](p.md)\n\n```\n[Next](x)\n```\n[Home](/) / [A](a)";
        assert_eq!(navigation_only_lines(body), BTreeSet::from([3, 4, 9]));
        assert_eq!(evidence_text(body), "Intro\n\n\n```\n[Next](x)\n```");
    }
}
