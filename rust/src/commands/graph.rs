//! Port of `scripts/atlas_cli/commands/graph.py`.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::cli::Matches;
use crate::core::driver_overlay;
use crate::core::drivers::nanograph::{NanographDriver, NeighboursError};
use crate::core::graph::{self as core, GraphError, NeighbourOpts, Source};
use crate::core::index_location::warning_text;
use crate::core::paths;
use crate::core::pyval::{str_, truthy, truthy_opt};
use crate::out;
use crate::pyjson;

type Obj = Map<String, Value>;
type Body<'a> = dyn FnMut(&Path, &Source) -> Result<(Obj, Vec<String>), GraphError> + 'a;

fn dump(v: &Value) -> String {
    pyjson::dumps_with(v, &pyjson::Opts::indent(2).sorted().unicode())
}

fn base(root: &Path, verb: &str, source: &Source) -> Obj {
    let mut p = Obj::new();
    p.insert("ok".into(), json!(true));
    p.insert("root".into(), json!(paths::s(root)));
    p.insert("verb".into(), json!(verb));
    p.insert("generation".into(), source.generation.clone());
    p.insert("corpus_digest".into(), json!(source.corpus_digest));
    p.insert("fast_path".into(), json!(source.fast_path));
    p.insert("complete".into(), json!(source.complete));
    if !source.omitted.is_empty() {
        p.insert("omitted".into(), Value::Array(source.omitted.clone()));
    }
    if source.fast_path && truthy(&source.index_dir) {
        p.insert("index_dir".into(), source.index_dir.clone());
        p.insert("index_location".into(), source.index_location.clone());
    }
    if !source.warnings.is_empty() {
        p.insert("warnings".into(), Value::Array(source.warnings.clone()));
    }
    p
}

fn fail(root: &Path, verb: &str, error: &str, as_json: bool) -> i32 {
    if as_json {
        let payload = json!({
            "ok": false,
            "root": paths::s(root),
            "verb": verb,
            "error": error,
            "generation": null,
            "corpus_digest": null,
            "fast_path": false,
            "complete": false,
            "count": 0,
        });
        out::println(&dump(&payload));
    } else {
        out::println(&format!("atlas graph {verb} — FAIL: {error}"));
    }
    2
}

fn emit(payload: &Obj, as_json: bool, lines: &[String]) -> i32 {
    let code = if truthy_opt(payload.get("complete")) { 0 } else { 1 };
    if as_json {
        out::println(&dump(&Value::Object(payload.clone())));
        return code;
    }
    for line in lines {
        out::println(line);
    }
    let mut tail = format!(
        "count={} fast_path={}",
        str_(&payload["count"]),
        str_(&payload["fast_path"]).to_lowercase()
    );
    if truthy_opt(payload.get("truncated")) {
        tail.push_str(" truncated=true");
    }
    if !truthy_opt(payload.get("complete")) {
        let omitted = payload.get("omitted").and_then(Value::as_array).map_or(0, Vec::len);
        tail.push_str(&format!(" complete=false omitted={omitted}"));
    }
    out::println(&format!("# {tail}"));
    code
}

fn run(root: Option<&str>, verb: &str, allow_partial: bool, as_json: bool, body: &mut Body<'_>) -> i32 {
    let r = paths::store_root(root);
    let source = match core::load_source(&r, allow_partial, None) {
        Ok(s) => s,
        Err(e) => return fail(&r, verb, &e.0, as_json),
    };
    let (extra, lines) = match body(&r, &source) {
        Ok(x) => x,
        Err(e) => return fail(&r, verb, &e.0, as_json),
    };
    let mut payload = base(&r, verb, &source);
    for (k, v) in &extra {
        payload.insert(k.clone(), v.clone());
    }
    if let Some(Value::Array(w)) = extra.get("warnings")
        && !w.is_empty()
    {
        let mut all = source.warnings.clone();
        all.extend(w.iter().cloned());
        payload.insert("warnings".into(), Value::Array(all));
    }
    if !as_json && let Some(Value::Array(w)) = payload.get("warnings") {
        for item in w {
            out::eprintln(&format!("warning: {}", warning_text(item)));
        }
    }
    emit(&payload, as_json, &lines)
}

fn node_line(node: &Value) -> String {
    let prefix = match node.get("hop") {
        Some(h) => format!("hop={} ", str_(h)),
        None => String::new(),
    };
    let state: Vec<String> = ["kva", "status"]
        .iter()
        .filter(|k| truthy_opt(node.get(**k)))
        .map(|k| format!("{k}={}", str_(&node[*k])))
        .collect();
    let ty = if truthy_opt(node.get("type")) {
        str_(&node["type"])
    } else {
        "-".into()
    };
    let mut line = format!("{prefix}{}\t{ty}\t{}", str_(&node["path"]), str_(&node["title"]));
    if !state.is_empty() {
        line.push('\t');
        line.push_str(&state.join(" "));
    }
    line
}

fn edge_line(edge: &Value) -> String {
    let prefix = match edge.get("hop") {
        Some(h) => format!("hop={} ", str_(h)),
        None => String::new(),
    };
    let mut line = format!(
        "{prefix}{} -[{}]-> {}",
        str_(&edge["from"]),
        str_(&edge["kind"]),
        str_(&edge["to"])
    );
    if let Some(d) = edge.get("direction") {
        line.push_str(&format!(" ({})", str_(d)));
    }
    if truthy_opt(edge.get("external")) {
        line.push_str(" external");
    } else if edge.get("resolved") == Some(&Value::Bool(false)) {
        line.push_str(" unresolved");
    }
    line
}

pub fn run_nodes(m: &Matches) -> i32 {
    let root = m.str("root");
    let as_json = m.json();
    let wheres = match core::parse_where(&m.list("where")) {
        Ok(w) => w,
        Err(e) => return fail(&paths::store_root(root.as_deref()), "nodes", &e.0, as_json),
    };
    let path_prefix = m.str("path_prefix");
    let include_exits = m.flag("include_exits");
    let limit = m.int("limit");
    let mut body = |_: &Path, source: &Source| {
        let (nodes, truncated) =
            core::query_nodes(&source.pages, &wheres, path_prefix.as_deref(), include_exits, limit)?;
        let lines = nodes.iter().map(node_line).collect();
        let mut extra = Obj::new();
        extra.insert("count".into(), json!(nodes.len()));
        extra.insert("nodes".into(), Value::Array(nodes));
        extra.insert("truncated".into(), json!(truncated));
        Ok((extra, lines))
    };
    run(root.as_deref(), "nodes", m.flag("allow_partial"), as_json, &mut body)
}

pub fn run_edges(m: &Matches) -> i32 {
    let root = m.str("root");
    let as_json = m.json();
    let from_page = m.str("from_page").filter(|s| !s.is_empty());
    let to_page = m.str("to_page").filter(|s| !s.is_empty());
    let all_edges = m.flag("all_edges");
    if all_edges && (from_page.is_some() || to_page.is_some()) {
        return fail(
            &paths::store_root(root.as_deref()),
            "edges",
            "--all cannot be combined with --from or --to",
            as_json,
        );
    }
    if !(all_edges || from_page.is_some() || to_page.is_some()) {
        return fail(
            &paths::store_root(root.as_deref()),
            "edges",
            "pass --from PAGE, --to PAGE or --all",
            as_json,
        );
    }
    let kinds = m.list("kinds");
    let include_exits = m.flag("include_exits");
    let mut body = |_: &Path, source: &Source| {
        let edges: Vec<Value> = core::query_edges(
            &source.pages,
            from_page.as_deref(),
            to_page.as_deref(),
            &kinds,
            include_exits,
        )?
        .iter()
        .map(core::Edge::as_value)
        .collect();
        let lines = edges.iter().map(edge_line).collect();
        let mut extra = Obj::new();
        extra.insert("count".into(), json!(edges.len()));
        extra.insert("edges".into(), Value::Array(edges));
        Ok((extra, lines))
    };
    run(root.as_deref(), "edges", m.flag("allow_partial"), as_json, &mut body)
}

pub fn run_neighbours(m: &Matches) -> i32 {
    let root = m.str("root");
    let as_json = m.json();
    let hops = m.int("hops").unwrap_or(1);
    if !(1..=core::MAX_HOPS).contains(&hops) {
        return fail(
            &paths::store_root(root.as_deref()),
            "neighbours",
            &format!("--hops must be between 1 and {}", core::MAX_HOPS),
            as_json,
        );
    }
    let wheres = match core::parse_where(&m.list("where")) {
        Ok(w) => w,
        Err(e) => return fail(&paths::store_root(root.as_deref()), "neighbours", &e.0, as_json),
    };
    let page = m.str("page").unwrap_or_default();
    let kinds = m.list("kinds");
    let direction = m.str("direction").unwrap_or_else(|| "both".into());
    let driver = m.str("driver").unwrap_or_else(|| "native".into());
    let include_exits = m.flag("include_exits");
    let opts = NeighbourOpts {
        wheres,
        max_nodes: Some(m.int("max_nodes").unwrap_or(200)),
        max_edges: Some(m.int("max_edges").unwrap_or(500)),
        include_exits,
    };
    let mut body = |r: &Path, source: &Source| {
        let mut note: Option<String> = None;
        let mut result: Option<Obj> = None;
        let mut warnings: Vec<Value> = Vec::new();
        // Exit-state rule before any driver dispatch: no index build or query for a hidden seed.
        core::check_seed(&source.pages, &page, include_exits)?;
        if driver == "nanograph" {
            let mut nano = NanographDriver::new();
            let det = nano.detect();
            if !det.available {
                note = Some(format!("nanograph {}", det.reason));
            } else {
                match nano.neighbours(r, &page, &kinds, &direction, hops, Some(source), &opts) {
                    Ok(res) => result = Some(res),
                    Err(NeighboursError::Driver(e)) => note = Some(format!("nanograph {}", e.0)),
                    Err(NeighboursError::Graph(e)) => return Err(e),
                }
                let nano_index = nano.last_index.clone().unwrap_or_default();
                if let Some(res) = result.as_mut() {
                    if let Some(w) = nano_index.get("warning")
                        && truthy(w)
                    {
                        warnings.push(w.clone());
                    }
                    if let Some(Value::Array(ws)) = nano_index.get("warnings") {
                        warnings.extend(
                            ws.iter()
                                .filter(|w| {
                                    w.is_object()
                                        && w.get("level") == Some(&json!("warning"))
                                        && truthy_opt(w.get("code"))
                                })
                                .cloned(),
                        );
                    }
                    let index_note = nano_index.get("driver_note").cloned();
                    let result_note = res.shift_remove("driver_note");
                    let notes: Vec<String> = [index_note, result_note]
                        .into_iter()
                        .flatten()
                        .filter(truthy)
                        .map(|n| str_(&n))
                        .collect();
                    note = if notes.is_empty() { None } else { Some(notes.join("; ")) };
                }
            }
        }
        let mut result = match result {
            Some(r) => r,
            None => {
                let mut obj =
                    core::query_neighbours(&source.pages, &page, &kinds, &direction, hops, &opts, None)?.as_obj();
                obj.insert("driver".into(), json!("native-graph"));
                obj
            }
        };
        let driver_used = result.shift_remove("driver").unwrap_or(Value::Null);
        let nodes = result
            .get("nodes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let edges = result
            .get("edges")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut extra = Obj::new();
        extra.insert("count".into(), json!(nodes.len()));
        for (k, v) in &result {
            extra.insert(k.clone(), v.clone());
        }
        extra.insert("driver_used".into(), driver_used.clone());
        if let Some(n) = &note {
            extra.insert("driver_note".into(), json!(n));
        }
        if !warnings.is_empty() {
            extra.insert("warnings".into(), Value::Array(warnings));
        }
        let mut lines = vec![format!("seed {}", str_(result.get("seed").unwrap_or(&Value::Null)))];
        if let Some(n) = &note {
            lines.push(format!("driver: {} ({n})", str_(&driver_used)));
        }
        lines.extend(nodes.iter().map(node_line));
        lines.extend(edges.iter().map(edge_line));
        Ok((extra, lines))
    };
    run(
        root.as_deref(),
        "neighbours",
        m.flag("allow_partial"),
        as_json,
        &mut body,
    )
}

pub fn run_export(m: &Matches) -> i32 {
    let root = m.str("root");
    let as_json = m.json();
    let r = paths::store_root(root.as_deref());
    let fmt = m.str("fmt").unwrap_or_default();
    let out_dir = match core::check_out_dir(&r, &m.str("out").unwrap_or_default()) {
        Ok(d) => d,
        Err(e) => return fail(&r, "export", &e.0, as_json),
    };
    let mut body = |_: &Path, source: &Source| {
        let mut extra = Obj::new();
        extra.insert("format".into(), json!(fmt));
        extra.insert("out".into(), json!(paths::s(&out_dir)));
        extra.insert("count".into(), json!(source.pages.len()));
        let files = if fmt == "json" {
            core::export_json(source, &out_dir)?
        } else {
            let (files, receipt) = core::export_nanograph(source, &out_dir)?;
            extra.insert("edges".into(), receipt.get("edges").cloned().unwrap_or(Value::Null));
            let unresolved = receipt.get("unresolved").and_then(Value::as_array).map_or(0, Vec::len);
            extra.insert("unresolved".into(), json!(unresolved));
            extra.insert(
                "nanograph_schema_grammar".into(),
                receipt.get("nanograph_schema_grammar").cloned().unwrap_or(Value::Null),
            );
            files
        };
        let lines = files.iter().map(|f| paths::s(&out_dir.join(f))).collect();
        extra.insert("files".into(), json!(files));
        Ok((extra, lines))
    };
    run(root.as_deref(), "export", m.flag("allow_partial"), as_json, &mut body)
}

pub fn run_drivers(m: &Matches) -> i32 {
    let r = paths::store_root(m.str("root").as_deref());
    let info = driver_overlay::describe_all(Some(&r));
    let mut payload = Obj::new();
    payload.insert("ok".into(), json!(true));
    payload.insert("root".into(), json!(paths::s(&r)));
    payload.insert("verb".into(), json!("drivers"));
    for (k, v) in &info {
        payload.insert(k.clone(), v.clone());
    }
    if m.json() {
        out::println(&dump(&Value::Object(payload)));
        return 0;
    }
    let join = |v: &Value| -> String {
        v.as_array()
            .map(|a| a.iter().map(str_).collect::<Vec<_>>().join(","))
            .unwrap_or_default()
    };
    out::println(&format!("platform: {}", str_(&info["platform"]["label"])));
    for d in info["drivers"].as_array().into_iter().flatten() {
        let det = &d["detect"];
        let kind = if truthy(&d["external"]) { "external" } else { "built-in" };
        let default = if truthy(&d["default_for"]) {
            format!(" default={}", join(&d["default_for"]))
        } else {
            String::new()
        };
        let version = if truthy_opt(det.get("version")) {
            format!(" version={}", str_(&det["version"]))
        } else {
            String::new()
        };
        out::println(&format!(
            "{}\t{kind}\t{}\tplatforms={}{default}\tavailable={} ({}){version}",
            str_(&d["id"]),
            join(&d["capabilities"]),
            join(&d["platforms"]),
            str_(&det["available"]).to_lowercase(),
            str_(&det["reason"]),
        ));
    }
    out::println("# matrix");
    for row in info["matrix"].as_array().into_iter().flatten() {
        let mut ext: Vec<(&String, &Value)> = row["external"]
            .as_object()
            .map(|o| o.iter().collect())
            .unwrap_or_default();
        ext.sort_by(|a, b| a.0.cmp(b.0));
        let ext_s = if ext.is_empty() {
            "none".to_string()
        } else {
            ext.iter()
                .map(|(k, v)| format!("{k}: {}", str_(v)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let planned = if truthy_opt(row.get("planned")) {
            format!(" planned: {}", str_(&row["planned"]))
        } else {
            String::new()
        };
        out::println(&format!(
            "{}-{}\texternal: {ext_s}{planned}",
            str_(&row["platform"]),
            str_(&row["machine"])
        ));
    }
    0
}
