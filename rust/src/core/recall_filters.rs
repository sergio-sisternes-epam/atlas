//! `_FIELD_TOKEN` query filters shared by `core/recall.py` and `commands/search.py`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::core::pyval;

static FIELD_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[\s\x1c-\x1f])(type|kva|status|work_id|path):([^\s\x1c-\x1f]+)").unwrap());
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());

/// Filters keep Python dict semantics: the last occurrence wins, first-insertion order is kept.
#[derive(Debug, Default, Clone)]
pub struct Filters {
    order: Vec<String>,
    values: BTreeMap<String, String>,
}

impl Filters {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// `filters.get(key)` truthiness.
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some_and(|v| !v.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// `next(iter(filters.values()))`.
    pub fn first_value(&self) -> Option<&str> {
        self.order.first().and_then(|k| self.get(k))
    }

    fn insert(&mut self, key: String, value: String) {
        if !self.values.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.values.insert(key, value);
    }
}

/// `split_filters(query)` -> `(filters, rest)`.
pub fn split_filters(query: &str) -> (Filters, String) {
    let mut filters = Filters::default();
    for c in FIELD_TOKEN.captures_iter(query) {
        filters.insert(c[1].to_lowercase(), c[2].to_string());
    }
    let rest = FIELD_TOKEN.replace_all(query, " ");
    let rest = WS.replace_all(&rest, " ");
    (filters, pyval::strip(&rest).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_field_tokens() {
        let (f, rest) = split_filters("Type:concept  alpha kva:active beta type:x");
        assert_eq!(f.get("type"), Some("x"));
        assert_eq!(f.first_value(), Some("x"));
        assert_eq!(f.get("kva"), Some("active"));
        assert_eq!(rest, "alpha beta");
        let (f, rest) = split_filters("notype:x");
        assert!(f.is_empty());
        assert_eq!(rest, "notype:x");
    }
}
