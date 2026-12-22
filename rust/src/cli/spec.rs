//! The Atlas command tree, transcribed from `scripts/atlas_cli/cli.py`.
//! Option names, defaults, choices, help strings and declaration order match
//! the click definitions so usage errors and `--help` stay aligned.

use super::{Arg, Cmd, Opt, Ty, arg, bool_pair, flag, opt, opt_arg};

const ROOT_HELP: &str = "Atlas store root (default: cwd)";
const JSON_HELP: &str = "machine-readable output";
const PARTIAL_HELP: &str = "report an incomplete corpus (exit 1) instead of failing on projection errors";
const EXITS_HELP: &str = "include kva/status terminated|deprecated|superseded pages";
const STORE_HELP: &str =
    "atlas id of a store row in the project's atlas-mesh.json (any spelling that normalises to it)";
const INDEX_ROOT_HELP: &str = "store or project directory (default: cwd)";

fn root_opt() -> Opt {
    opt("--root", "root").help(ROOT_HELP)
}
fn root_bare() -> Opt {
    opt("--root", "root")
}
fn json() -> Opt {
    flag("--json", "as_json").help(JSON_HELP)
}
fn json_bare() -> Opt {
    flag("--json", "as_json")
}

fn leaf(name: &'static str, help: &'static str, args: Vec<Arg>, opts: Vec<Opt>) -> Cmd {
    Cmd {
        name,
        help,
        args,
        opts,
        ..Default::default()
    }
}

fn group(name: &'static str, help: &'static str, subs: Vec<Cmd>) -> Cmd {
    Cmd {
        name,
        help,
        subs,
        group: true,
        ..Default::default()
    }
}

fn validate_opts() -> Vec<Opt> {
    vec![
        root_opt(),
        json(),
        opt("--type", "type_name").help("focus page walk on this frontmatter type"),
        opt("--path", "path_prefix").help("focus page walk on this store-relative prefix"),
        flag("--dry-run", "dry_run")
            .help("report findings only; never write mesh.json or publish the recall index"),
        flag("--verify-payloads", "verify_payloads").help(
            "stream every referenced LFS object and inline body and verify SHA-256 and size (default: pointers only, no downloads)",
        ),
        opt("--fleet-policy", "fleet_policy").help(
            "fleet policy source (file or atlas:// URI); overrides ATLAS_FLEET_POLICY and the host binding",
        ),
        flag("--fleet-compliance", "fleet_compliance")
            .help("fleet reporting mode: JDEX-POLICY-UNKNOWN is critical"),
        flag("--migration-check", "migration_check")
            .help("verify cross-store references after moves (JDEX-LINK-UNRESOLVED)"),
        opt("--now", "now")
            .help("deterministic clock (RFC 3339) for enforcement and inbox-age decisions"),
    ]
}

const ENGINES: &[&str] = &["grep", "bm25", "nanograph"];
const STRATEGIES: &[&str] = &["shared", "dedicated"];

pub fn tree() -> Cmd {
    let mut subs = vec![
        leaf(
            "validate",
            "Hard gate: SCHEMA contract, staging empty, OKF type, links, page contract.",
            vec![],
            validate_opts(),
        ),
        leaf(
            "compile",
            "Alias for validate (compile success = validate green + staging empty).",
            vec![],
            validate_opts(),
        ),
        leaf(
            "id",
            "Normalise a pointer to a scheme-free atlas-id (host/org/repo).",
            vec![arg("pointer", "POINTER")],
            vec![json()],
        ),
        leaf(
            "auth",
            "login | list | logout | status. Records host/backend only, never a PAT.",
            vec![opt_arg("action", "ACTION", Some("login"))],
            vec![
                opt("--host", "host").default("github.com").show_default(),
                opt("--org", "org").help("optional org override grain"),
                flag("--ssh", "ssh"),
                json_bare(),
            ],
        ),
        leaf(
            "mount",
            "Mount a git-backed Atlas in-repo; default: .atlas/<id>/.",
            vec![arg("source", "SOURCE")],
            vec![
                opt("--ref", "ref").help("branch or tag to check out"),
                opt("--target", "target").help("override mount path"),
                flag("--ssh", "ssh").help("use SSH remote"),
                opt("--cwd", "start").help("project directory"),
                json_bare(),
            ],
        ),
        leaf(
            "resolve",
            "Map an id to the mount root, or a page URI to a file.",
            vec![arg("pointer", "POINTER")],
            vec![opt("--cwd", "start").help("project directory"), json_bare()],
        ),
        leaf(
            "init",
            "Write a first CONTRACT.json and default templates.",
            vec![],
            vec![
                root_opt(),
                flag("--force", "force").help(
                    "overwrite existing CONTRACT.json (and remove a stale SCHEMA.json after the new file is written)",
                ),
                json(),
                opt("--schema-version", "schema_version")
                    .default("1.0")
                    .show_default()
                    .help("SCHEMA envelope version (1.0 stays current behaviour; 2.0 adds disabled recall)"),
            ],
        ),
        group(
            "store",
            "Shared (consumer atlas branch) or dedicated (separate repo) storage.",
            vec![
                leaf(
                    "init",
                    "Bootstrap a store. Default strategy is shared. Never creates a host repo.",
                    vec![],
                    vec![
                        opt("--strategy", "strategy")
                            .ty(Ty::Choice(STRATEGIES, false))
                            .default("shared")
                            .show_default(),
                        opt("--remote", "remote").help("git URL; shared defaults to consumer origin"),
                        flag("--ssh", "ssh"),
                        opt("--cwd", "start").help("project directory"),
                        json_bare(),
                        opt("--schema-version", "schema_version").default("1.0").show_default(),
                    ],
                ),
                leaf(
                    "rehost",
                    "Move store history between shared and dedicated. Does not import pages.",
                    vec![],
                    vec![
                        opt("--destination-strategy", "destination_strategy")
                            .ty(Ty::Choice(STRATEGIES, false))
                            .required(),
                        opt("--remote", "remote")
                            .help("existing dedicated remote (required when destination is dedicated)"),
                        opt("--id", "atlas_id").help("source store id (default: sole mesh row)"),
                        flag("--ssh", "ssh"),
                        opt("--cwd", "start"),
                        json_bare(),
                    ],
                ),
            ],
        ),
        leaf(
            "migrate",
            "Copy external/old content into staging/ only (no compile).",
            vec![arg("source", "SOURCE")],
            vec![
                root_opt(),
                opt("--into", "into").help("staging directory name (default from SCHEMA or 'staging')"),
                json(),
            ],
        ),
        leaf(
            "memory-migrate",
            "Pre-beta -> 0.13.0 contract-file migration and opt-in restamp (path memory-migrate).",
            vec![],
            vec![
                root_opt(),
                opt("--operation", "operation")
                    .ty(Ty::Choice(&["assess", "inventory", "apply"], true))
                    .required()
                    .help(
                        "assess/inventory write nothing; apply rewrites a pre-beta contract or an empty unstamped full beta.2 init, or restamps a current store with --batch restamp",
                    ),
                opt("--batch", "batch").help(
                    "explicit batch token for apply: 'contract-file' (pre-beta or empty beta.2 init -> CONTRACT.json stamped 0.13.0) or 'restamp' (current CONTRACT.json stamped 0.13.0-beta.3/beta.4/beta.7 -> 0.13.0; atlas_release only)",
                ),
                json(),
            ],
        ),
        leaf(
            "promote",
            "Scaffold staging file into durable page; agent finishes claims/links.",
            vec![arg("staging_file", "STAGING_FILE")],
            vec![
                opt("--to", "to_path")
                    .required()
                    .help("target path relative to atlas root, e.g. decisions/foo.md"),
                root_opt(),
                opt("--type", "type_hint").help("template type hint, e.g. experience | decision"),
                json(),
            ],
        ),
        schema_group(),
        recall_group(),
        index_group(),
        graph_group(),
        ingest_cmd(),
        evidence_group(),
        leaf(
            "mv",
            "Transactional move with link rewrites and a redirect (one local commit).",
            vec![arg("src", "SRC"), arg("dst", "DST")],
            vec![
                root_bare(),
                flag("--dry-run", "dry_run"),
                opt("--reason", "reason")
                    .ty(Ty::Choice(&["renamed", "archived"], true))
                    .default("renamed"),
                flag("--restore", "restore")
                    .help("return to an address recorded as a redirect source"),
                flag("--no-commit", "no_commit"),
                opt("--fleet-policy", "fleet_policy"),
                opt("--now", "now"),
                json_bare(),
            ],
        ),
        jdex_group(),
    ];
    subs.sort_by_key(|c| c.name);
    Cmd {
        name: "atlas",
        help: "Atlas CLI — lean deterministic gates for OKF v0.2 knowledge substrates.",
        epilog: "Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2 critical",
        subs,
        group: true,
        ..Default::default()
    }
}

fn schema_group() -> Cmd {
    group(
        "schema",
        "Create, install, or uninstall SCHEMA overlays (CLI is the only writer).",
        vec![
            leaf(
                "new",
                "Start a project-local overlay under schema.d/<id>.json.",
                vec![arg("cid", "CID")],
                vec![
                    root_opt(),
                    opt("--claim", "claims")
                        .multiple()
                        .help("claimed folder prefix (repeatable)"),
                    json(),
                ],
            ),
            leaf(
                "install",
                "Copy a skill or file overlay into schema.d/.",
                vec![arg("source", "SOURCE")],
                vec![
                    root_opt(),
                    flag("--force", "force").help("overwrite existing overlay (required if required-keys changed)"),
                    json(),
                ],
            ),
            leaf(
                "uninstall",
                "Remove an overlay and receipt-listed CLI writes. Does not delete later pages.",
                vec![arg("cid", "CID")],
                vec![root_opt(), json()],
            ),
            leaf(
                "memory-rung",
                "Write SCHEMA.memory.rung (the only writer of that block).",
                vec![],
                vec![
                    opt("--set", "rung")
                        .ty(Ty::Choice(&["info", "warn", "error"], true))
                        .required()
                        .help("memory.rung severity for legacy_document/missing_gist/gist_parent/frame_members"),
                    root_opt(),
                    json(),
                ],
            ),
            leaf(
                "upgrade",
                "Upgrade SCHEMA 1.0 to 2.0. Does not enable recall.",
                vec![],
                vec![
                    root_opt(),
                    opt("--to", "to_version").default("2.0").show_default(),
                    bool_pair("--apply", "--dry-run", "apply_upgrade")
                        .help("write SCHEMA 2.0 and compatibility overlay / preview (default)"),
                    json_bare(),
                ],
            ),
        ],
    )
}

fn recall_group() -> Cmd {
    let bare = |name: &'static str| leaf(name, "", vec![], vec![root_bare(), json_bare()]);
    group(
        "recall",
        "Discover (recall run), inspect, validate, activate, or index SCHEMA 2.0 recall.",
        vec![
            leaf(
                "run",
                "Discover concepts (tool). Agent protocol is path recall + B17 card.",
                vec![arg("query", "QUERY")],
                vec![
                    root_opt(),
                    opt("--limit", "limit").ty(Ty::Int).default("10").show_default().help("max hits"),
                    opt("--engine", "engine").ty(Ty::Choice(ENGINES, false)).help(
                        "override the preferred engine (ATLAS_RECALL_ENGINE, atlas-mesh.json recall.engine, SCHEMA query.search_engine); nanograph: optional, macOS arm64, falls back to bm25",
                    ),
                    json(),
                    flag("--include-exits", "include_exits")
                        .help("include kva/status terminated|deprecated|superseded (also via kva:terminated)"),
                    flag("--include-archived", "include_archived").help(
                        "also search closed JDex IDs and XX.09 Archive/ content (raw evidence and staging are never searched)",
                    ),
                    opt("--fleet-policy", "fleet_policy").help(
                        "explicit fleet policy source (file or atlas:// URI); JDex policy findings never block recall",
                    ),
                    opt("--profile", "profile").help("request-scoped SCHEMA 2.0 recall profile"),
                    flag("--allow-partial", "allow_partial")
                        .help("SCHEMA 2.0: return incomplete corpus results (exit 1)"),
                    opt("--scope", "scope").ty(Ty::Choice(&["store", "mesh"], false)).help(
                        "store (default) or mesh: every Atlas in this project's atlas-mesh.json, fused with tiered RRF (atlas-mesh.json recall.scope)",
                    ),
                    opt("--rrf-k", "rrf_k").metavar("N").help(
                        "mesh scope only: RRF k, an integer 1-1000 (atlas-mesh.json recall.rrf_k; default 60)",
                    ),
                ],
            ),
            bare("profiles"),
            bare("show"),
            bare("status"),
            leaf(
                "validate",
                "",
                vec![],
                vec![root_bare(), opt("--config", "config").help("recall JSON file"), json_bare()],
            ),
            leaf(
                "activate",
                "",
                vec![],
                vec![
                    opt("--profile", "profile").default("atlas:ranked").show_default(),
                    root_bare(),
                    json_bare(),
                ],
            ),
            bare("disable"),
            group(
                "index",
                "Deprecated: use `atlas index`.",
                vec![leaf(
                    "build",
                    "Deprecated alias of `atlas index build` (removal after 0.14.x).",
                    vec![],
                    vec![root_bare(), json_bare()],
                )],
            ),
        ],
    )
}

fn index_group() -> Cmd {
    let iroot = || opt("--root", "root").help(INDEX_ROOT_HELP);
    let store = || opt("--store", "store").help(STORE_HELP);
    group(
        "index",
        "Manage the preferred recall engine (grep|bm25|nanograph) and its indexes.",
        vec![
            leaf(
                "set",
                "Write recall.engine for one store (default: the store at --root) or the project default.",
                vec![arg("engine", "grep|bm25|nanograph")],
                vec![
                    iroot(),
                    store(),
                    flag("--default", "default").help("set the default for all Atlases in the project"),
                    flag("--build", "build").help("build or refresh the affected indexes now"),
                    json(),
                ],
            ),
            leaf(
                "unset",
                "Remove recall.engine (index files are left in place).",
                vec![],
                vec![
                    iroot(),
                    store(),
                    flag("--default", "default").help("remove the project-wide default"),
                    json(),
                ],
            ),
            leaf(
                "show",
                "Configured values per level, winning engine, effective engine and index freshness for one store.",
                vec![],
                vec![iroot(), store(), json()],
            ),
            leaf(
                "status",
                "Every store in the project: configured and effective engine, freshness, index directory.",
                vec![],
                vec![iroot(), json()],
            ),
            leaf(
                "build",
                "Build or refresh the index for the effective engine (exit 1 when any build failed).",
                vec![],
                vec![
                    iroot(),
                    store(),
                    flag("--all", "all_stores").help("every mounted store in the project"),
                    flag("--force", "force").help("rebuild even when the index is fresh"),
                    json(),
                ],
            ),
        ],
    )
}

fn graph_group() -> Cmd {
    let partial = || flag("--allow-partial", "allow_partial").help(PARTIAL_HELP);
    let exits = || flag("--include-exits", "include_exits").help(EXITS_HELP);
    group(
        "graph",
        "Structural lookups over relates_to and frontmatter (read-only; no index required).",
        vec![
            leaf(
                "nodes",
                "Pages whose frontmatter matches every --where.",
                vec![],
                vec![
                    root_opt(),
                    opt("--where", "where")
                        .multiple()
                        .help("field=value on top-level frontmatter (repeatable, ANDed)"),
                    opt("--path", "path_prefix").help("store-relative path prefix"),
                    exits(),
                    opt("--limit", "limit")
                        .ty(Ty::IntRange(Some(1), None))
                        .help("max nodes (at least 1)"),
                    partial(),
                    json(),
                ],
            ),
            leaf(
                "edges",
                "relates_to edges in authored direction, unresolved ones included.",
                vec![],
                vec![
                    root_opt(),
                    opt("--from", "from_page").help("edges authored by this page"),
                    opt("--to", "to_page").help("edges targeting this path"),
                    flag("--all", "all_edges").help("every edge in the store"),
                    opt("--kind", "kinds").multiple().help("relation kind (repeatable)"),
                    exits(),
                    partial(),
                    json(),
                ],
            ),
            leaf(
                "neighbours",
                "Bounded breadth-first neighbourhood of PAGE.",
                vec![arg("page", "PAGE")],
                vec![
                    root_opt(),
                    opt("--kind", "kinds")
                        .multiple()
                        .help("traverse only this relation kind (repeatable)"),
                    opt("--direction", "direction")
                        .ty(Ty::Choice(&["in", "out", "both"], true))
                        .default("both")
                        .show_default(),
                    opt("--hops", "hops")
                        .ty(Ty::IntRange(Some(1), Some(3)))
                        .default("1")
                        .show_default()
                        .help("1..3"),
                    opt("--where", "where")
                        .multiple()
                        .help("filter returned nodes (traversal passes through)"),
                    opt("--max-nodes", "max_nodes")
                        .ty(Ty::IntRange(Some(1), None))
                        .default("200")
                        .show_default(),
                    opt("--max-edges", "max_edges")
                        .ty(Ty::IntRange(Some(1), None))
                        .default("500")
                        .show_default(),
                    exits(),
                    partial(),
                    opt("--driver", "driver")
                        .ty(Ty::Choice(&["native", "nanograph"], true))
                        .default("native")
                        .show_default()
                        .help("traversal driver (nanograph: optional, macOS arm64, falls back to native)"),
                    json(),
                ],
            ),
            leaf(
                "drivers",
                "Driver registry, platform matrix and what this machine can use.",
                vec![],
                vec![root_opt(), json()],
            ),
            leaf(
                "export",
                "Deterministic graph export (graph.json, or nanograph schema.pg + seed.jsonl).",
                vec![],
                vec![
                    root_opt(),
                    opt("--format", "fmt")
                        .ty(Ty::Choice(&["json", "nanograph"], true))
                        .required(),
                    opt("--out", "out")
                        .required()
                        .help("output directory outside the store"),
                    partial(),
                    json(),
                ],
            ),
        ],
    )
}

fn ingest_cmd() -> Cmd {
    leaf(
        "ingest",
        "Admit a source as an SGM(R) raw capture (receipt, LFS payloads, one local commit).",
        vec![opt_arg("source", "SOURCE", None)],
        vec![
            root_opt(),
            opt("--dir", "folder").help("store-relative folder for the envelope"),
            opt("--slug", "slug").help("envelope slug ([a-z0-9-])"),
            opt("--date", "date").help("capture date YYYY-MM-DD (default: today, UTC)"),
            opt("--title", "title").help("envelope title (descriptive frontmatter)"),
            opt("--origin", "origin").ty(Ty::Choice(&["internal", "third-party", "user", "derived"], true)),
            opt("--description", "description"),
            opt("--sensitivity", "sensitivity")
                .ty(Ty::Choice(&["public", "internal", "restricted"], true))
                .default("internal"),
            opt("--media-type", "media_type"),
            opt("--source-uri", "source_uri"),
            opt("--bundle", "bundle").help("pre-admitted bundle directory (envelope, pointers, receipt)"),
            opt("--lfs-objects", "lfs_objects").help("LFS object directory for --bundle payloads"),
            opt("--admission-cmd", "admission_cmd")
                .help("admission command (default: $ATLAS_RAW_ADMISSION_CMD or atlas-raw-admission)"),
            opt("--policy", "policy").help("admission policy JSON"),
            opt("--signing-key", "signing_key").help("admission signing key (held by the admission service)"),
            opt("--public-key", "public_key"),
            opt("--audit-log", "audit_log"),
            opt("--quota-approvals", "quota_approvals"),
            opt("--policy-version", "policy_version"),
            opt("--large-object-approval-ref-id", "approval_ref"),
            opt("--allowed-signers", "allowed_signers").help("verify the receipt signature with ssh-keygen -Y verify"),
            opt("--link", "link").help("memory page to receive a derived_from edge"),
            flag("--no-commit", "no_commit").help("stage instead of committing"),
            json_bare(),
        ],
    )
}

fn evidence_group() -> Cmd {
    let mut g = group(
        "evidence",
        "Bounded, integrity-checked raw evidence (default: <memory-path> --edge N --max-tokens CAP).",
        vec![
            leaf(
                "show",
                "",
                vec![arg("page", "PAGE")],
                vec![
                    opt("--edge", "edge").ty(Ty::Int),
                    opt("--max-tokens", "max_tokens").ty(Ty::Int),
                    root_bare(),
                    flag("--fetch", "fetch").help("permit download of the single LFS object this edge needs"),
                    json_bare(),
                ],
            ),
            leaf(
                "selector",
                "Print a ready-to-paste derived_from edge with target_hash and quote_hash.",
                vec![arg("raw_path", "RAW_PATH")],
                vec![
                    opt("--lines", "lines").help("A-B (1-based, inclusive)"),
                    opt("--pages", "pages").help("P-Q (requires extraction.page_map)"),
                    opt("--heading", "heading"),
                    root_bare(),
                    json_bare(),
                ],
            ),
            leaf(
                "inspect",
                "Envelope, payloads, receipt (and signature) and provenance backlinks of one capture.",
                vec![arg("raw_path", "RAW_PATH")],
                vec![root_bare(), opt("--allowed-signers", "allowed_signers"), json_bare()],
            ),
            leaf(
                "verify",
                "Verify every envelope, payload, receipt and provenance edge in the store.",
                vec![],
                vec![
                    root_bare(),
                    flag("--verify-payloads", "verify_payloads"),
                    opt("--allowed-signers", "allowed_signers"),
                    json_bare(),
                ],
            ),
        ],
    );
    g.default_sub = Some("show");
    g
}

fn jdex_group() -> Cmd {
    group(
        "jdex",
        "JDex capability: migration, compliance, archival and rule checks.",
        vec![
            leaf(
                "migrate",
                "Plan (--dry-run), apply, publish or roll back a JDex migration.",
                vec![],
                vec![
                    root_bare(),
                    flag("--dry-run", "dry_run"),
                    opt("--apply", "apply_plan").help("plan.json from --dry-run"),
                    opt("--publish", "publish").help("migration receipt (or id)"),
                    opt("--rollback", "rollback").help("migration receipt (or id)"),
                    opt("--jdex", "draft").help("draft jdex.md registry"),
                    opt("--mapping", "mapping").help("mapping JSONL: {src, id|inbox|triage|to, legacy?}"),
                    opt("--out", "out").help("plan directory outside the store"),
                    opt("--approved-by", "approved_by"),
                    opt("--staging", "staging").help("staging directory outside the store"),
                    flag("--local-only", "local_only"),
                    opt("--fleet-policy", "fleet_policy"),
                    opt("--now", "now"),
                    json_bare(),
                ],
            ),
            leaf(
                "compliance",
                "Per-store JDex compliance (exit 0 ok, 1 pending, 2 required/regression/unknown, 3 usage).",
                vec![],
                vec![
                    root_bare(),
                    opt("--fleet", "fleet").help("authoritative fleet inventory"),
                    opt("--checkouts", "checkouts").help("directory holding store checkouts"),
                    opt("--fleet-policy", "fleet_policy"),
                    flag("--fleet-compliance", "fleet_compliance")
                        .help("JDEX-POLICY-UNKNOWN is critical (always on with --fleet)"),
                    opt("--now", "now"),
                    flag("--attest", "attest").help("content-free attestation (no paths, no titles)"),
                    json_bare(),
                ],
            ),
            leaf(
                "check",
                "Run the JDex rules (check-index, check-tree --mode live, inbox-age).",
                vec![],
                vec![
                    root_bare(),
                    opt("--fleet-policy", "fleet_policy"),
                    opt("--now", "now"),
                    json_bare(),
                ],
            ),
            leaf(
                "verify",
                "Verify a migration receipt against the store (redirects, raw bytes, compile).",
                vec![arg("receipt", "RECEIPT")],
                vec![root_bare(), json_bare()],
            ),
            leaf(
                "archive",
                "Archive: whole-ID closure (--close) or partial archival of <path> into XX.09 Archive/YYYY/.",
                vec![opt_arg("target", "TARGET", None)],
                vec![
                    opt("--close", "close_id").help("whole-ID closure: mark AC.ID closed (zero path churn)"),
                    opt("--year", "year").help("archive year folder (default: --now year)"),
                    root_bare(),
                    opt("--now", "now"),
                    flag("--dry-run", "dry_run"),
                    flag("--no-commit", "no_commit"),
                    json_bare(),
                ],
            ),
        ],
    )
}
