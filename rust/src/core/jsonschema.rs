//! Minimal JSON Schema Draft 2020-12 validator covering exactly the keywords
//! used by `scripts/atlas_cli/schemas/*.json`, with python-jsonschema's
//! `iter_errors` order, `json_path` rendering and message text.

use crate::core::pyval::repr;
use serde_json::{Map, Value};

pub const RECALL_V1: &str = include_str!("../../../scripts/atlas_cli/schemas/recall-v1.schema.json");
pub const CONTRIBUTION_V1: &str = include_str!("../../../scripts/atlas_cli/schemas/contribution-v1.schema.json");
pub const STORE_V2: &str = include_str!("../../../scripts/atlas_cli/schemas/store-v2.schema.json");
pub const CAPABILITIES_V1: &str = include_str!("../../../scripts/atlas_cli/schemas/capabilities-v1.schema.json");
pub const ADMISSION_RECEIPT_V1: &str =
    include_str!("../../../scripts/atlas_cli/schemas/admission-receipt-v1.schema.json");
pub const ATLAS_MESH: &str = include_str!("../../../scripts/atlas_cli/schemas/atlas-mesh.schema.json");

/// Bundled schema document text by file name (`recall-v1.schema.json`, ...).
pub fn schema_text(name: &str) -> Option<&'static str> {
    Some(match name {
        "recall-v1.schema.json" => RECALL_V1,
        "contribution-v1.schema.json" => CONTRIBUTION_V1,
        "store-v2.schema.json" => STORE_V2,
        "capabilities-v1.schema.json" => CAPABILITIES_V1,
        "admission-receipt-v1.schema.json" => ADMISSION_RECEIPT_V1,
        "atlas-mesh.schema.json" => ATLAS_MESH,
        _ => return None,
    })
}

/// Parsed bundled schema document.
pub fn schema_doc(name: &str) -> Option<Value> {
    schema_text(name).and_then(|t| serde_json::from_str(t).ok())
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathElem {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaError {
    pub path: Vec<PathElem>,
    pub message: String,
}

impl SchemaError {
    /// python-jsonschema `ValidationError.json_path`.
    pub fn json_path(&self) -> String {
        let mut out = String::from("$");
        for e in &self.path {
            match e {
                PathElem::Index(i) => out.push_str(&format!("[{i}]")),
                PathElem::Key(k) => {
                    if path_compatible(k) {
                        out.push('.');
                        out.push_str(k);
                    } else {
                        out.push_str("['");
                        out.push_str(&k.replace('\\', "\\\\").replace('\'', "\\'"));
                        out.push_str("']");
                    }
                }
            }
        }
        out
    }

    /// `f"{e.json_path}: {e.message}"`.
    pub fn render(&self) -> String {
        format!("{}: {}", self.json_path(), self.message)
    }
}

fn path_compatible(k: &str) -> bool {
    let k = k.strip_suffix('\n').unwrap_or(k);
    let mut chars = k.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A `Draft202012Validator` over a registry of documents keyed by `$id`.
pub struct Validator {
    root: Value,
    registry: Vec<(String, Value)>,
}

impl Validator {
    pub fn new(root: Value, registry: Vec<Value>) -> Self {
        let mut reg: Vec<(String, Value)> = registry
            .into_iter()
            .filter_map(|d| {
                d.get("$id")
                    .and_then(Value::as_str)
                    .map(|id| (id.to_string(), d.clone()))
            })
            .collect();
        if let Some(id) = root.get("$id").and_then(Value::as_str) {
            reg.push((id.to_string(), root.clone()));
        }
        Validator { root, registry: reg }
    }

    /// Validator for a bundled schema with every bundled document registered.
    pub fn bundled(name: &str) -> Option<Self> {
        let root = schema_doc(name)?;
        let names = [
            "recall-v1.schema.json",
            "contribution-v1.schema.json",
            "store-v2.schema.json",
            "capabilities-v1.schema.json",
        ];
        Some(Validator::new(
            root,
            names.iter().filter_map(|n| schema_doc(n)).collect(),
        ))
    }

    /// `validator.iter_errors(instance)` (all errors, in Python's order).
    pub fn iter_errors(&self, instance: &Value) -> Vec<SchemaError> {
        let mut errs = Vec::new();
        let mut path = Vec::new();
        self.descend(instance, &self.root, &self.root, &mut path, &mut errs, false);
        errs
    }

    pub fn is_valid(&self, instance: &Value) -> bool {
        self.iter_errors(instance).is_empty()
    }

    fn lookup<'a>(&'a self, reference: &str, doc: &'a Value) -> Option<(&'a Value, &'a Value)> {
        let (url, frag) = match reference.split_once('#') {
            Some((u, f)) => (u, f),
            None => (reference, ""),
        };
        let base = if url.is_empty() {
            doc
        } else {
            &self.registry.iter().find(|(id, _)| id == url)?.1
        };
        let target = if frag.is_empty() {
            Some(base)
        } else {
            base.pointer(frag)
        };
        target.map(|t| (t, base))
    }

    fn valid(&self, instance: &Value, schema: &Value, doc: &Value) -> bool {
        let mut errs = Vec::new();
        self.descend(instance, schema, doc, &mut Vec::new(), &mut errs, true);
        errs.is_empty()
    }

    /// Validate `instance` against `schema` (inside document `doc`), pushing
    /// errors with absolute paths. With `first`, stop after one error.
    fn descend(
        &self,
        instance: &Value,
        schema: &Value,
        doc: &Value,
        path: &mut Vec<PathElem>,
        errs: &mut Vec<SchemaError>,
        first: bool,
    ) {
        let obj = match schema {
            Value::Bool(true) => return,
            Value::Bool(false) => {
                errs.push(SchemaError {
                    path: path.clone(),
                    message: format!("False schema does not allow {}", repr(instance)),
                });
                return;
            }
            Value::Object(o) => o,
            _ => return,
        };
        for (k, v) in obj {
            if first && !errs.is_empty() {
                return;
            }
            let push = |msg: String, errs: &mut Vec<SchemaError>| {
                errs.push(SchemaError {
                    path: path.clone(),
                    message: msg,
                })
            };
            match k.as_str() {
                "$ref" => {
                    if let Some(r) = v.as_str()
                        && let Some((target, base)) = self.lookup(r, doc)
                    {
                        self.descend(instance, target, base, path, errs, first);
                    }
                }
                "type" => {
                    let types: Vec<&str> = match v {
                        Value::String(s) => vec![s.as_str()],
                        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                        _ => continue,
                    };
                    if !types.iter().any(|t| is_type(instance, t)) {
                        let reprs: Vec<String> = types.iter().map(|t| crate::pyjson::py_repr_str(t)).collect();
                        push(format!("{} is not of type {}", repr(instance), reprs.join(", ")), errs);
                    }
                }
                "const" => {
                    if !equal(instance, v) {
                        push(format!("{} was expected", repr(v)), errs);
                    }
                }
                "enum" => {
                    if let Value::Array(a) = v
                        && !a.iter().any(|e| equal(e, instance))
                    {
                        push(format!("{} is not one of {}", repr(instance), repr(v)), errs);
                    }
                }
                "required" => {
                    if let (Value::Object(inst), Value::Array(req)) = (instance, v) {
                        for p in req {
                            if let Some(name) = p.as_str()
                                && !inst.contains_key(name)
                            {
                                push(format!("{} is a required property", repr(p)), errs);
                            }
                        }
                    }
                }
                "properties" => {
                    if let (Value::Object(inst), Value::Object(props)) = (instance, v) {
                        for (p, sub) in props {
                            if let Some(iv) = inst.get(p) {
                                path.push(PathElem::Key(p.clone()));
                                self.descend(iv, sub, doc, path, errs, first);
                                path.pop();
                            }
                        }
                    }
                }
                "additionalProperties" => {
                    if let Value::Object(inst) = instance {
                        let props = obj.get("properties").and_then(Value::as_object);
                        let extras: Vec<&String> = inst
                            .keys()
                            .filter(|k| !props.is_some_and(|p| p.contains_key(*k)))
                            .collect();
                        if v.is_object() {
                            for extra in extras {
                                path.push(PathElem::Key(extra.clone()));
                                self.descend(&inst[extra], v, doc, path, errs, first);
                                path.pop();
                            }
                        } else if v == &Value::Bool(false) && !extras.is_empty() {
                            let mut sorted = extras;
                            sorted.sort();
                            push(
                                format!("Additional properties are not allowed ({})", extras_msg(&sorted)),
                                errs,
                            );
                        }
                    }
                }
                "unevaluatedProperties" => {
                    if let Value::Object(inst) = instance {
                        let evaluated = self.evaluated_keys(instance, schema, doc);
                        let mut unevaluated: Vec<&String> = Vec::new();
                        for p in inst.keys() {
                            if !evaluated.contains(p) {
                                let mut sub = Vec::new();
                                self.descend(&inst[p], v, doc, &mut Vec::new(), &mut sub, false);
                                for _ in sub {
                                    unevaluated.push(p);
                                }
                            }
                        }
                        if !unevaluated.is_empty() {
                            if v == &Value::Bool(false) {
                                unevaluated.sort();
                                push(
                                    format!("Unevaluated properties are not allowed ({})", extras_msg(&unevaluated)),
                                    errs,
                                );
                            } else {
                                push(
                                    format!(
                                        "Unevaluated properties are not valid under the given schema ({} unevaluated and invalid)",
                                        extras_msg(&unevaluated)
                                    ),
                                    errs,
                                );
                            }
                        }
                    }
                }
                "minLength" | "maxLength" => {
                    if let (Value::String(s), Some(n)) = (instance, v.as_u64()) {
                        let len = s.chars().count() as u64;
                        if k == "minLength" && len < n {
                            let m = if n == 1 { "should be non-empty" } else { "is too short" };
                            push(format!("{} {m}", repr(instance)), errs);
                        } else if k == "maxLength" && len > n {
                            let m = if n == 0 {
                                "is expected to be empty"
                            } else {
                                "is too long"
                            };
                            push(format!("{} {m}", repr(instance)), errs);
                        }
                    }
                }
                "minItems" | "maxItems" => {
                    if let (Value::Array(a), Some(n)) = (instance, v.as_u64()) {
                        let len = a.len() as u64;
                        if k == "minItems" && len < n {
                            let m = if n == 1 { "should be non-empty" } else { "is too short" };
                            push(format!("{} {m}", repr(instance)), errs);
                        } else if k == "maxItems" && len > n {
                            let m = if n == 0 {
                                "is expected to be empty"
                            } else {
                                "is too long"
                            };
                            push(format!("{} {m}", repr(instance)), errs);
                        }
                    }
                }
                "uniqueItems" => {
                    if v == &Value::Bool(true)
                        && let Value::Array(a) = instance
                    {
                        let dup = (0..a.len()).any(|i| (i + 1..a.len()).any(|j| equal(&a[i], &a[j])));
                        if dup {
                            push(format!("{} has non-unique elements", repr(instance)), errs);
                        }
                    }
                }
                "minimum" | "maximum" => {
                    if is_type(instance, "number")
                        && let (Some(x), Some(m)) = (instance.as_f64(), v.as_f64())
                    {
                        if k == "minimum" && x < m {
                            push(
                                format!("{} is less than the minimum of {}", repr(instance), repr(v)),
                                errs,
                            );
                        } else if k == "maximum" && x > m {
                            push(
                                format!("{} is greater than the maximum of {}", repr(instance), repr(v)),
                                errs,
                            );
                        }
                    }
                }
                "pattern" => {
                    if let (Value::String(s), Some(p)) = (instance, v.as_str())
                        && !py_search(p, s)
                    {
                        push(format!("{} does not match {}", repr(instance), repr(v)), errs);
                    }
                }
                "items" => {
                    if let Value::Array(a) = instance {
                        for (i, item) in a.iter().enumerate() {
                            path.push(PathElem::Index(i));
                            self.descend(item, v, doc, path, errs, first);
                            path.pop();
                        }
                    }
                }
                "allOf" => {
                    if let Value::Array(subs) = v {
                        for sub in subs {
                            self.descend(instance, sub, doc, path, errs, first);
                        }
                    }
                }
                "oneOf" => {
                    if let Value::Array(subs) = v {
                        let first_valid = subs.iter().position(|s| self.valid(instance, s, doc));
                        match first_valid {
                            None => push(
                                format!("{} is not valid under any of the given schemas", repr(instance)),
                                errs,
                            ),
                            Some(i) => {
                                let mut more: Vec<&Value> =
                                    subs[i + 1..].iter().filter(|s| self.valid(instance, s, doc)).collect();
                                if !more.is_empty() {
                                    more.push(&subs[i]);
                                    let reprs: Vec<String> = more.iter().map(|s| repr(s)).collect();
                                    push(
                                        format!("{} is valid under each of {}", repr(instance), reprs.join(", ")),
                                        errs,
                                    );
                                }
                            }
                        }
                    }
                }
                "if" => {
                    if self.valid(instance, v, doc) {
                        if let Some(then) = obj.get("then") {
                            self.descend(instance, then, doc, path, errs, first);
                        }
                    } else if let Some(els) = obj.get("else") {
                        self.descend(instance, els, doc, path, errs, first);
                    }
                }
                "dependentRequired" => {
                    if let (Value::Object(inst), Value::Object(deps)) = (instance, v) {
                        for (prop, dependency) in deps {
                            if !inst.contains_key(prop) {
                                continue;
                            }
                            for each in dependency.as_array().into_iter().flatten() {
                                if let Some(name) = each.as_str()
                                    && !inst.contains_key(name)
                                {
                                    push(
                                        format!(
                                            "{} is a dependency of {}",
                                            repr(each),
                                            crate::pyjson::py_repr_str(prop)
                                        ),
                                        errs,
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// `find_evaluated_property_keys_by_schema`.
    fn evaluated_keys(&self, instance: &Value, schema: &Value, doc: &Value) -> Vec<String> {
        let (Value::Object(s), Value::Object(inst)) = (schema, instance) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(r) = s.get("$ref").and_then(Value::as_str)
            && let Some((target, base)) = self.lookup(r, doc)
        {
            out.extend(self.evaluated_keys(instance, target, base));
        }
        if let Some(Value::Object(props)) = s.get("properties") {
            out.extend(props.keys().filter(|k| inst.contains_key(*k)).cloned());
        }
        for kw in ["additionalProperties", "unevaluatedProperties"] {
            if let Some(sub) = s.get(kw) {
                out.extend(
                    inst.iter()
                        .filter(|(_, v)| self.valid(v, sub, doc))
                        .map(|(k, _)| k.clone()),
                );
            }
        }
        for kw in ["allOf", "oneOf", "anyOf"] {
            for sub in s.get(kw).and_then(Value::as_array).into_iter().flatten() {
                if self.valid(instance, sub, doc) {
                    out.extend(self.evaluated_keys(instance, sub, doc));
                }
            }
        }
        if let Some(cond) = s.get("if") {
            if self.valid(instance, cond, doc) {
                out.extend(self.evaluated_keys(instance, cond, doc));
                if let Some(then) = s.get("then") {
                    out.extend(self.evaluated_keys(instance, then, doc));
                }
            } else if let Some(els) = s.get("else") {
                out.extend(self.evaluated_keys(instance, els, doc));
            }
        }
        out
    }
}

fn extras_msg(extras: &[&String]) -> String {
    let verb = if extras.len() == 1 { "was" } else { "were" };
    let joined: Vec<String> = extras.iter().map(|e| crate::pyjson::py_repr_str(e)).collect();
    format!("{} {verb} unexpected", joined.join(", "))
}

/// Draft 2020-12 type check (bools are not numbers; `1.0` is an integer).
pub fn is_type(v: &Value, t: &str) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => match v {
            Value::Number(n) => n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0),
            _ => false,
        },
        _ => false,
    }
}

/// python-jsonschema `equal`: like `==` but `True != 1`.
pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Bool(_), _) | (_, Value::Bool(_)) => false,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| equal(p, q)),
        (Value::Object(x), Value::Object(y)) => map_equal(x, y),
        _ => crate::core::pyval::eq(a, b),
    }
}

fn map_equal(x: &Map<String, Value>, y: &Map<String, Value>) -> bool {
    x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| equal(v, w)))
}

/// Python `re.search(pattern, s)` for the simple patterns the schemas use:
/// a bare `$` also matches before a single trailing newline.
pub fn py_search(pattern: &str, s: &str) -> bool {
    let mut translated = String::new();
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                translated.push(c);
                if let Some(n) = chars.next() {
                    translated.push(n);
                }
            }
            '[' => {
                in_class = true;
                translated.push(c);
            }
            ']' => {
                in_class = false;
                translated.push(c);
            }
            '$' if !in_class => translated.push_str(r"(?:\n?\z)"),
            _ => translated.push(c),
        }
    }
    regex::Regex::new(&translated).map(|r| r.is_match(s)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn errs(name: &str, v: Value) -> Vec<String> {
        Validator::bundled(name)
            .unwrap()
            .iter_errors(&v)
            .iter()
            .map(SchemaError::render)
            .collect()
    }

    #[test]
    fn store_v2_messages() {
        let got = errs(
            "store-v2.schema.json",
            json!({"schema_version": "1.0", "atlas_id": "", "structure": {}, "zzz": 1, "a-b": 2,
                   "recall": {"version": 2, "preset": 3, "ceilings": {"max_hits": -1, "bad": true}},
                   "memory": {"layers": ["x"], "rung": "nope"}}),
        );
        assert_eq!(
            got,
            vec![
                "$: Unevaluated properties are not allowed ('a-b', 'zzz' were unexpected)",
                "$: 'compile' is a required property",
                "$.schema_version: '2.0' was expected",
                "$.atlas_id: '' should be non-empty",
                "$.recall.version: 1 was expected",
                "$.recall.preset: 3 is not of type 'string', 'null'",
                "$.recall.ceilings: Additional properties are not allowed ('bad' was unexpected)",
                "$.recall.ceilings.max_hits: -1 is less than the minimum of 0",
                "$.memory.rung: 'nope' is not one of ['info', 'warn', 'error']",
                "$.memory.layers: ['x'] is not valid under any of the given schemas",
            ]
        );
    }

    #[test]
    fn capabilities_and_contribution() {
        assert_eq!(
            errs(
                "capabilities-v1.schema.json",
                json!({"raw": {"enabled": true}, "jdex": {"migrated_at": "2020-01-01\n"}})
            ),
            vec![
                "$.raw: 'security_domain' is a required property",
                "$.raw: 'activated_at' is a required property",
                "$.jdex: 'migration_receipt' is a dependency of 'migrated_at'",
            ]
        );
        assert_eq!(
            errs(
                "contribution-v1.schema.json",
                json!({"contribution_id": "A", "bindings": {"x": {"kind": 1}}})
            ),
            vec![
                "$.contribution_id: 'A' does not match '^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$'",
                "$.bindings.x.kind: 1 is not of type 'string'",
                "$.bindings.x.kind: 1 is not one of ['text', 'facet', 'predicate', 'edge', 'page_contract']",
            ]
        );
    }
}
