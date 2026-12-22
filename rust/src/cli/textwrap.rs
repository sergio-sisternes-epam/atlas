//! A small port of the parts of Python's `textwrap` / click's `wrap_text`
//! that the help formatter needs, so `atlas-rs --help` wraps like
//! `atlas --help` (greedy fill, break after word-internal hyphens).

fn is_letter(c: char) -> bool {
    c.is_alphabetic()
}

/// Split one whitespace-free word into chunks the way textwrap's
/// `wordsep_re` does when `break_on_hyphens=True`: a hyphen preceded by two
/// letters (or `letter-letter-`) and followed by `letter -? letter` ends a
/// chunk.
fn split_hyphens(word: &str) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '-' && i >= 2 {
            let before_ok = (is_letter(chars[i - 1]) && is_letter(chars[i - 2]))
                || (i >= 3 && is_letter(chars[i - 1]) && chars[i - 2] == '-' && is_letter(chars[i - 3]));
            let after_ok = match (chars.get(i + 1), chars.get(i + 2), chars.get(i + 3)) {
                (Some(a), Some('-'), Some(b)) => is_letter(*a) && is_letter(*b),
                (Some(a), Some(b), _) => is_letter(*a) && is_letter(*b),
                _ => false,
            };
            if before_ok && after_ok {
                out.push(chars[start..=i].iter().collect());
                start = i + 1;
            }
        }
        i += 1;
    }
    if start < chars.len() {
        out.push(chars[start..].iter().collect());
    }
    out
}

/// Chunks: words (possibly hyphen-split) and single-space separators.
fn chunks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_ws = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !in_ws && !cur.is_empty() {
                out.extend(split_hyphens(&cur));
                cur.clear();
            }
            in_ws = true;
            cur.push(c);
        } else {
            if in_ws {
                out.push(cur.clone());
                cur.clear();
            }
            in_ws = false;
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        if in_ws {
            out.push(cur);
        } else {
            out.extend(split_hyphens(&cur));
        }
    }
    out
}

fn clen(s: &str) -> usize {
    s.chars().count()
}

/// `textwrap.TextWrapper(width, initial_indent, subsequent_indent,
/// replace_whitespace=False).fill(text)`
pub fn fill(text: &str, width: usize, initial: &str, subsequent: &str) -> String {
    let mut ch = chunks(text);
    ch.reverse();
    let mut lines: Vec<String> = Vec::new();
    while !ch.is_empty() {
        let indent = if lines.is_empty() { initial } else { subsequent };
        let w = width.saturating_sub(clen(indent));
        let mut cur: Vec<String> = Vec::new();
        let mut cur_len = 0usize;
        if !lines.is_empty() && ch.last().map(|c| c.trim().is_empty()).unwrap_or(false) {
            ch.pop();
        }
        while let Some(c) = ch.last() {
            let l = clen(c);
            if cur_len + l <= w {
                cur_len += l;
                cur.push(ch.pop().unwrap());
            } else {
                break;
            }
        }
        if let Some(c) = ch.last()
            && clen(c) > w
        {
            // break_long_words
            let space_left = if w < 1 { 1 } else { w - cur_len };
            if cur.is_empty() || space_left > 0 {
                let c = ch.pop().unwrap();
                let cs: Vec<char> = c.chars().collect();
                let take = space_left.min(cs.len());
                cur.push(cs[..take].iter().collect());
                ch.push(cs[take..].iter().collect());
            }
        }
        while cur.last().map(|c| c.trim().is_empty()).unwrap_or(false) {
            cur.pop();
        }
        if !cur.is_empty() {
            lines.push(format!("{}{}", indent, cur.concat()));
        }
    }
    lines.join("\n")
}

/// click's `wrap_text(..., preserve_paragraphs=True)`.
pub fn wrap_paragraphs(text: &str, width: usize, initial: &str, subsequent: &str) -> String {
    let mut paras: Vec<(usize, bool, String)> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut indent: Option<usize> = None;
    let flush = |buf: &mut Vec<String>, indent: Option<usize>, paras: &mut Vec<(usize, bool, String)>| {
        if buf.is_empty() {
            return;
        }
        if buf[0].trim() == "\u{8}" {
            paras.push((indent.unwrap_or(0), true, buf[1..].join("\n")));
        } else {
            paras.push((indent.unwrap_or(0), false, buf.join(" ")));
        }
        buf.clear();
    };
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut buf, indent, &mut paras);
            indent = None;
        } else {
            let mut l = line.to_string();
            if indent.is_none() {
                let orig = clen(&l);
                l = l.trim_start().to_string();
                indent = Some(orig - clen(&l));
            }
            buf.push(l);
        }
    }
    flush(&mut buf, indent, &mut paras);
    let mut rv = Vec::new();
    for (ind, raw, t) in paras {
        let extra = " ".repeat(ind);
        let i1 = format!("{initial}{extra}");
        let i2 = format!("{subsequent}{extra}");
        if raw {
            rv.push(t.lines().map(|l| format!("{i2}{l}")).collect::<Vec<_>>().join("\n"));
        } else {
            rv.push(fill(&t, width, &i1, &i2));
        }
    }
    rv.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyphen_breaks_follow_textwrap() {
        assert_eq!(split_hyphens("memory-migrate"), vec!["memory-", "migrate"]);
        assert_eq!(split_hyphens("0.13.0-beta.3"), vec!["0.13.0-beta.3"]);
        assert_eq!(split_hyphens("'contract-file'"), vec!["'contract-", "file'"]);
    }

    #[test]
    fn fill_wraps_greedily() {
        let t = fill("aaa bbb ccc ddd", 8, "", "  ");
        assert_eq!(t, "aaa bbb\n  ccc\n  ddd");
    }
}
