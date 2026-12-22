//! Port of `scripts/atlas_cli/core/drivers/fts5.py`: SQLite FTS5 fused coarse/rank driver.
//!
//! Mirrors SQLite's default `unicode61` tokenizer: token characters are Unicode
//! letters and numbers (L*, N*), private-use characters (Co) and non-spacing
//! marks (Mn). Everything else separates tokens.

use crate::core::drivers::scan::snippet;
use rusqlite::{Connection, params_from_iter, types::Value as SqlValue};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use unicode_general_category::{GeneralCategory as Gc, get_general_category};

fn is_token_char(ch: char) -> bool {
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
            | Gc::PrivateUse
            | Gc::NonspacingMark
    )
}

/// Split `text` into tokens the way unicode61 would (case and diacritics kept).
pub fn query_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if is_token_char(ch) {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn quote(token: &str) -> String {
    format!("\"{}\"", token.replace('"', "\"\""))
}

fn operator(op: &str) -> Result<&'static str, String> {
    let o = crate::core::pyval::strip(if op.is_empty() { "AND" } else { op }).to_uppercase();
    match o.as_str() {
        "AND" => Ok("AND"),
        "OR" => Ok("OR"),
        _ => Err(format!("unsupported fts5 operator: {op}")),
    }
}

pub fn escape_query(text: &str, op: &str) -> Result<String, String> {
    let op = operator(op)?;
    let tokens = query_tokens(text);
    if tokens.is_empty() {
        return Ok("\"\"".into());
    }
    Ok(tokens
        .iter()
        .map(|t| quote(t))
        .collect::<Vec<_>>()
        .join(&format!(" {op} ")))
}

const ALLOWED_TABLE: &str = "atlas_allowed_ids";

/// `weights.get(name, default)` for a JSON weights object.
fn weight(w: Option<&Map<String, Value>>, key: &str, default: f64) -> SqlValue {
    match w.and_then(|w| w.get(key)) {
        None => SqlValue::Real(default),
        Some(Value::Number(n)) if n.is_f64() => SqlValue::Real(n.as_f64().unwrap_or(default)),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(SqlValue::Integer)
            .unwrap_or_else(|| SqlValue::Real(n.as_f64().unwrap_or(default))),
        Some(Value::Bool(b)) => SqlValue::Integer(*b as i64),
        Some(Value::String(s)) => SqlValue::Text(s.clone()),
        Some(_) => SqlValue::Null,
    }
}

/// Ranked hits; `allowed` (page ids) is applied in SQL before `limit`.
pub fn search(
    conn: &Connection,
    query: &str,
    limit: i64,
    weights: Option<&Map<String, Value>>,
    op: &str,
    allowed: Option<&BTreeSet<String>>,
) -> Result<Vec<Value>, String> {
    // `weights or {...}`: an empty dict uses the defaults.
    let w = weights.filter(|w| !w.is_empty());
    let q = escape_query(query, op)?;
    let mut join = String::new();
    if let Some(allowed) = allowed {
        let err = |e: rusqlite::Error| e.to_string();
        conn.execute(
            &format!("CREATE TEMP TABLE IF NOT EXISTS {ALLOWED_TABLE} (id TEXT PRIMARY KEY)"),
            [],
        )
        .map_err(err)?;
        conn.execute(&format!("DELETE FROM temp.{ALLOWED_TABLE}"), [])
            .map_err(err)?;
        let mut stmt = conn
            .prepare(&format!("INSERT OR IGNORE INTO temp.{ALLOWED_TABLE} (id) VALUES (?)"))
            .map_err(err)?;
        for id in allowed {
            stmt.execute([id]).map_err(err)?;
        }
        join = format!("JOIN temp.{ALLOWED_TABLE} AS allowed ON allowed.id = pages.id");
    }
    let mut sql = format!(
        "
    SELECT pages.id, pages.path, pages.title, pages.body,
           json_extract(pages.meta_json, '$.type') AS type,
           bm25(pages_fts, 0, ?, ?, ?) AS rank
    FROM pages_fts
    JOIN pages ON pages.id = pages_fts.id
    {join}
    WHERE pages_fts MATCH ?
    ORDER BY rank ASC, pages.id ASC
    "
    );
    let mut params: Vec<SqlValue> = vec![
        weight(w, "primary", 5.0),
        weight(w, "secondary", 2.0),
        weight(w, "body", 1.0),
        SqlValue::Text(q),
    ];
    if limit > 0 {
        sql.push_str(" LIMIT ?");
        params.push(SqlValue::Integer(limit));
    }
    let rows = run_query(conn, &sql, &params);
    if allowed.is_some() {
        conn.execute(&format!("DROP TABLE IF EXISTS temp.{ALLOWED_TABLE}"), [])
            .map_err(|e| e.to_string())?;
    }
    rows
}

fn text_of(v: &SqlValue) -> String {
    match v {
        SqlValue::Text(s) => s.clone(),
        SqlValue::Integer(i) => i.to_string(),
        SqlValue::Real(f) => crate::core::pyval::float_repr(*f),
        _ => String::new(),
    }
}

/// `row[n] or ""` for a text-ish column.
fn text_or_empty(v: &SqlValue) -> String {
    match v {
        SqlValue::Null => String::new(),
        SqlValue::Integer(0) => String::new(),
        SqlValue::Real(f) if *f == 0.0 => String::new(),
        other => text_of(other),
    }
}

fn run_query(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<Vec<Value>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mut rows = stmt.query(params_from_iter(params.iter())).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let get = |i: usize| -> SqlValue { row.get::<_, SqlValue>(i).unwrap_or(SqlValue::Null) };
        let score = match get(5) {
            SqlValue::Real(f) => f,
            SqlValue::Integer(i) => i as f64,
            _ => 0.0,
        };
        let type_ = match get(4) {
            SqlValue::Null => Value::String(String::new()),
            SqlValue::Integer(0) => Value::String(String::new()),
            SqlValue::Integer(i) => json!(i),
            SqlValue::Real(0.0) => Value::String(String::new()),
            SqlValue::Real(f) => json!(f),
            SqlValue::Text(s) => Value::String(s),
            SqlValue::Blob(_) => Value::String(String::new()),
        };
        out.push(json!({
            "path": text_of(&get(1)),
            "score": score,
            "score_orientation": "lower_better",
            "title": text_or_empty(&get(2)),
            "type": type_,
            "snippet": snippet(&text_or_empty(&get(3))),
            "driver": "sqlite-fts5",
        }));
    }
    Ok(out)
}

/// All-word hits among `allowed`; any-word only when no eligible all-word hit exists.
pub fn search_eligible(
    conn: &Connection,
    text: &str,
    limit: i64,
    weights: Option<&Map<String, Value>>,
    allowed: Option<&BTreeSet<String>>,
) -> Result<(Vec<Value>, &'static str), String> {
    let hits = search(conn, text, limit, weights, "AND", allowed)?;
    if !hits.is_empty() || query_tokens(text).len() < 2 {
        return Ok((hits, "all"));
    }
    let mut hits = search(conn, text, limit, weights, "OR", allowed)?;
    for h in &mut hits {
        h["match"] = json!("any");
    }
    Ok((hits, "any"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_follow_unicode61() {
        assert_eq!(query_tokens("foo_bar café"), vec!["foo", "bar", "café"]);
        assert_eq!(query_tokens("e\u{301}x 東京🙂a"), vec!["e\u{301}x", "東京", "a"]);
        assert_eq!(escape_query("a \"b", "or").unwrap(), "\"a\" OR \"b\"");
        assert_eq!(escape_query("!!", "AND").unwrap(), "\"\"");
        assert!(escape_query("x", "NOT").is_err());
    }

    #[test]
    fn bm25_ranks_and_filters() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE pages (id TEXT PRIMARY KEY, path TEXT, role TEXT, digest TEXT, title TEXT, description TEXT, body TEXT, meta_json TEXT, edges_json TEXT);
             CREATE VIRTUAL TABLE pages_fts USING fts5(id, title, description, body, tokenize='unicode61');
             INSERT INTO pages VALUES ('a','a.md','concept','d','Alpha','','alpha beta','{\"type\": \"x\"}','[]');
             INSERT INTO pages VALUES ('b','b.md','concept','d','Beta','','beta','{}','[]');
             INSERT INTO pages_fts VALUES ('a','Alpha','','alpha beta');
             INSERT INTO pages_fts VALUES ('b','Beta','','beta');",
        )
        .unwrap();
        let (hits, m) = search_eligible(&conn, "alpha gamma", 0, None, None).unwrap();
        assert_eq!(m, "any");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["type"], json!("x"));
        let allowed: BTreeSet<String> = ["b".to_string()].into();
        let hits = search(&conn, "beta", 0, None, "AND", Some(&allowed)).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["path"], json!("b.md"));
    }
}
