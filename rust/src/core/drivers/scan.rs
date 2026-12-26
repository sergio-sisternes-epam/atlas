//! Port of `scripts/atlas_cli/core/drivers/scan.py`: substring scan coarse/rank driver.

use crate::core::projection::ProjectedPage;
use crate::core::pyval;
use serde_json::{Value, json};
use unicode_general_category::{GeneralCategory as Gc, get_general_category};

/// Python `str` regex `\w` (`str.isalnum()` or `_`).
pub fn is_word_char(ch: char) -> bool {
    if ch == '_' {
        return true;
    }
    matches!(
        get_general_category(ch),
        Gc::UppercaseLetter
            | Gc::LowercaseLetter
            | Gc::TitlecaseLetter
            | Gc::ModifierLetter
            | Gc::OtherLetter
            | Gc::DecimalNumber
            | Gc::LetterNumber
            | Gc::OtherNumber
    )
}

/// `re.split(r"[^\w]+", q.lower())`, keeping tokens longer than one character.
pub fn tokenise(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split(|c: char| !is_word_char(c))
        .filter(|t| t.chars().count() > 1)
        .map(str::to_string)
        .collect()
}

/// Python `str.count(sub)` (non-overlapping).
fn count(hay: &str, needle: &str) -> usize {
    hay.matches(needle).count()
}

pub fn score_page(page: &ProjectedPage, tokens: &[String]) -> (f64, Vec<String>) {
    if page.role == "log" {
        return (0.0, Vec::new());
    }
    let title = page.title.to_lowercase();
    let desc = page.description.to_lowercase();
    let body = page.body.to_lowercase();
    let blob = format!("{title}\n{desc}\n{body}");
    let mut score = 0.0;
    let mut hits = Vec::new();
    for t in tokens {
        let c = count(&blob, t);
        if c == 0 {
            continue;
        }
        hits.push(t.clone());
        score += c as f64;
        if title.contains(t.as_str()) {
            score += 5.0;
        }
        if desc.contains(t.as_str()) {
            score += 2.0;
        }
    }
    (score, hits)
}

/// `body[:160].replace("\n", " ").strip()`.
pub fn snippet(body: &str) -> String {
    let head: String = body.chars().take(160).collect();
    pyval::strip(&head.replace('\n', " ")).to_string()
}

pub fn search(pages: &[ProjectedPage], query: &str, limit: i64) -> Vec<Value> {
    let tokens = tokenise(query);
    let mut hits: Vec<(f64, Value)> = Vec::new();
    if tokens.is_empty() {
        return Vec::new();
    }
    for page in pages {
        if page.role == "log" {
            continue;
        }
        let (score, terms) = score_page(page, &tokens);
        if score <= 0.0 {
            continue;
        }
        hits.push((
            score,
            json!({
                "path": page.path,
                "score": score,
                "title": page.title,
                "type": pyval::str_or_empty(page.meta.get("type").filter(|v| pyval::truthy(v))),
                "terms": terms,
                "snippet": snippet(&page.body),
                "driver": "scan",
            }),
        ));
    }
    hits.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1["path"].as_str().cmp(&b.1["path"].as_str()))
    });
    let mut out: Vec<Value> = hits.into_iter().map(|(_, h)| h).collect();
    if limit != 0 {
        out.truncate(py_slice_end(out.len(), limit));
    }
    out
}

/// End index of Python `seq[:limit]`.
pub fn py_slice_end(len: usize, limit: i64) -> usize {
    if limit >= 0 {
        (limit as usize).min(len)
    } else {
        len.saturating_sub(limit.unsigned_abs() as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenise_matches_python_word_split() {
        assert_eq!(tokenise("Foo_bar, a b-cd Café"), vec!["foo_bar", "cd", "café"]);
    }

    #[test]
    fn scores_title_and_description_bonus() {
        let page = ProjectedPage {
            path: "a.md".into(),
            title: "Alpha".into(),
            description: "alpha beta".into(),
            body: "alpha".into(),
            ..Default::default()
        };
        let (s, hits) = score_page(&page, &["alpha".into(), "zzz".into()]);
        assert_eq!(s, 3.0 + 5.0 + 2.0);
        assert_eq!(hits, vec!["alpha"]);
    }
}
