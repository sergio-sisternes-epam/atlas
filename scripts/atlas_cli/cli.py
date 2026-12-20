from __future__ import annotations

import click

from . import __version__
from .commands import init as cmd_init
from .commands import migrate as cmd_migrate
from .commands import memory_migrate as cmd_memory_migrate
from .commands import promote as cmd_promote
from .commands import search as cmd_search
from .commands import validate as cmd_validate
from .commands import idcmd as cmd_id
from .commands import mount as cmd_mount
from .commands import resolve as cmd_resolve
from .commands import authcmd as cmd_auth
from .commands import schema_cmd as cmd_schema
from .commands import recall as cmd_recall
from .commands import index as cmd_index
from .commands import graph as cmd_graph
from .commands import storecmd as cmd_store
from .commands import ingest as cmd_ingest
from .commands import evidence as cmd_evidence
from .commands import mv as cmd_mv
from .commands import jdex_cmd as cmd_jdex


@click.group(
    context_settings={"help_option_names": ["-h", "--help"]},
    epilog="Exit: 0 ok/non-blocking dependency warnings · 1 actionable warnings · 2 critical",
)
@click.version_option(__version__, prog_name="atlas")
def main() -> None:
    """Atlas CLI — lean deterministic gates for OKF v0.2 knowledge substrates."""


@main.command("validate")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
@click.option("--type", "type_name", default=None, help="focus page walk on this frontmatter type")
@click.option("--path", "path_prefix", default=None, help="focus page walk on this store-relative prefix")
@click.option(
    "--dry-run",
    "dry_run",
    is_flag=True,
    help="report findings only; never write mesh.json or publish the recall index",
)
@click.option(
    "--verify-payloads",
    is_flag=True,
    help="stream every referenced LFS object and inline body and verify SHA-256 and size (default: pointers only, no downloads)",
)
@click.option("--fleet-policy", "fleet_policy", default=None, help="fleet policy source (file or atlas:// URI); overrides ATLAS_FLEET_POLICY and the host binding")
@click.option("--fleet-compliance", is_flag=True, help="fleet reporting mode: JDEX-POLICY-UNKNOWN is critical")
@click.option("--migration-check", is_flag=True, help="verify cross-store references after moves (JDEX-LINK-UNRESOLVED)")
@click.option("--now", "now", default=None, help="deterministic clock (RFC 3339) for enforcement and inbox-age decisions")
def validate_cmd(
    root: str | None,
    as_json: bool,
    type_name: str | None,
    path_prefix: str | None,
    dry_run: bool,
    verify_payloads: bool,
    fleet_policy: str | None,
    fleet_compliance: bool,
    migration_check: bool,
    now: str | None,
) -> None:
    """Hard gate: SCHEMA contract, staging empty, OKF type, links, page contract."""
    raise SystemExit(
        cmd_validate.run(
            root,
            as_json,
            type_name,
            path_prefix,
            dry_run,
            verify_payloads=verify_payloads,
            fleet_policy=fleet_policy,
            fleet_compliance=fleet_compliance,
            migration_check=migration_check,
            now=now,
        )
    )


@main.command("compile")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
@click.option("--type", "type_name", default=None, help="focus page walk on this frontmatter type")
@click.option("--path", "path_prefix", default=None, help="focus page walk on this store-relative prefix")
@click.option(
    "--dry-run",
    "dry_run",
    is_flag=True,
    help="report findings only; never write mesh.json or publish the recall index",
)
@click.option(
    "--verify-payloads",
    is_flag=True,
    help="stream every referenced LFS object and inline body and verify SHA-256 and size (default: pointers only, no downloads)",
)
@click.option("--fleet-policy", "fleet_policy", default=None, help="fleet policy source (file or atlas:// URI); overrides ATLAS_FLEET_POLICY and the host binding")
@click.option("--fleet-compliance", is_flag=True, help="fleet reporting mode: JDEX-POLICY-UNKNOWN is critical")
@click.option("--migration-check", is_flag=True, help="verify cross-store references after moves (JDEX-LINK-UNRESOLVED)")
@click.option("--now", "now", default=None, help="deterministic clock (RFC 3339) for enforcement and inbox-age decisions")
def compile_cmd(
    root: str | None,
    as_json: bool,
    type_name: str | None,
    path_prefix: str | None,
    dry_run: bool,
    verify_payloads: bool,
    fleet_policy: str | None,
    fleet_compliance: bool,
    migration_check: bool,
    now: str | None,
) -> None:
    """Alias for validate (compile success = validate green + staging empty)."""
    raise SystemExit(
        cmd_validate.run(
            root,
            as_json,
            type_name,
            path_prefix,
            dry_run,
            verify_payloads=verify_payloads,
            fleet_policy=fleet_policy,
            fleet_compliance=fleet_compliance,
            migration_check=migration_check,
            now=now,
        )
    )


@main.command("id")
@click.argument("pointer")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def id_cmd(pointer: str, as_json: bool) -> None:
    """Normalise a pointer to a scheme-free atlas-id (host/org/repo)."""
    raise SystemExit(cmd_id.run(pointer, as_json))


@main.command("auth")
@click.argument("action", default="login", required=False)
@click.option("--host", default="github.com", show_default=True)
@click.option("--org", default=None, help="optional org override grain")
@click.option("--ssh", is_flag=True)
@click.option("--json", "as_json", is_flag=True)
def auth_cmd(action: str, host: str, org: str | None, ssh: bool, as_json: bool) -> None:
    """login | list | logout | status. Records host/backend only, never a PAT."""
    raise SystemExit(cmd_auth.run(action, host, ssh, as_json, org))


@main.command("mount")
@click.argument("source")
@click.option("--ref", default=None, help="branch or tag to check out")
@click.option("--target", default=None, help="override mount path")
@click.option("--ssh", is_flag=True, help="use SSH remote")
@click.option("--cwd", "start", default=None, help="project directory")
@click.option("--json", "as_json", is_flag=True)
def mount_cmd(
    source: str,
    ref: str | None,
    target: str | None,
    ssh: bool,
    start: str | None,
    as_json: bool,
) -> None:
    """Mount a git-backed Atlas in-repo; default: .atlas/<id>/."""
    raise SystemExit(cmd_mount.run(source, ref, target, ssh, start, as_json))


@main.command("resolve")
@click.argument("pointer")
@click.option("--cwd", "start", default=None, help="project directory")
@click.option("--json", "as_json", is_flag=True)
def resolve_cmd(pointer: str, start: str | None, as_json: bool) -> None:
    """Map an id to the mount root, or a page URI to a file."""
    raise SystemExit(cmd_resolve.run(pointer, start, as_json))


@main.command("init")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option(
    "--force",
    is_flag=True,
    help="overwrite existing CONTRACT.json (and remove a stale SCHEMA.json after the new file is written)",
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
@click.option(
    "--schema-version",
    "schema_version",
    default="1.0",
    show_default=True,
    help="SCHEMA envelope version (1.0 stays current behaviour; 2.0 adds disabled recall)",
)
def init_cmd(root: str | None, force: bool, as_json: bool, schema_version: str) -> None:
    """Write a first CONTRACT.json and default templates."""
    raise SystemExit(cmd_init.run(root, force, as_json, schema_version))


@main.group("store")
def store_group() -> None:
    """Shared (consumer atlas branch) or dedicated (separate repo) storage."""


@store_group.command("init")
@click.option(
    "--strategy",
    type=click.Choice(["shared", "dedicated"], case_sensitive=False),
    default="shared",
    show_default=True,
)
@click.option("--remote", default=None, help="git URL; shared defaults to consumer origin")
@click.option("--ssh", is_flag=True)
@click.option("--cwd", "start", default=None, help="project directory")
@click.option("--json", "as_json", is_flag=True)
@click.option(
    "--schema-version",
    "schema_version",
    default="1.0",
    show_default=True,
)
def store_init_cmd(
    strategy: str,
    remote: str | None,
    ssh: bool,
    start: str | None,
    as_json: bool,
    schema_version: str,
) -> None:
    """Bootstrap a store. Default strategy is shared. Never creates a host repo."""
    raise SystemExit(cmd_store.run_init(strategy.lower(), remote, start, ssh, as_json, schema_version))


@store_group.command("rehost")
@click.option(
    "--destination-strategy",
    "destination_strategy",
    type=click.Choice(["shared", "dedicated"], case_sensitive=False),
    required=True,
)
@click.option("--remote", default=None, help="existing dedicated remote (required when destination is dedicated)")
@click.option("--id", "atlas_id", default=None, help="source store id (default: sole mesh row)")
@click.option("--ssh", is_flag=True)
@click.option("--cwd", "start", default=None)
@click.option("--json", "as_json", is_flag=True)
def store_rehost_cmd(
    destination_strategy: str,
    remote: str | None,
    atlas_id: str | None,
    ssh: bool,
    start: str | None,
    as_json: bool,
) -> None:
    """Move store history between shared and dedicated. Does not import pages."""
    raise SystemExit(
        cmd_store.run_rehost(destination_strategy.lower(), remote, atlas_id, start, ssh, as_json)
    )


@main.command("migrate")
@click.argument("source")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option(
    "--into",
    default=None,
    help="staging directory name (default from SCHEMA or 'staging')",
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def migrate_cmd(
    source: str,
    root: str | None,
    into: str | None,
    as_json: bool,
) -> None:
    """Copy external/old content into staging/ only (no compile)."""
    raise SystemExit(cmd_migrate.run(root, source, into, as_json))


@main.command("memory-migrate")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option(
    "--operation",
    required=True,
    type=click.Choice(["assess", "inventory", "apply"]),
    help=(
        "assess/inventory write nothing; apply rewrites a pre-beta contract or an empty "
        "unstamped full beta.2 init, or restamps a current store with --batch restamp"
    ),
)
@click.option(
    "--batch",
    default=None,
    help=(
        "explicit batch token for apply: 'contract-file' (pre-beta or empty beta.2 "
        "init -> CONTRACT.json stamped 0.13.0) or 'restamp' (current CONTRACT.json "
        "stamped 0.13.0-beta.3/beta.4/beta.7 -> 0.13.0; atlas_release only)"
    ),
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def memory_migrate_cmd(
    root: str | None,
    operation: str,
    batch: str | None,
    as_json: bool,
) -> None:
    """Pre-beta -> 0.13.0 contract-file migration and opt-in restamp (path memory-migrate)."""
    raise SystemExit(cmd_memory_migrate.run(root, operation, batch, as_json))


@main.command("promote")
@click.argument("staging_file")
@click.option(
    "--to",
    "to_path",
    required=True,
    help="target path relative to atlas root, e.g. decisions/foo.md",
)
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option(
    "--type",
    "type_hint",
    default=None,
    help="template type hint, e.g. experience | decision",
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def promote_cmd(
    staging_file: str,
    to_path: str,
    root: str | None,
    type_hint: str | None,
    as_json: bool,
) -> None:
    """Scaffold staging file into durable page; agent finishes claims/links."""
    raise SystemExit(
        cmd_promote.run(root, staging_file, to_path, type_hint, as_json)
    )


@main.group("schema")
def schema_group() -> None:
    """Create, install, or uninstall SCHEMA overlays (CLI is the only writer)."""


@schema_group.command("new")
@click.argument("cid")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--claim", "claims", multiple=True, help="claimed folder prefix (repeatable)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def schema_new_cmd(cid: str, root: str | None, claims: tuple[str, ...], as_json: bool) -> None:
    """Start a project-local overlay under schema.d/<id>.json."""
    raise SystemExit(cmd_schema.run_new(cid, root, claims, as_json))


@schema_group.command("install")
@click.argument("source")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--force", is_flag=True, help="overwrite existing overlay (required if required-keys changed)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def schema_install_cmd(source: str, root: str | None, force: bool, as_json: bool) -> None:
    """Copy a skill or file overlay into schema.d/."""
    raise SystemExit(cmd_schema.run_install(source, root, force, as_json))


@schema_group.command("uninstall")
@click.argument("cid")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def schema_uninstall_cmd(cid: str, root: str | None, as_json: bool) -> None:
    """Remove an overlay and receipt-listed CLI writes. Does not delete later pages."""
    raise SystemExit(cmd_schema.run_uninstall(cid, root, as_json))


@schema_group.command("memory-rung")
@click.option(
    "--set",
    "rung",
    required=True,
    type=click.Choice(["info", "warn", "error"]),
    help="memory.rung severity for legacy_document/missing_gist/gist_parent/frame_members",
)
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def schema_memory_rung_cmd(rung: str, root: str | None, as_json: bool) -> None:
    """Write SCHEMA.memory.rung (the only writer of that block)."""
    raise SystemExit(cmd_schema.run_memory_rung(rung, root, as_json))


@schema_group.command("upgrade")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--to", "to_version", default="2.0", show_default=True)
@click.option(
    "--apply/--dry-run",
    "apply_upgrade",
    default=False,
    help="write SCHEMA 2.0 and compatibility overlay / preview (default)",
)
@click.option("--json", "as_json", is_flag=True)
def schema_upgrade_cmd(
    root: str | None,
    to_version: str,
    apply_upgrade: bool,
    as_json: bool,
) -> None:
    """Upgrade SCHEMA 1.0 to 2.0. Does not enable recall."""
    raise SystemExit(cmd_schema.run_upgrade(root, apply_upgrade, as_json, to_version))


@main.group("recall")
def recall_group() -> None:
    """Discover (recall run), inspect, validate, activate, or index SCHEMA 2.0 recall."""


@recall_group.command("run")
@click.argument("query")
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--limit", default=10, show_default=True, help="max hits")
@click.option(
    "--engine",
    type=click.Choice(["grep", "bm25", "nanograph"], case_sensitive=False),
    default=None,
    help="override the preferred engine (ATLAS_RECALL_ENGINE, atlas-mesh.json recall.engine, SCHEMA query.search_engine); nanograph: optional, macOS arm64, falls back to bm25",
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
@click.option(
    "--include-exits",
    is_flag=True,
    help="include kva/status terminated|deprecated|superseded (also via kva:terminated)",
)
@click.option(
    "--include-archived",
    is_flag=True,
    help="also search closed JDex IDs and XX.09 Archive/ content (raw evidence and staging are never searched)",
)
@click.option(
    "--fleet-policy",
    "fleet_policy",
    default=None,
    help="explicit fleet policy source (file or atlas:// URI); JDex policy findings never block recall",
)
@click.option("--profile", default=None, help="request-scoped SCHEMA 2.0 recall profile")
@click.option(
    "--allow-partial",
    is_flag=True,
    help="SCHEMA 2.0: return incomplete corpus results (exit 1)",
)
@click.option(
    "--scope",
    type=click.Choice(["store", "mesh"], case_sensitive=False),
    default=None,
    help="store (default) or mesh: every Atlas in this project's atlas-mesh.json, fused with tiered RRF (atlas-mesh.json recall.scope)",
)
@click.option(
    "--rrf-k",
    "rrf_k",
    default=None,
    metavar="N",
    help="mesh scope only: RRF k, an integer 1-1000 (atlas-mesh.json recall.rrf_k; default 60)",
)
def recall_run_cmd(
    query: str,
    root: str | None,
    limit: int,
    engine: str | None,
    as_json: bool,
    include_exits: bool,
    include_archived: bool,
    fleet_policy: str | None,
    profile: str | None,
    allow_partial: bool,
    scope: str | None,
    rrf_k: str | None,
) -> None:
    """Discover concepts (tool). Agent protocol is path recall + B17 card."""
    _ = fleet_policy  # accepted for contract parity; policy never blocks recall (cli-contracts 2.6)
    raise SystemExit(
        cmd_search.run_scoped(
            root, query, limit, as_json, engine, include_exits, profile, allow_partial, scope, rrf_k, include_archived
        )
    )


@recall_group.command("profiles")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_profiles_cmd(root: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_profiles(root, as_json))


@recall_group.command("show")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_show_cmd(root: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_show(root, as_json))


@recall_group.command("status")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_status_cmd(root: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_status(root, as_json))


@recall_group.command("validate")
@click.option("--root", default=None)
@click.option("--config", default=None, help="recall JSON file")
@click.option("--json", "as_json", is_flag=True)
def recall_validate_cmd(root: str | None, config: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_validate(root, config, as_json))


@recall_group.command("activate")
@click.option("--profile", default="atlas:ranked", show_default=True)
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_activate_cmd(profile: str, root: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_activate(root, profile, as_json))


@recall_group.command("disable")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_disable_cmd(root: str | None, as_json: bool) -> None:
    raise SystemExit(cmd_recall.run_disable(root, as_json))


@recall_group.group("index")
def recall_index_group() -> None:
    """Deprecated: use `atlas index`."""


@recall_index_group.command("build")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def recall_index_build_cmd(root: str | None, as_json: bool) -> None:
    """Deprecated alias of `atlas index build` (removal after 0.14.x)."""
    raise SystemExit(cmd_recall.run_index_build(root, as_json))


_ENGINE_ARG = "grep|bm25|nanograph"
_STORE_HELP = "atlas id of a store row in the project's atlas-mesh.json (any spelling that normalises to it)"


@main.group("index")
def index_group() -> None:
    """Manage the preferred recall engine (grep|bm25|nanograph) and its indexes."""


@index_group.command("set")
@click.argument("engine", metavar=_ENGINE_ARG)
@click.option("--root", default=None, help="store or project directory (default: cwd)")
@click.option("--store", "store", default=None, help=_STORE_HELP)
@click.option("--default", "default", is_flag=True, help="set the default for all Atlases in the project")
@click.option("--build", is_flag=True, help="build or refresh the affected indexes now")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def index_set_cmd(engine: str, root: str | None, store: str | None, default: bool, build: bool, as_json: bool) -> None:
    """Write recall.engine for one store (default: the store at --root) or the project default."""
    raise SystemExit(cmd_index.run_set(engine, root, store, default, build, as_json))


@index_group.command("unset")
@click.option("--root", default=None, help="store or project directory (default: cwd)")
@click.option("--store", "store", default=None, help=_STORE_HELP)
@click.option("--default", "default", is_flag=True, help="remove the project-wide default")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def index_unset_cmd(root: str | None, store: str | None, default: bool, as_json: bool) -> None:
    """Remove recall.engine (index files are left in place)."""
    raise SystemExit(cmd_index.run_unset(root, store, default, as_json))


@index_group.command("show")
@click.option("--root", default=None, help="store or project directory (default: cwd)")
@click.option("--store", "store", default=None, help=_STORE_HELP)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def index_show_cmd(root: str | None, store: str | None, as_json: bool) -> None:
    """Configured values per level, winning engine, effective engine and index freshness for one store."""
    raise SystemExit(cmd_index.run_show(root, store, as_json))


@index_group.command("status")
@click.option("--root", default=None, help="store or project directory (default: cwd)")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def index_status_cmd(root: str | None, as_json: bool) -> None:
    """Every store in the project: configured and effective engine, freshness, index directory."""
    raise SystemExit(cmd_index.run_status(root, as_json))


@index_group.command("build")
@click.option("--root", default=None, help="store or project directory (default: cwd)")
@click.option("--store", "store", default=None, help=_STORE_HELP)
@click.option("--all", "all_stores", is_flag=True, help="every mounted store in the project")
@click.option("--force", is_flag=True, help="rebuild even when the index is fresh")
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def index_build_cmd(root: str | None, store: str | None, all_stores: bool, force: bool, as_json: bool) -> None:
    """Build or refresh the index for the effective engine (exit 1 when any build failed)."""
    raise SystemExit(cmd_index.run_build(root, store, all_stores, force, as_json))


@main.group("graph")
def graph_group() -> None:
    """Structural lookups over relates_to and frontmatter (read-only; no index required)."""


_ROOT_HELP = "Atlas store root (default: cwd)"
_PARTIAL_HELP = "report an incomplete corpus (exit 1) instead of failing on projection errors"
_EXITS_HELP = "include kva/status terminated|deprecated|superseded pages"


@graph_group.command("nodes")
@click.option("--root", default=None, help=_ROOT_HELP)
@click.option("--where", "where", multiple=True, help="field=value on top-level frontmatter (repeatable, ANDed)")
@click.option("--path", "path_prefix", default=None, help="store-relative path prefix")
@click.option("--include-exits", is_flag=True, help=_EXITS_HELP)
# min=1: 0 has no documented meaning for nodes and would only return an empty list.
@click.option("--limit", type=click.IntRange(min=1), default=None, help="max nodes (at least 1)")
@click.option("--allow-partial", is_flag=True, help=_PARTIAL_HELP)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def graph_nodes_cmd(
    root: str | None,
    where: tuple[str, ...],
    path_prefix: str | None,
    include_exits: bool,
    limit: int | None,
    allow_partial: bool,
    as_json: bool,
) -> None:
    """Pages whose frontmatter matches every --where."""
    raise SystemExit(
        cmd_graph.run_nodes(root, where, path_prefix, include_exits, limit, allow_partial, as_json)
    )


@graph_group.command("edges")
@click.option("--root", default=None, help=_ROOT_HELP)
@click.option("--from", "from_page", default=None, help="edges authored by this page")
@click.option("--to", "to_page", default=None, help="edges targeting this path")
@click.option("--all", "all_edges", is_flag=True, help="every edge in the store")
@click.option("--kind", "kinds", multiple=True, help="relation kind (repeatable)")
@click.option("--include-exits", is_flag=True, help=_EXITS_HELP)
@click.option("--allow-partial", is_flag=True, help=_PARTIAL_HELP)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def graph_edges_cmd(
    root: str | None,
    from_page: str | None,
    to_page: str | None,
    all_edges: bool,
    kinds: tuple[str, ...],
    include_exits: bool,
    allow_partial: bool,
    as_json: bool,
) -> None:
    """relates_to edges in authored direction, unresolved ones included."""
    raise SystemExit(
        cmd_graph.run_edges(
            root, from_page, to_page, all_edges, kinds, include_exits, allow_partial, as_json
        )
    )


@graph_group.command("neighbours")
@click.argument("page")
@click.option("--root", default=None, help=_ROOT_HELP)
@click.option("--kind", "kinds", multiple=True, help="traverse only this relation kind (repeatable)")
@click.option(
    "--direction",
    type=click.Choice(["in", "out", "both"]),
    default="both",
    show_default=True,
)
@click.option("--hops", type=click.IntRange(min=1, max=3), default=1, show_default=True, help="1..3")
@click.option("--where", "where", multiple=True, help="filter returned nodes (traversal passes through)")
@click.option("--max-nodes", type=click.IntRange(min=1), default=200, show_default=True)
@click.option("--max-edges", type=click.IntRange(min=1), default=500, show_default=True)
@click.option("--include-exits", is_flag=True, help=_EXITS_HELP)
@click.option("--allow-partial", is_flag=True, help=_PARTIAL_HELP)
@click.option(
    "--driver",
    type=click.Choice(["native", "nanograph"]),
    default="native",
    show_default=True,
    help="traversal driver (nanograph: optional, macOS arm64, falls back to native)",
)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def graph_neighbours_cmd(
    page: str,
    root: str | None,
    kinds: tuple[str, ...],
    direction: str,
    hops: int,
    where: tuple[str, ...],
    max_nodes: int,
    max_edges: int,
    include_exits: bool,
    allow_partial: bool,
    driver: str,
    as_json: bool,
) -> None:
    """Bounded breadth-first neighbourhood of PAGE."""
    raise SystemExit(
        cmd_graph.run_neighbours(
            root, page, kinds, direction, hops, where, max_nodes, max_edges,
            include_exits, allow_partial, as_json, driver,
        )
    )


@graph_group.command("drivers")
@click.option("--root", default=None, help=_ROOT_HELP)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def graph_drivers_cmd(root: str | None, as_json: bool) -> None:
    """Driver registry, platform matrix and what this machine can use."""
    raise SystemExit(cmd_graph.run_drivers(root, as_json))


@graph_group.command("export")
@click.option("--root", default=None, help=_ROOT_HELP)
@click.option("--format", "fmt", type=click.Choice(["json", "nanograph"]), required=True)
@click.option("--out", "out", required=True, help="output directory outside the store")
@click.option("--allow-partial", is_flag=True, help=_PARTIAL_HELP)
@click.option("--json", "as_json", is_flag=True, help="machine-readable output")
def graph_export_cmd(
    root: str | None, fmt: str, out: str, allow_partial: bool, as_json: bool
) -> None:
    """Deterministic graph export (graph.json, or nanograph schema.pg + seed.jsonl)."""
    raise SystemExit(cmd_graph.run_export(root, fmt, out, allow_partial, as_json))



# ---------------------------------------------------------------- v0.15.0 (contract 0.14.0)


@main.command("ingest")
@click.argument("source", required=False)
@click.option("--root", default=None, help="Atlas store root (default: cwd)")
@click.option("--dir", "folder", default=None, help="store-relative folder for the envelope")
@click.option("--slug", default=None, help="envelope slug ([a-z0-9-])")
@click.option("--date", default=None, help="capture date YYYY-MM-DD (default: today, UTC)")
@click.option("--title", default=None, help="envelope title (descriptive frontmatter)")
@click.option("--origin", type=click.Choice(["internal", "third-party", "user", "derived"]), default=None)
@click.option("--description", default=None)
@click.option("--sensitivity", type=click.Choice(["public", "internal", "restricted"]), default="internal")
@click.option("--media-type", default=None)
@click.option("--source-uri", default=None)
@click.option("--bundle", default=None, help="pre-admitted bundle directory (envelope, pointers, receipt)")
@click.option("--lfs-objects", default=None, help="LFS object directory for --bundle payloads")
@click.option("--admission-cmd", default=None, help="admission command (default: $ATLAS_RAW_ADMISSION_CMD or atlas-raw-admission)")
@click.option("--policy", default=None, help="admission policy JSON")
@click.option("--signing-key", default=None, help="admission signing key (held by the admission service)")
@click.option("--public-key", default=None)
@click.option("--audit-log", default=None)
@click.option("--quota-approvals", default=None)
@click.option("--policy-version", default=None)
@click.option("--large-object-approval-ref-id", "approval_ref", default=None)
@click.option("--allowed-signers", default=None, help="verify the receipt signature with ssh-keygen -Y verify")
@click.option("--link", default=None, help="memory page to receive a derived_from edge")
@click.option("--no-commit", is_flag=True, help="stage instead of committing")
@click.option("--json", "as_json", is_flag=True)
def ingest_cmd(source: str | None, root: str | None, as_json: bool, **kw) -> None:
    """Admit a source as an SGM(R) raw capture (receipt, LFS payloads, one local commit)."""
    raise SystemExit(cmd_ingest.run(source, root, as_json=as_json, **kw))


class _DefaultGroup(click.Group):
    """``atlas evidence <page> ...`` defaults to the ``show`` subcommand."""

    def resolve_command(self, ctx, args):  # type: ignore[override]
        if args and args[0] not in self.commands and not args[0].startswith("-"):
            args = ["show", *args]
        return super().resolve_command(ctx, args)


@main.group("evidence", cls=_DefaultGroup)
def evidence_group() -> None:
    """Bounded, integrity-checked raw evidence (default: <memory-path> --edge N --max-tokens CAP)."""


@evidence_group.command("show")
@click.argument("page")
@click.option("--edge", type=int, default=None)
@click.option("--max-tokens", type=int, default=None)
@click.option("--root", default=None)
@click.option("--fetch", is_flag=True, help="permit download of the single LFS object this edge needs")
@click.option("--json", "as_json", is_flag=True)
def evidence_show_cmd(page: str, edge: int | None, max_tokens: int | None, root: str | None, fetch: bool, as_json: bool) -> None:
    raise SystemExit(cmd_evidence.show(page, root, edge, max_tokens, fetch, as_json))


@evidence_group.command("selector")
@click.argument("raw_path")
@click.option("--lines", default=None, help="A-B (1-based, inclusive)")
@click.option("--pages", default=None, help="P-Q (requires extraction.page_map)")
@click.option("--heading", default=None)
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def evidence_selector_cmd(raw_path: str, lines: str | None, pages: str | None, heading: str | None, root: str | None, as_json: bool) -> None:
    """Print a ready-to-paste derived_from edge with target_hash and quote_hash."""
    raise SystemExit(cmd_evidence.selector(raw_path, root, lines, pages, heading, as_json))


@evidence_group.command("inspect")
@click.argument("raw_path")
@click.option("--root", default=None)
@click.option("--allowed-signers", default=None)
@click.option("--json", "as_json", is_flag=True)
def evidence_inspect_cmd(raw_path: str, root: str | None, allowed_signers: str | None, as_json: bool) -> None:
    """Envelope, payloads, receipt (and signature) and provenance backlinks of one capture."""
    raise SystemExit(cmd_evidence.inspect(raw_path, root, allowed_signers, as_json))


@evidence_group.command("verify")
@click.option("--root", default=None)
@click.option("--verify-payloads", is_flag=True)
@click.option("--allowed-signers", default=None)
@click.option("--json", "as_json", is_flag=True)
def evidence_verify_cmd(root: str | None, verify_payloads: bool, allowed_signers: str | None, as_json: bool) -> None:
    """Verify every envelope, payload, receipt and provenance edge in the store."""
    raise SystemExit(cmd_evidence.verify(root, verify_payloads, allowed_signers, as_json))


@main.command("mv")
@click.argument("src")
@click.argument("dst")
@click.option("--root", default=None)
@click.option("--dry-run", is_flag=True)
@click.option("--reason", type=click.Choice(["renamed", "archived"]), default="renamed")
@click.option("--restore", is_flag=True, help="return to an address recorded as a redirect source")
@click.option("--no-commit", is_flag=True)
@click.option("--fleet-policy", "fleet_policy", default=None)
@click.option("--now", default=None)
@click.option("--json", "as_json", is_flag=True)
def mv_cmd(src: str, dst: str, root: str | None, dry_run: bool, reason: str, restore: bool, no_commit: bool, fleet_policy: str | None, now: str | None, as_json: bool) -> None:
    """Transactional move with link rewrites and a redirect (one local commit)."""
    raise SystemExit(cmd_mv.run(src, dst, root, dry_run=dry_run, reason=reason, restore=restore, no_commit=no_commit, fleet_policy=fleet_policy, now=now, as_json=as_json))


@main.group("jdex")
def jdex_group() -> None:
    """JDex capability: migration, compliance, archival and rule checks."""


@jdex_group.command("migrate")
@click.option("--root", default=None)
@click.option("--dry-run", is_flag=True)
@click.option("--apply", "apply_plan", default=None, help="plan.json from --dry-run")
@click.option("--publish", "publish", default=None, help="migration receipt (or id)")
@click.option("--rollback", "rollback", default=None, help="migration receipt (or id)")
@click.option("--jdex", "draft", default=None, help="draft jdex.md registry")
@click.option("--mapping", default=None, help="mapping JSONL: {src, id|inbox|triage|to, legacy?}")
@click.option("--out", default=None, help="plan directory outside the store")
@click.option("--approved-by", default=None)
@click.option("--staging", default=None, help="staging directory outside the store")
@click.option("--local-only", is_flag=True)
@click.option("--fleet-policy", "fleet_policy", default=None)
@click.option("--now", default=None)
@click.option("--json", "as_json", is_flag=True)
def jdex_migrate_cmd(root, dry_run, apply_plan, publish, rollback, draft, mapping, out, approved_by, staging, local_only, fleet_policy, now, as_json) -> None:
    """Plan (--dry-run), apply, publish or roll back a JDex migration."""
    modes = [m for m in (apply_plan, publish, rollback) if m] + ([True] if dry_run and not rollback else [])
    if len(modes) != 1:
        click.echo("atlas jdex migrate: choose exactly one of --dry-run, --apply, --publish, --rollback", err=True)
        raise SystemExit(2)
    if rollback:
        raise SystemExit(cmd_jdex.migrate_rollback(rollback, root, dry_run, local_only, now, as_json))
    if apply_plan:
        raise SystemExit(cmd_jdex.migrate_apply(apply_plan, root, approved_by, staging, local_only, now, as_json))
    if publish:
        raise SystemExit(cmd_jdex.migrate_publish(publish, root, local_only, as_json, fleet_policy, now))
    raise SystemExit(cmd_jdex.migrate_dry_run(root, draft, mapping, out, now, local_only, fleet_policy, as_json))


@jdex_group.command("compliance")
@click.option("--root", default=None)
@click.option("--fleet", default=None, help="authoritative fleet inventory")
@click.option("--checkouts", default=None, help="directory holding store checkouts")
@click.option("--fleet-policy", "fleet_policy", default=None)
@click.option("--fleet-compliance", is_flag=True, help="JDEX-POLICY-UNKNOWN is critical (always on with --fleet)")
@click.option("--now", default=None)
@click.option("--attest", is_flag=True, help="content-free attestation (no paths, no titles)")
@click.option("--json", "as_json", is_flag=True)
def jdex_compliance_cmd(root, fleet, checkouts, fleet_policy, fleet_compliance, now, attest, as_json) -> None:
    """Per-store JDex compliance (exit 0 ok, 1 pending, 2 required/regression/unknown, 3 usage)."""
    raise SystemExit(cmd_jdex.compliance(root, fleet, checkouts, fleet_policy, now, attest, fleet_compliance, as_json))


@jdex_group.command("check")
@click.option("--root", default=None)
@click.option("--fleet-policy", "fleet_policy", default=None)
@click.option("--now", default=None)
@click.option("--json", "as_json", is_flag=True)
def jdex_check_cmd(root, fleet_policy, now, as_json) -> None:
    """Run the JDex rules (check-index, check-tree --mode live, inbox-age)."""
    raise SystemExit(cmd_jdex.check(root, fleet_policy, now, as_json))


@jdex_group.command("verify")
@click.argument("receipt")
@click.option("--root", default=None)
@click.option("--json", "as_json", is_flag=True)
def jdex_verify_cmd(receipt, root, as_json) -> None:
    """Verify a migration receipt against the store (redirects, raw bytes, compile)."""
    raise SystemExit(cmd_jdex.verify(receipt, root, as_json))


@jdex_group.command("archive")
@click.argument("target", required=False)
@click.option("--close", "close_id", default=None, help="whole-ID closure: mark AC.ID closed (zero path churn)")
@click.option("--year", default=None, help="archive year folder (default: --now year)")
@click.option("--root", default=None)
@click.option("--now", default=None)
@click.option("--dry-run", is_flag=True)
@click.option("--no-commit", is_flag=True)
@click.option("--json", "as_json", is_flag=True)
def jdex_archive_cmd(target, close_id, year, root, now, dry_run, no_commit, as_json) -> None:
    """Archive: whole-ID closure (--close) or partial archival of <path> into XX.09 Archive/YYYY/."""
    raise SystemExit(cmd_jdex.archive(target, root, close_id, year, now, no_commit, dry_run, as_json))


if __name__ == "__main__":
    main()
