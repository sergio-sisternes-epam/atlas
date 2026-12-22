"""``atlas jdex``: JDex migration, compliance, archival and checks (cli-contracts section 5).

Planning, execution, publication, rollback and compliance are separate operations.
Nothing here pushes unless ``--publish`` is used on a store that is not
``--local-only``; nothing deletes evidence or rewrites history.
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import posixpath
import re
import secrets
import shutil
import tempfile
from collections import Counter
from pathlib import Path
from typing import Any

import yaml

from .. import __version__
from ..core import fleet_policy, gitcmd, jdex, raw, redirects, xref
from ..core.capabilities import CAPABILITY_RELEASE, WAVE3_ENFORCEMENT_AT, effective
from ..core.compile_v015 import mesh_context
from ..core.paths import has_symlink_component, store_root
from ..core.schema import CONTRACT_NAME, SCHEMA_NAME, find_contract_path, load_schema
from . import mv as mvcmd

CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
TOOL_VERSION = f"atlas {__version__} / jdex {jdex.JDEX_PROFILE}"
MIGRATION_DIR = ".atlas/jdex-migration"
BLOCKER_CODES = ("JDEX-LINK-UNRESOLVED", "PLAN-COLLISION", "PLAN-RESERVED-ADDRESS", "PLAN-UNVERIFIED-DEPENDENCY")
BOUNDARIES = ("standard", "internal", "epam", "confidential_local_only")
RESERVED_SRC = frozenset({"CONTRACT.json", "SCHEMA.json", "index.md", "log.md", "atlas-mesh.json"})
RESERVED_TOP = frozenset({"staging", "schema.d", "tasks", "templates", ".atlas", ".git", "mesh", ".atlas-index"})


class JdexCmdError(Exception):
    def __init__(self, code: int, msg: str, finding: str | None = None) -> None:
        super().__init__(msg)
        self.exit_code = code
        self.finding = finding


def ulid(now: dt.datetime | None = None) -> str:
    t = int((now or dt.datetime.now(dt.timezone.utc)).timestamp() * 1000)
    head = "".join(CROCKFORD[(t >> (5 * i)) & 31] for i in reversed(range(10)))
    return head + "".join(secrets.choice(CROCKFORD) for _ in range(16))


def canonical(obj: Any) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode("utf-8")


def plan_digest(plan: dict[str, Any]) -> str:
    return "sha256:" + hashlib.sha256(canonical({k: v for k, v in plan.items() if k != "digest"})).hexdigest()


def _emit(payload: dict[str, Any], as_json: bool, title: str) -> None:
    if as_json:
        print(json.dumps(payload, indent=2, ensure_ascii=False, default=str))
        return
    ok = payload.get("ok")
    print(f"atlas jdex {title} — {'ok' if ok else 'FAIL'}" + (f": {payload['error']}" if payload.get("error") else ""))
    for key in ("migration_id", "branch", "commit", "baseline_tag", "receipt", "plan_path", "store_key", "compliance_state"):
        if payload.get(key):
            print(f"  {key}: {payload[key]}")
    for key in ("moves", "inbox", "triage", "blockers"):
        items = payload.get(key)
        if isinstance(items, list) and items:
            print(f"  {key}: {len(items)}")
            for item in items[:20]:
                print(f"    {json.dumps(item, ensure_ascii=False)}")
    for f in payload.get("findings") or []:
        if isinstance(f, dict):
            print(f"  [{f.get('code')}] {f.get('path', '')}: {f.get('msg', '')}")
        else:
            print(f"  [{f}]")


def _outside(root: Path, p: Path) -> bool:
    try:
        p.resolve().relative_to(root.resolve())
        return False
    except ValueError:
        return True


def _load_contract(root: Path) -> tuple[Path, dict[str, Any]]:
    path, err = find_contract_path(root)
    if path is None:
        raise JdexCmdError(2, err or "missing contract")
    return path, json.loads(path.read_text(encoding="utf-8"))


def _write_contract(path: Path, data: dict[str, Any]) -> None:
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def _boundary(schema: dict[str, Any], state: fleet_policy.PolicyState | None) -> str:
    value = None
    if state is not None and state.entry:
        value = state.entry.get("confidentiality_boundary")
    value = value or schema.get("confidentiality_boundary")
    return str(value) if value in BOUNDARIES else "standard"


def _project(root: Path) -> Path:
    try:
        from ..core import index_location

        return index_location.resolve(root).project_root
    except Exception:  # noqa: BLE001 - policy cache falls back to the store root
        return root


def _read_mapping(path: str | None) -> list[dict[str, Any]]:
    if not path:
        return []
    rows: list[dict[str, Any]] = []
    for n, line in enumerate(Path(path).read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as e:
            raise JdexCmdError(2, f"mapping line {n}: {e}") from e
        if not isinstance(row, dict) or not isinstance(row.get("src"), str):
            raise JdexCmdError(2, f"mapping line {n}: each row needs a string 'src'")
        rows.append(row)
    return rows


# ---------------------------------------------------------------- plan (--dry-run)


def build_plan(
    root: Path,
    schema: dict[str, Any],
    *,
    draft: str | None,
    mapping_path: str | None,
    now: dt.datetime,
    local_only: bool,
    fleet_policy_src: str | None,
) -> dict[str, Any]:
    if not gitcmd.is_repo(root) or gitcmd.head_commit(root) is None:
        raise JdexCmdError(2, "the store root must be a Git repository with at least one commit")
    store_key = str(schema.get("atlas_id") or "")
    state = fleet_policy.load_state(store_key, fleet_policy_src, _project(root), now)
    boundary = _boundary(schema, state)
    if boundary == "confidential_local_only" and not local_only:
        raise JdexCmdError(6, "confidential_local_only stores require --local-only")
    reg_rel = jdex.registry_rel(schema)
    try:
        reg_path = jdex.registry_path(root, reg_rel)
        store_text = reg_path.read_text(encoding="utf-8") if reg_path.is_file() else None
        reg_text = Path(draft).read_text(encoding="utf-8") if draft else store_text
        if reg_text is None:
            raise JdexCmdError(2, f"no JDex registry: pass --jdex <draft jdex.md> or create {reg_rel} (R11 JDex first)")
        reg = jdex.parse_registry_text(reg_text)
    except jdex.JdexError as e:
        raise JdexCmdError(2, f"check-index failed: {e}") from e
    checker = jdex.find_checker()
    if checker is not None:
        with tempfile.TemporaryDirectory(prefix="atlas-jdex-plan-") as tmp:
            p = Path(tmp) / "jdex.md"
            p.write_text(reg_text, encoding="utf-8")
            code, payload = jdex._run_checker(checker, ["check-index", str(p)])
            if code != 0:
                raise JdexCmdError(2, f"check-index failed: {payload.get('error') or payload.get('findings')}")
    files = set(gitcmd.tracked_files(root))
    atlas_id = store_key
    inbound_refs = xref.inbound(root, atlas_id) if atlas_id else []
    moves: list[dict[str, Any]] = []
    inbox: list[dict[str, Any]] = []
    triage: list[dict[str, Any]] = []
    legacy_units: list[dict[str, Any]] = []
    blockers: list[dict[str, Any]] = []
    targets: dict[str, str] = {}

    def is_dir_src(src: str) -> bool:
        return any(f.startswith(src + "/") for f in files)

    def refs_into(src: str) -> list[xref.Ref]:
        return [r for r in inbound_refs if r.target_path == src or r.target_path.startswith(src + "/")]

    def cat_folder(ac: str, sys_code: str | None) -> str:
        cat = reg.category(ac, sys_code)
        if cat is None:
            raise KeyError(ac)
        found = jdex.category_folder(root, reg, cat)
        if found:
            return found
        base = jdex.system_root(root, reg, cat.sys) if cat.sys else ""
        name = f"{cat.ac} {cat.name}".strip()
        return f"{base}/{name}" if base else name

    for row in _read_mapping(mapping_path):
        src = mvcmd._norm(row["src"])
        if src.split("/", 1)[0] in RESERVED_TOP or src in RESERVED_SRC:
            blockers.append({"code": "PLAN-RESERVED-ADDRESS", "detail": f"{src} is a reserved Atlas path and is not moved"})
            continue
        kind = "folder" if is_dir_src(src) else "file"
        if kind == "file" and src not in files:
            moved_to = redirects.resolve_path(root, src)
            if moved_to and moved_to != src and (root / moved_to).exists():
                continue  # already migrated through a recorded redirect (idempotence)
            if row.get("inbox"):
                ac = str(row["inbox"]).split(".")[0]
                try:
                    if (root / f"{cat_folder(ac, row.get('sys'))}/{ac}.01 Inbox/{posixpath.basename(src)}").is_file():
                        continue  # already triaged into its inbox (inbox moves carry no redirect)
                except KeyError:
                    pass
            blockers.append({"code": "PLAN-UNVERIFIED-DEPENDENCY", "detail": f"{src} is not a tracked file or folder"})
            continue
        if row.get("triage"):
            triage.append({"src": src, "reason": str(row.get("triage") if isinstance(row.get("triage"), str) else "unplaceable legacy folder")})
            continue
        if row.get("inbox"):
            ac = str(row["inbox"]).split(".")[0]
            if refs_into(src):
                blockers.append({"code": "JDEX-LINK-UNRESOLVED", "detail": f"{src} has inbound cross-store references and may not go to {ac}.01; assign a permanent ID"})
                continue
            if kind == "folder":
                triage.append({"src": src, "reason": "unplaceable legacy folder (folders never go to .01)"})
                continue
            try:
                cfolder = cat_folder(ac, row.get("sys"))
            except KeyError:
                blockers.append({"code": "PLAN-UNVERIFIED-DEPENDENCY", "detail": f"category {ac} is not in the JDex"})
                continue
            dst = f"{cfolder}/{ac}.01 Inbox/{posixpath.basename(src)}"
            inbox.append({"src": src, "to": f"{ac}.01", "reason": str(row.get("reason") or "uncertain placement")})
        else:
            ref = str(row.get("id") or "")
            if sum(1 for i in reg.ids() if i.id == ref) > 1:
                blockers.append({"code": "PLAN-UNVERIFIED-DEPENDENCY", "detail": f"{src}: ID {ref} is registered in more than one system; pass <SYS>.{ref}"})
                continue
            ident = reg.find(ref)
            if ident is None:
                blockers.append({"code": "PLAN-UNVERIFIED-DEPENDENCY", "detail": f"{src}: ID {ref or '?'} is not registered in the JDex"})
                continue
            nn = ident.id.split(".")[-1]
            if ident.status == "closed" or nn in ("06", "07", "08", "09"):
                blockers.append({"code": "PLAN-RESERVED-ADDRESS", "detail": f"{src}: {ident.id} is closed or reserved (the plan never archives)"})
                continue
            if row.get("to"):
                dst = mvcmd._norm(str(row["to"]))
            else:
                id_dir = jdex.expected_id_folder(reg, ident, root)
                if row.get("legacy") and kind == "folder":
                    dst = id_dir
                else:
                    dst = f"{id_dir}/{posixpath.basename(src)}"
            if row.get("legacy") or ident.legacy:
                legacy_units.append({"src": src, "id": ident.id, "legacy": True})
                if not ident.legacy:
                    try:
                        reg_text = _update_registry_entry(reg_text, reg, ident, {"legacy": "true"}, {"legacy": True})
                    except JdexCmdError:
                        blockers.append({"code": "PLAN-UNVERIFIED-DEPENDENCY", "detail": f"{src}: cannot mark {ident.id} legacy in the JDex registry"})
                        continue
                    ident.legacy = True
        if src == dst:
            continue  # already in place (idempotence)
        if dst in targets or (root / dst).exists() or redirects.path_problem(dst):
            blockers.append({"code": "PLAN-COLLISION", "detail": f"{src} -> {dst} collides with {targets.get(dst) or 'an existing path'}"})
            continue
        if jdex.is_archive_path(dst):
            blockers.append({"code": "PLAN-RESERVED-ADDRESS", "detail": f"{dst}: the plan never maps into .09"})
            continue
        targets[dst] = src
        oid = gitcmd.blob_oid_head(root, src) if kind == "file" else gitcmd.out(root, "rev-parse", f"HEAD:{src}")
        moves.append({"from": src, "to": dst, "kind": kind, "raw": raw.is_raw_path(src), "blob_oid": oid})
    # Reject overlapping moves (a move nested inside another moved folder).
    for a in moves:
        for b in moves:
            if a is not b and b["from"].startswith(a["from"] + "/"):
                blockers.append({"code": "PLAN-COLLISION", "detail": f"{b['from']} is inside moved folder {a['from']}"})
    outbound = 0
    moved_prefixes = [m["from"] for m in moves]
    for f in files:
        if not f.endswith(".md") or f.endswith(".raw.md") or has_symlink_component(root, f):
            continue
        try:
            text = (root / f).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        for src in moved_prefixes:
            if src in text or posixpath.relpath(src, posixpath.dirname(f) or ".") in text:
                outbound += 1
    consumers: dict[str, int] = {}
    for r in inbound_refs:
        if any(r.target_path == s or r.target_path.startswith(s + "/") for s in moved_prefixes):
            consumers[r.store] = consumers.get(r.store, 0) + 1
    # Digest the planned registry (legacy marks included): --apply writes exactly these bytes.
    reg_digest = "sha256:" + hashlib.sha256(reg_text.encode("utf-8")).hexdigest()
    already = reg_text == store_text and effective(schema)["jdex"]["enabled"]
    plan: dict[str, Any] = {
        "plan_version": 1,
        "migration_id": ulid(now),
        "store_key": store_key,
        "base_revision": gitcmd.head_commit(root),
        "generated_at": now.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "tool_version": TOOL_VERSION,
        "confidentiality_boundary": boundary,
        "jdex_registry_digest": reg_digest,
        "allocation": {
            "systems": [str(s.get("sys")) for s in reg.systems if isinstance(s, dict) and s.get("sys")],
            "categories": [c.ac for c in reg.categories],
            "ids": [i.id for i in reg.ids()],
        },
        "legacy_units": legacy_units,
        "moves": moves,
        "inbox": inbox,
        "triage": triage,
        "link_impact": {"outbound": outbound, "inbound": [{"consumer": k, "references": v} for k, v in sorted(consumers.items())]},
        "blockers": blockers,
        "expected_redirects": sum(1 for m in moves if not redirects.is_inbox_path(m["to"])),
        # Additive (not in the cli-contracts plan shape): what --apply writes.
        "registry_path": reg_rel,
        "jdex_registry": None if already else reg_text,
        "local_only": local_only,
    }
    plan["digest"] = plan_digest(plan)
    return plan


def migrate_dry_run(root: str | None, draft: str | None, mapping: str | None, out: str | None, now: str | None, local_only: bool, fleet_policy_src: str | None, as_json: bool) -> int:
    r = store_root(root)
    try:
        schema, err = load_schema(r)
        if schema is None:
            raise JdexCmdError(2, err or "missing contract")
        when = fleet_policy.parse_now(now)
        if out and not _outside(r, Path(out)):
            raise JdexCmdError(2, "--out must be outside the store")
        plan = build_plan(r, schema, draft=draft, mapping_path=mapping, now=when, local_only=local_only, fleet_policy_src=fleet_policy_src)
    except (JdexCmdError, fleet_policy.PolicyError, OSError) as e:
        code = e.exit_code if isinstance(e, JdexCmdError) else 2
        _emit({"ok": False, "error": str(e)}, as_json, "migrate --dry-run")
        return code
    plan_path = None
    if out:
        d = Path(out)
        d.mkdir(parents=True, exist_ok=True)
        plan_path = d / f"{plan['migration_id']}.plan.json"
        plan_path.write_text(json.dumps(plan, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    payload = dict(plan)
    payload["ok"] = not plan["blockers"] and not plan["triage"]
    payload["plan_path"] = str(plan_path) if plan_path else None
    if not as_json:
        payload = {k: v for k, v in payload.items() if k != "jdex_registry"}
    _emit(payload, as_json, "migrate --dry-run")
    return 0 if payload["ok"] else 1


# ---------------------------------------------------------------- apply


def _raw_oids(root: Path, ref: str = "HEAD") -> list[str]:
    out = gitcmd.out(root, "ls-tree", "-r", ref)
    oids = []
    for line in out.splitlines():
        meta, _, path = line.partition("\t")
        if raw.is_raw_path(path):
            oids.append(meta.split()[2])
    return sorted(oids)


def _staged_raw_oids(root: Path) -> list[str]:
    out = gitcmd.out(root, "ls-files", "-s")
    oids = []
    for line in out.splitlines():
        meta, _, path = line.partition("\t")
        if raw.is_raw_path(path):
            oids.append(meta.split()[1])
    return sorted(oids)


def _today(now: dt.datetime) -> str:
    return now.astimezone(dt.timezone.utc).date().isoformat()


def migrate_apply(plan_file: str, root: str | None, approved_by: str | None, staging: str | None, local_only: bool, now: str | None, as_json: bool) -> int:
    r = store_root(root)
    lock = None
    worktree: Path | None = None
    tmp_parent: Path | None = None
    payload: dict[str, Any] = {"ok": False}
    try:
        if not approved_by or not re.match(r"^[a-z0-9][a-z0-9-]*$", approved_by):
            raise JdexCmdError(2, "--approved-by <steward-slug> is required")
        when = fleet_policy.parse_now(now)
        plan = json.loads(Path(plan_file).read_text(encoding="utf-8"))
        if not isinstance(plan, dict) or plan.get("plan_version") != 1:
            raise JdexCmdError(2, "not a plan_version 1 plan")
        if plan.get("digest") != plan_digest(plan):
            raise JdexCmdError(3, "plan digest does not verify (the plan was modified)", "PLAN-DIGEST")
        if plan.get("confidentiality_boundary") == "confidential_local_only" and not local_only:
            raise JdexCmdError(6, "confidential_local_only stores require --local-only")
        schema, err = load_schema(r)
        if schema is None:
            raise JdexCmdError(2, err or "missing contract")
        if str(schema.get("atlas_id") or "") != plan.get("store_key"):
            raise JdexCmdError(3, "plan store_key does not match this store", "PLAN-STALE")
        if gitcmd.head_commit(r) != plan.get("base_revision"):
            raise JdexCmdError(3, "HEAD is not the plan base_revision", "PLAN-STALE")
        if plan.get("blockers") or plan.get("triage"):
            raise JdexCmdError(3, "plan has blockers or triage items")
        dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(mvcmd.IGNORED_DIRTY)]
        if dirty:
            raise JdexCmdError(5, "working tree is not clean")
        from ..core.schema_upgrade import acquire_store_lock

        try:
            lock = acquire_store_lock(r, "jdex-migrate")
        except FileExistsError as e:
            raise JdexCmdError(5, "store writer lock is busy") from e
        schema, err = load_schema(r)
        if schema is None:
            raise JdexCmdError(2, err or "missing contract")
        if str(schema.get("atlas_id") or "") != plan.get("store_key"):
            raise JdexCmdError(3, "plan store_key does not match this store", "PLAN-STALE")
        if gitcmd.head_commit(r) != plan.get("base_revision"):
            raise JdexCmdError(3, "HEAD is not the plan base_revision", "PLAN-STALE")
        dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(mvcmd.IGNORED_DIRTY)]
        if dirty:
            raise JdexCmdError(5, "working tree is not clean")
        mid = str(plan["migration_id"])
        branch = f"atlas-migration/{mid}"
        tag = f"atlas-migration/pre-jdex-{mid}"
        if staging:
            if not _outside(r, Path(staging)):
                raise JdexCmdError(2, "--staging must be outside the store")
            Path(staging).mkdir(parents=True, exist_ok=True)
            worktree = Path(staging).resolve() / mid
        else:
            tmp_parent = Path(tempfile.mkdtemp(prefix="atlas-jdex-staging-"))
            worktree = tmp_parent / mid
        raw_before = _raw_oids(r, plan["base_revision"])
        gitcmd.git(r, "tag", tag, plan["base_revision"])
        payload["baseline_tag"] = tag
        try:
            gitcmd.git(r, "worktree", "add", "-q", "-b", branch, str(worktree), plan["base_revision"])
        except gitcmd.GitError as e:
            gitcmd.git(r, "tag", "-d", tag, check=False)
            raise JdexCmdError(4, f"cannot create staging worktree: {e}") from e
        try:
            commit = _stage_migration(worktree, plan, approved_by, when, raw_before, tag, branch, local_only, mesh_root=r)
        except BaseException:
            gitcmd.git(r, "worktree", "remove", "--force", str(worktree), check=False)
            gitcmd.git(r, "branch", "-D", branch, check=False)
            gitcmd.git(r, "tag", "-d", tag, check=False)
            raise
        gitcmd.git(r, "worktree", "remove", "--force", str(worktree), check=False)
        payload.update(
            {
                "ok": True,
                "migration_id": mid,
                "branch": branch,
                "commit": commit,
                "baseline_tag": tag,
                "receipt": f"{MIGRATION_DIR}/{mid}.json",
                "moves": len(plan.get("moves") or []),
                "compliance_state": "migrated",
            }
        )
    except JdexCmdError as e:
        payload.update({"ok": False, "error": str(e), "code": e.finding})
        _emit(payload, as_json, "migrate --apply")
        return e.exit_code
    except (OSError, UnicodeDecodeError, json.JSONDecodeError, gitcmd.GitError, fleet_policy.PolicyError) as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --apply")
        return 4 if isinstance(e, gitcmd.GitError) else 2
    finally:
        if lock is not None:
            from ..core.schema_upgrade import release_store_lock

            release_store_lock(lock)
        if tmp_parent is not None:
            shutil.rmtree(tmp_parent, ignore_errors=True)
        gitcmd.git(r, "worktree", "prune", check=False)
    _emit(payload, as_json, "migrate --apply")
    return 0


def _consumer_problems(mesh_root: Path, data: dict[str, Any]) -> list[str]:
    impact = data.get("link_impact")
    if impact is None:
        return []
    if not isinstance(impact, dict) or not isinstance(impact.get("inbound"), list):
        return ["JDEX-LINK-UNRESOLVED: invalid recorded inbound consumers"]
    consumers = impact["inbound"]
    if any(not isinstance(row, dict) or not isinstance(row.get("consumer"), str) or not row["consumer"] for row in consumers):
        return ["JDEX-LINK-UNRESOLVED: invalid recorded inbound consumers"]
    mounted = {store_id for store_id, _ in xref.members(mesh_root)}
    return [f"JDEX-LINK-UNRESOLVED: recorded consumer {store_id} is unavailable"
            for store_id in sorted({row["consumer"] for row in consumers} - mounted)]


def _stage_migration(
    wt: Path, plan: dict[str, Any], approved_by: str, when: dt.datetime, raw_before: list[str], tag: str, branch: str, local_only: bool = False,
    mesh_root: Path | None = None,
) -> str:
    mid = str(plan["migration_id"])
    day = _today(when)
    reg_rel = str(plan.get("registry_path") or "00 System/00.00 JDex/jdex.md")
    receipt_rel = f"{MIGRATION_DIR}/{mid}.json"
    if redirects.path_problem(receipt_rel) or has_symlink_component(wt, receipt_rel):
        raise JdexCmdError(4, "migration receipt must be a non-symlink path inside the store")
    try:
        p = jdex.registry_path(wt, reg_rel)
        reg_text = plan.get("jdex_registry") or p.read_text(encoding="utf-8")
        reg = jdex.parse_registry_text(reg_text)
    except jdex.JdexError as e:
        raise JdexCmdError(4, str(e), "JDEX-RULE") from e
    if plan.get("jdex_registry"):
        if hashlib.sha256(reg_text.encode("utf-8")).hexdigest() != str(plan["jdex_registry_digest"])[7:]:
            raise JdexCmdError(4, "registry text does not match jdex_registry_digest")
        idx = p.parent / "index.md"
        if has_symlink_component(wt, idx.relative_to(wt).as_posix()):
            raise JdexCmdError(4, "JDex registry index crosses a symlink", "JDEX-RULE")
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(reg_text, encoding="utf-8")
        if not idx.exists():
            idx.write_text(f"# JDex\n\n- [Registry]({Path(reg_rel).name})\n", encoding="utf-8")
        gitcmd.git(wt, "add", "--", reg_rel, idx.relative_to(wt).as_posix())
    # Allocate a folder (with an index page) for every registered ID that has none.
    planned_targets = {m["to"] for m in plan.get("moves") or []}
    for ident in reg.ids():
        if jdex.id_folder(wt, reg, ident) is not None:
            continue
        folder = jdex.expected_id_folder(reg, ident, wt)
        if folder in planned_targets:
            continue
        rel = f"{folder}/index.md"
        try:
            mvcmd._check_path(wt, rel, "JDex ID index")
        except mvcmd.MvError as e:
            raise JdexCmdError(4, str(e), "JDEX-RULE") from e
        idx = wt / rel
        idx.parent.mkdir(parents=True, exist_ok=True)
        idx.write_text(f"# {ident.id} {ident.name}\n", encoding="utf-8")
        gitcmd.git(wt, "add", "--", idx.relative_to(wt).as_posix())
    contract_path, contract = _load_contract(wt)
    caps = contract.setdefault("capabilities", {})
    block = dict(caps.get("jdex") or {})
    block.update(
        {
            "enabled": True,
            "profile": jdex.JDEX_PROFILE,
            "registry": reg_rel,
            "redirects": redirects.REDIRECTS_FILE,
            "migrated_at": day,
            "migration_receipt": receipt_rel,
        }
    )
    caps["jdex"] = block
    contract["atlas_release"] = CAPABILITY_RELEASE
    _write_contract(contract_path, contract)
    gitcmd.git(wt, "add", "--", contract_path.name)
    schema, _ = load_schema(wt)
    assert schema is not None
    for m in plan.get("moves") or []:
        try:
            mplan, red = mvcmd.plan_move(
                wt, schema, m["from"], m["to"], restore=False, reason="jdex-migration", moved_at=day, extra={"migration_id": mid}, check_placement=False
            )
        except mvcmd.MvError as e:
            raise JdexCmdError(4, f"move {m['from']} -> {m['to']}: {e}") from e
        try:
            mvcmd.execute(wt, schema, mplan, red, no_commit=True, message="", validate=False)
        except mvcmd.MvError as e:
            raise JdexCmdError(4, str(e), e.finding) from e
    receipt = {
        "receipt_version": 1,
        "migration_id": mid,
        "store_key": plan["store_key"],
        "plan_digest": plan["digest"],
        "base_revision": plan["base_revision"],
        "approved_by": approved_by,
        "applied_at": when.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "tool_version": TOOL_VERSION,
        "baseline_tag": tag,
        "branch": branch,
        "local_only": bool(local_only or plan.get("local_only") or plan.get("confidentiality_boundary") == "confidential_local_only"),
        "registry": reg_rel,
        "jdex_registry_digest": plan["jdex_registry_digest"],
        "moves": [{"from": m["from"], "to": m["to"], "kind": m.get("kind"), "raw": m.get("raw")} for m in plan.get("moves") or []],
        "redirects_appended": len(plan.get("moves") or []),
        "raw_blob_oids": len(raw_before),
        "link_impact": plan.get("link_impact"),
        "published_revision": None,
    }
    rp = wt / receipt_rel
    rp.parent.mkdir(parents=True, exist_ok=True)
    rp.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    gitcmd.git(wt, "add", "--", rp.relative_to(wt).as_posix())
    if _staged_raw_oids(wt) != raw_before:
        raise JdexCmdError(4, "raw blob oids changed during staging")
    consumer_problems = _consumer_problems(mesh_root or wt, receipt)
    if consumer_problems:
        raise JdexCmdError(4, "; ".join(consumer_problems), "JDEX-LINK-UNRESOLVED")
    with mesh_context(wt, mesh_root or wt):
        code, critical = mvcmd._compile_exit(wt)
    if code == 2:
        detail = "; ".join(f"{c.get('id') or c.get('code')} {c.get('path')}: {c.get('msg')}" for c in critical[:3])
        raise JdexCmdError(4, f"compile --migration-check failed in staging: {detail}")
    gitcmd.git(wt, "commit", "-q", "-m", f"atlas jdex migrate: {mid} (approved by {approved_by})")
    return gitcmd.head_commit(wt) or ""


# ---------------------------------------------------------------- publish / rollback


def _receipt_id(value: str) -> str:
    name = Path(value).name
    m = re.match(r"^([0-9A-HJKMNP-TV-Z]{26})(?:\.json)?$", name)
    if not m:
        raise JdexCmdError(2, "pass a migration receipt path or migration id")
    return m.group(1)


def _branch_exists(root: Path, branch: str) -> bool:
    return gitcmd.git(root, "rev-parse", "-q", "--verify", f"refs/heads/{branch}", check=False).returncode == 0


def _is_ancestor(root: Path, a: str, b: str) -> bool:
    return gitcmd.git(root, "merge-base", "--is-ancestor", a, b, check=False).returncode == 0


def _check_publish_boundary(root: Path, fleet_policy_src: str | None, now: str | None) -> None:
    schema, err = load_schema(root)
    if schema is None:
        raise JdexCmdError(4, err or "missing contract")
    state = fleet_policy.load_state(str(schema.get("atlas_id") or ""), fleet_policy_src, _project(root), fleet_policy.parse_now(now))
    if state.unknown_reason:
        raise JdexCmdError(6, f"fleet policy unavailable: {state.unknown_reason}")
    if state.binding is not None and state.source != "live":
        raise JdexCmdError(6, "fleet policy unavailable: publication requires the current authoritative policy")
    if schema.get("confidentiality_boundary") == "confidential_local_only" or _boundary(schema, state) == "confidential_local_only":
        raise JdexCmdError(6, "confidential_local_only stores are never published by the tool")


def migrate_publish(receipt: str, root: str | None, local_only: bool, as_json: bool, fleet_policy_src: str | None = None, now: str | None = None) -> int:
    from ..core.schema_upgrade import acquire_store_lock, release_store_lock

    r = store_root(root)
    payload: dict[str, Any] = {"ok": False}
    lock = None
    try:
        if local_only:
            raise JdexCmdError(6, "--publish is refused under --local-only; publish through the store's normal workflow")
        mid = _receipt_id(receipt)
        branch = f"atlas-migration/{mid}"
        if not _branch_exists(r, branch):
            raise JdexCmdError(2, f"no local migration branch {branch}")
        tip = gitcmd.out(r, "rev-parse", f"refs/heads/{branch}^{{commit}}")
        rp_rel = f"{MIGRATION_DIR}/{mid}.json"
        data = json.loads(gitcmd.out(r, "show", f"{tip}:{rp_rel}"))
        current_schema = load_schema(r)[0] or {}
        store_key = str(current_schema.get("atlas_id") or "")
        binding = _receipt_binding_problems(data, mid, store_key)
        if binding:
            raise JdexCmdError(4, "migration receipt is not bound to this store: " + "; ".join(binding))
        if data.get("local_only") or current_schema.get("confidentiality_boundary") == "confidential_local_only":
            raise JdexCmdError(6, "confidential_local_only stores are never published by the tool")
        try:
            lock = acquire_store_lock(r, "jdex-publish")
        except FileExistsError as e:
            raise JdexCmdError(5, "store writer lock is busy") from e
        _check_publish_boundary(r, fleet_policy_src, now)
        base = gitcmd.head_commit(r)
        if [p for p in gitcmd.dirty_paths(r) if not p.startswith(mvcmd.IGNORED_DIRTY)]:
            raise JdexCmdError(5, "working tree is not clean")
        if base is None or not _is_ancestor(r, base, tip):
            raise JdexCmdError(4, "migration revision is not a fast-forward of the current store")
        remote = gitcmd.git(r, "remote", "get-url", "origin", check=False)
        destination = gitcmd.out(r, "symbolic-ref", "HEAD") if remote.returncode == 0 else None
        with tempfile.TemporaryDirectory(prefix="atlas-jdex-publish-") as tmp:
            wt = Path(tmp) / "store"
            gitcmd.git(r, "worktree", "add", "-q", "--detach", str(wt), tip)
            try:
                if has_symlink_component(wt, rp_rel):
                    raise JdexCmdError(4, "migration receipt crosses a symlink")
                candidate = load_schema(wt)[0] or {}
                if str(candidate.get("atlas_id") or "") != store_key:
                    # Fleet policy is checked against the current identity; a candidate may not change it.
                    raise JdexCmdError(4, "migration changes the store atlas_id; publication refused")
                if candidate.get("confidentiality_boundary") == "confidential_local_only":
                    raise JdexCmdError(6, "confidential_local_only stores are never published by the tool")
                data["published_revision"] = tip
                (wt / rp_rel).write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
                gitcmd.git(wt, "add", "--", rp_rel)
                gitcmd.git(wt, "commit", "-q", "-m", f"atlas jdex migrate: publish {mid}")
                publication = gitcmd.out(wt, "rev-parse", "HEAD")
                verification = _verify_migration(wt, mid, data, mesh_root=r)
                if verification["rolled_back"]:
                    raise JdexCmdError(4, "cannot publish a rolled-back migration")
                if not verification["ok"]:
                    raise JdexCmdError(4, "publication verification failed: " + "; ".join(verification["problems"]))
                if gitcmd.head_commit(r) != base:
                    raise JdexCmdError(4, "store HEAD changed during publication verification")
                _check_publish_boundary(r, fleet_policy_src, now)
                gitcmd.git(r, "merge", "-q", "--ff-only", publication)
            finally:
                gitcmd.git(r, "worktree", "remove", "--force", str(wt))
        pushed = False
        if destination is not None:
            try:
                gitcmd.git(r, "push", "-q", "origin", f"{publication}:{destination}")
            except gitcmd.GitError as e:
                # Nothing was published: restore the pre-publication branch so --publish can be retried.
                restored = gitcmd.git(r, "reset", "-q", "--keep", base, check=False).returncode == 0
                state = f"local store restored to {base}" if restored else f"local store left at {publication}; reset it to {base} before retrying"
                raise JdexCmdError(4, f"push failed ({state}): {e}") from e
            gitcmd.git(r, "fetch", "-q", "origin")
            pushed = True
        payload.update({"ok": True, "migration_id": mid, "published_revision": data["published_revision"], "commit": gitcmd.head_commit(r), "pushed": pushed, "compliance_state": "validated" if pushed else "migrated"})
    except JdexCmdError as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --publish")
        return e.exit_code
    except (OSError, json.JSONDecodeError, gitcmd.GitError, fleet_policy.PolicyError) as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --publish")
        return 4
    finally:
        if lock is not None:
            release_store_lock(lock)
    _emit(payload, as_json, "migrate --publish")
    return 0


def migrate_rollback(receipt: str, root: str | None, dry_run: bool, local_only: bool, now: str | None, as_json: bool) -> int:
    from ..core.schema_upgrade import acquire_store_lock

    r = store_root(root)
    payload: dict[str, Any] = {"ok": False, "dry_run": dry_run}
    lock = None
    try:
        try:
            lock = acquire_store_lock(r, "jdex-rollback")
        except FileExistsError as e:
            raise JdexCmdError(5, "store writer lock is busy") from e
        base = gitcmd.head_commit(r)
        mid = _receipt_id(receipt)
        when = fleet_policy.parse_now(now)
        branch = f"atlas-migration/{mid}"
        rp_rel = f"{MIGRATION_DIR}/{mid}.json"
        if has_symlink_component(r, rp_rel):
            raise JdexCmdError(4, "migration receipt crosses a symlink")
        published = (r / rp_rel).is_file()
        if not published:
            if not _branch_exists(r, branch):
                raise JdexCmdError(2, f"migration {mid} is neither published nor staged")
            payload.update({"ok": True, "migration_id": mid, "published": False, "deleted_branch": branch})
            if not dry_run:
                gitcmd.git(r, "worktree", "prune", check=False)
                gitcmd.git(r, "branch", "-D", branch)
            _emit(payload, as_json, "migrate --rollback")
            return 0
        rollback_rel = f"{MIGRATION_DIR}/{mid}.rollback.json"
        if has_symlink_component(r, rollback_rel):
            raise JdexCmdError(4, "rollback receipt crosses a symlink")
        if (r / rollback_rel).exists():
            raise JdexCmdError(3, f"migration {mid} is already rolled back")
        dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(mvcmd.IGNORED_DIRTY)]
        if dirty:
            raise JdexCmdError(5, "working tree is not clean")
        data = json.loads((r / rp_rel).read_text(encoding="utf-8"))
        current_schema, err = load_schema(r)
        if current_schema is None:
            raise JdexCmdError(4, err or "missing contract")
        binding = _receipt_binding_problems(data, mid, str(current_schema.get("atlas_id") or ""))
        if binding:
            raise JdexCmdError(4, "migration receipt is not bound to this store: " + "; ".join(binding))
        baseline_tag, receipt_moves = _rollback_inputs(r, data)
        baseline = f"refs/tags/{baseline_tag}"
        baseline_files = gitcmd.out(r, "ls-tree", "--name-only", baseline, "--", CONTRACT_NAME, SCHEMA_NAME).splitlines()
        if len(baseline_files) != 1:
            raise JdexCmdError(4, "pre-migration tag must contain exactly one store contract")
        baseline_contract = json.loads(gitcmd.out(r, "show", f"{baseline}:{baseline_files[0]}"))
        baseline_caps = baseline_contract.get("capabilities") or {}
        moves = list(reversed(receipt_moves))
        for m in moves:
            if not (r / m["to"]).exists():
                raise JdexCmdError(3, f"{m['to']} no longer exists; steward resolution required")
            if (r / m["from"]).exists():
                raise JdexCmdError(3, f"{m['from']} is occupied; steward resolution required")
        payload.update({"migration_id": mid, "published": True, "moves": [{"from": m["to"], "to": m["from"]} for m in moves]})
        if dry_run:
            payload["ok"] = True
            _emit(payload, as_json, "migrate --rollback")
            return 0
        if has_symlink_component(r, rollback_rel):
            raise JdexCmdError(4, "rollback receipt crosses a symlink")
        try:
            contract_path, contract = _load_contract(r)
            caps = contract.setdefault("capabilities", {})
            if "jdex" in baseline_caps:
                caps["jdex"] = baseline_caps["jdex"]
            else:
                caps.pop("jdex", None)
            _write_contract(contract_path, contract)
            gitcmd.git(r, "add", "--", contract_path.name)
            schema, _ = load_schema(r)
            assert schema is not None
            day = _today(when)
            for m in moves:
                mplan, red = mvcmd.plan_move(
                    r, schema, m["to"], m["from"], restore=not redirects.is_inbox_path(m["to"]), reason="migration-rollback", moved_at=day,
                    restore_reason="migration-rollback", extra={"migration_id": mid}, check_placement=False,
                )
                mplan.base_revision = base
                mvcmd.execute(r, schema, mplan, red, no_commit=True, message="", validate=False)
            rb = {
                "receipt_version": 1,
                "rollback_of": mid,
                "rolled_back_at": when.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "tool_version": TOOL_VERSION,
                "base_revision": base,
                "moves_reverted": len(moves),
                "published_rollback": True,
            }
            rbp = r / MIGRATION_DIR / f"{mid}.rollback.json"
            rbp.write_text(json.dumps(rb, indent=2) + "\n", encoding="utf-8")
            gitcmd.git(r, "add", "--", rbp.relative_to(r).as_posix())
            code, critical = mvcmd._compile_exit(r)
            if code == 2:
                detail = "; ".join(f"{c.get('id')} {c.get('path')}: {c.get('msg')}" for c in critical[:3])
                raise JdexCmdError(4, f"compile --migration-check failed: {detail}")
            gitcmd.git(r, "commit", "-q", "-m", f"atlas jdex migrate: rollback {mid}")
        except BaseException:
            gitcmd.git(r, "reset", "-q", "--hard", base or "HEAD", check=False)
            (r / MIGRATION_DIR / f"{mid}.rollback.json").unlink(missing_ok=True)
            raise
        payload.update({"ok": True, "commit": gitcmd.head_commit(r), "rollback_receipt": f"{MIGRATION_DIR}/{mid}.rollback.json"})
    except JdexCmdError as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --rollback")
        return e.exit_code
    except mvcmd.MvError as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --rollback")
        return 3
    except (OSError, json.JSONDecodeError, gitcmd.GitError, fleet_policy.PolicyError) as e:
        payload.update({"ok": False, "error": str(e)})
        _emit(payload, as_json, "migrate --rollback")
        return 4
    finally:
        if lock is not None:
            from ..core.schema_upgrade import release_store_lock

            release_store_lock(lock)
    _ = local_only
    _emit(payload, as_json, "migrate --rollback")
    return 0


# ---------------------------------------------------------------- compliance


def store_report(
    root: Path,
    schema: dict[str, Any],
    *,
    flag: str | None,
    now: dt.datetime,
    fleet_compliance: bool,
    store_key: str | None = None,
    require_header: bool = True,
) -> dict[str, Any]:
    key = store_key or str(schema.get("atlas_id") or "")
    state = fleet_policy.load_state(key, flag, _project(root), now, require_header=require_header)
    decision = fleet_policy.decide(root, schema, state, now, store_key=key, fleet_compliance=fleet_compliance)
    findings: list[dict[str, Any]] = [decision] if decision else []
    eff = effective(schema)["jdex"]
    inbox_stale = 0
    if eff["enabled"]:
        rules, info = jdex.run_rules(root, schema, now=now, store_key=key)
        findings += [f for f in rules if f.get("severity") == "critical"]
        inbox_stale = int(info.get("inbox_stale") or 0)
    block = state.block() or {}
    return {
        "store_key": key,
        "management_classification": state.classification or ("unknown" if state.unknown_reason else "unmanaged"),
        "compliance_state": (state.entry or {}).get("compliance_state"),
        "policy_digest": state.digest,
        "enforcement_at": block.get("enforcement_at") or WAVE3_ENFORCEMENT_AT,
        "findings": [f.get("code") for f in findings],
        "jdex": {"enabled": eff["enabled"], "migrated_at": eff.get("migrated_at"), "inbox_stale": inbox_stale},
        "revision": gitcmd.head_commit(root),
        "_findings": findings,
    }


def _exit_for(codes: list[str]) -> int:
    if any(c in ("JDEX-REQUIRED", "JDEX-REGRESSION", "JDEX-POLICY-UNKNOWN", "JDEX-RULE") for c in codes):
        return 2
    if "JDEX-MIGRATION-PENDING" in codes:
        return 1
    return 0


def _attest(report: dict[str, Any], root: Path | None, now: dt.datetime) -> dict[str, Any]:
    plan = None
    migration_dir = root / MIGRATION_DIR if root is not None else None
    if root is not None and migration_dir is not None and not has_symlink_component(root, MIGRATION_DIR) and migration_dir.is_dir():
        for p in sorted(migration_dir.glob("*.json")):
            if fleet_policy.MIGRATION_RECEIPT_RE.match(p.name):
                rel = p.relative_to(root).as_posix()
                if has_symlink_component(root, rel) or not p.is_file():
                    continue
                try:
                    data = json.loads(p.read_text(encoding="utf-8"))
                    if isinstance(data, dict):
                        plan = data.get("plan_digest")
                except (OSError, json.JSONDecodeError):
                    pass
    counts: dict[str, int] = {}
    for c in report["findings"]:
        counts[c] = counts.get(c, 0) + 1
    return {
        "attestation_version": 1,
        "store_key": report["store_key"],
        "state": report["compliance_state"],
        "classification": report["management_classification"],
        "codes": sorted(counts),
        "counts": counts,
        "plan_digest": plan,
        "revision": report["revision"],
        "tool_version": TOOL_VERSION,
        "time": now.astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }


def _find_checkouts(base: Path, depth: int = 3) -> dict[str, Path]:
    found: dict[str, Path] = {}
    stack = [(base, 0)]
    while stack:
        d, n = stack.pop()
        for name in ("CONTRACT.json", "SCHEMA.json"):
            p = d / name
            if p.is_file():
                try:
                    aid = json.loads(p.read_text(encoding="utf-8")).get("atlas_id")
                except (OSError, json.JSONDecodeError, AttributeError):
                    aid = None
                if aid:
                    found.setdefault(str(aid), d)
        if n < depth:
            try:
                children = sorted(c for c in d.iterdir() if c.is_dir() and not c.is_symlink() and not c.name.startswith("."))
            except OSError:
                children = []
            stack.extend((c, n + 1) for c in children)
    return found


def _inventory_row_problem(s: Any) -> str | None:
    """Why an inventory row is malformed (validated before any checkout discovery), or None."""
    if not isinstance(s, dict):
        return "must be an object"
    if not isinstance(s.get("store_key"), str) or not s["store_key"].strip():
        return "has no store_key"
    miss = [k for k in fleet_policy.STORE_REQUIRED if s.get(k) is None]
    if miss:
        return f"missing {', '.join(miss)}"
    if s.get("management_classification") not in fleet_policy.CLASSIFICATIONS:
        return "management_classification is invalid"
    return None


def compliance(root: str | None, fleet: str | None, checkouts: str | None, fleet_policy_src: str | None, now: str | None, attest: bool, fleet_compliance: bool, as_json: bool) -> int:
    try:
        when = fleet_policy.parse_now(now)
    except fleet_policy.PolicyError as e:
        _emit({"ok": False, "error": str(e)}, as_json, "compliance")
        return 3
    if fleet and root:
        _emit({"ok": False, "error": "use --root or --fleet, not both"}, as_json, "compliance")
        return 3
    if fleet:
        if not checkouts:
            _emit({"ok": False, "error": "--fleet requires --checkouts"}, as_json, "compliance")
            return 3
        try:
            inv = yaml.safe_load(Path(fleet).read_text(encoding="utf-8"))
        except (OSError, yaml.YAMLError) as e:
            _emit({"ok": False, "error": f"inventory unreadable: {e}"}, as_json, "compliance")
            return 3
        stores = inv.get("stores") if isinstance(inv, dict) else None
        if not isinstance(stores, list):
            _emit({"ok": False, "error": "inventory must be a mapping with a 'stores' list"}, as_json, "compliance")
            return 3
        problems = [(i, p) for i, p in ((i, _inventory_row_problem(s)) for i, s in enumerate(stores)) if p]
        if problems:
            i, why = problems[0]
            _emit({"ok": False, "error": f"inventory stores[{i}] {why}", "invalid_rows": [n for n, _ in problems]}, as_json, "compliance")
            return 3
        found = _find_checkouts(Path(checkouts))
        policy_src = fleet_policy_src or str(Path(fleet).resolve())
        reports = []
        for entry in stores:
            key = str(entry["store_key"])
            croot = found.get(key)
            if croot is None:
                rep = {
                    "store_key": key,
                    "management_classification": entry.get("management_classification"),
                    "compliance_state": entry.get("compliance_state"),
                    "policy_digest": None,
                    "enforcement_at": ((inv or {}).get("enforcement") or {}).get("enforcement_at") or WAVE3_ENFORCEMENT_AT,
                    "findings": ["JDEX-POLICY-UNKNOWN"] if entry.get("management_classification") == "managed" else [],
                    "jdex": {"enabled": None, "migrated_at": None, "inbox_stale": None},
                    "revision": None,
                    "note": "checkout not found under --checkouts",
                }
            else:
                schema, _ = load_schema(croot)
                rep = store_report(
                    croot, schema or {}, flag=policy_src, now=when, fleet_compliance=True, store_key=key, require_header=bool(fleet_policy_src)
                )
                rep.pop("_findings", None)
            reports.append(_attest(rep, croot, when) if attest else rep)
        codes = [c for rep in reports for c in rep.get("findings", rep.get("codes", []))]
        payload = {"ok": _exit_for(codes) == 0, "stores": reports, "count": len(reports)}
        if as_json:
            print(json.dumps(payload, indent=2))
        else:
            print(f"atlas jdex compliance — {len(reports)} store(s)")
            for rep in reports:
                print(f"  {rep['store_key']}: {', '.join(rep.get('findings', rep.get('codes', []))) or 'ok'}")
        return _exit_for(codes)
    r = store_root(root)
    schema, err = load_schema(r)
    if schema is None:
        _emit({"ok": False, "error": err or "missing contract"}, as_json, "compliance")
        return 3
    try:
        rep = store_report(r, schema, flag=fleet_policy_src, now=when, fleet_compliance=fleet_compliance)
    except fleet_policy.PolicyError as e:
        _emit({"ok": False, "error": str(e)}, as_json, "compliance")
        return 3
    findings = rep.pop("_findings")
    code = _exit_for(rep["findings"])
    out = _attest(rep, r, when) if attest else {**rep, "ok": code == 0}
    if as_json:
        print(json.dumps(out, indent=2))
    else:
        print(f"atlas jdex compliance — {rep['store_key']} ({rep['management_classification']}): {', '.join(rep['findings']) or 'ok'}")
        if not attest:
            for f in findings:
                print(f"  [{f.get('code')}] {f.get('msg')}")
    return code


# ---------------------------------------------------------------- check / verify


def check(root: str | None, fleet_policy_src: str | None, now: str | None, as_json: bool) -> int:
    r = store_root(root)
    schema, err = load_schema(r)
    if schema is None:
        _emit({"ok": False, "error": err or "missing contract"}, as_json, "check")
        return 2
    when = fleet_policy.parse_now(now)
    if not effective(schema)["jdex"]["enabled"]:
        _emit({"ok": True, "enabled": False, "findings": []}, as_json, "check")
        return 0
    findings, info = jdex.run_rules(r, schema, now=when, store_key=str(schema.get("atlas_id") or ""))
    crit = [f for f in findings if f.get("severity") == "critical"]
    payload = {"ok": not crit, "enabled": True, **info, "findings": findings}
    _emit(payload, as_json, "check")
    _ = fleet_policy_src
    return 2 if crit else (1 if findings else 0)


def verify(receipt: str, root: str | None, as_json: bool) -> int:
    """Verify a published migration: receipt, capability binding, redirects, raw bytes, compile."""
    r = store_root(root)
    try:
        mid = _receipt_id(receipt)
    except JdexCmdError as e:
        _emit({"ok": False, "error": str(e)}, as_json, "verify")
        return 2
    rp_rel = f"{MIGRATION_DIR}/{mid}.json"
    rp = r / rp_rel
    if has_symlink_component(r, rp_rel):
        payload = {"ok": False, "migration_id": mid, "problems": ["migration receipt crosses a symlink"]}
        if as_json:
            print(json.dumps(payload, indent=2))
        else:
            print(f"atlas jdex verify — {mid}: FAIL")
            print("  migration receipt crosses a symlink")
        return 4
    if not rp.is_file():
        _emit({"ok": False, "error": f"receipt {rp.relative_to(r)} not found"}, as_json, "verify")
        return 2
    data = json.loads(rp.read_text(encoding="utf-8"))
    payload = _verify_migration(r, mid, data)
    if as_json:
        print(json.dumps(payload, indent=2))
    else:
        print(f"atlas jdex verify — {mid}: {'ok' if payload['ok'] else 'FAIL'}")
        for p in payload["problems"]:
            print(f"  {p}")
    return 0 if payload["ok"] else 4


def _receipt_binding_problems(data: Any, mid: str, store_key: str) -> list[str]:
    """Problems binding a migration receipt to the requested migration id and this store."""
    if not isinstance(data, dict):
        return ["migration receipt must be an object"]
    problems: list[str] = []
    if type(data.get("receipt_version")) is not int or data.get("receipt_version") != 1:
        problems.append("migration receipt_version is missing or unsupported")
    if data.get("migration_id") != mid:
        problems.append("migration migration_id does not match the receipt filename")
    if not store_key or data.get("store_key") != store_key:
        problems.append("migration store_key does not match this store")
    return problems


def _rollback_inputs(r: Path, data: dict[str, Any]) -> tuple[str, list[dict[str, str]]]:
    """Validated ``baseline_tag`` and ``moves`` of a bound migration receipt."""
    tag = data.get("baseline_tag")
    if not isinstance(tag, str) or not tag or tag.startswith("-"):
        raise JdexCmdError(4, "migration receipt baseline_tag is missing or invalid")
    if gitcmd.git(r, "check-ref-format", f"refs/tags/{tag}", check=False).returncode != 0:
        raise JdexCmdError(4, "migration receipt baseline_tag is missing or invalid")
    moves = data.get("moves")
    if moves is None:
        moves = []
    if not isinstance(moves, list):
        raise JdexCmdError(4, "migration receipt moves must be a list")
    out: list[dict[str, str]] = []
    for m in moves:
        if not isinstance(m, dict) or not all(isinstance(m.get(k), str) and m[k] and not redirects.path_problem(m[k]) for k in ("from", "to")):
            raise JdexCmdError(4, "migration receipt moves must name store-relative from/to paths")
        out.append({"from": m["from"], "to": m["to"]})
    return tag, out


def _verify_migration(r: Path, mid: str, data: dict[str, Any], *, mesh_root: Path | None = None) -> dict[str, Any]:
    schema, _ = load_schema(r)
    store_key = str((schema or {}).get("atlas_id") or "")
    problems = _receipt_binding_problems(data, mid, store_key)
    if problems:
        return {"ok": False, "migration_id": mid, "rolled_back": False, "problems": problems}
    eff = effective(schema)["jdex"]
    migration_dir_linked = has_symlink_component(r, MIGRATION_DIR)
    if migration_dir_linked:
        problems.append("migration directory crosses a symlink")
    rollback_rel = f"{MIGRATION_DIR}/{mid}.rollback.json"
    rollback_linked = has_symlink_component(r, rollback_rel)
    if rollback_linked:
        problems.append("rollback receipt crosses a symlink")
    rolled_back = not migration_dir_linked and not rollback_linked and (r / rollback_rel).is_file()
    if not rolled_back:
        problems.extend(_consumer_problems(mesh_root or r, data))
        if not eff["enabled"]:
            problems.append("capabilities.jdex is not enabled")
        if eff.get("migration_receipt") != f"{MIGRATION_DIR}/{mid}.json":
            problems.append("capabilities.jdex.migration_receipt does not name this receipt")
    red, err = redirects.load(r)
    if err:
        problems.append(err)
    for m in data.get("moves") or []:
        target = m["from"] if rolled_back else m["to"]
        if not (r / target).exists():
            problems.append(f"{target} is missing")
        if not rolled_back and not redirects.is_inbox_path(m["to"]):
            if red is None:
                problems.append(f"former address {m['from']} cannot resolve without {redirects.REDIRECTS_FILE}")
                continue
            try:
                got, _ = redirects.resolve(red, r, m["from"], live_first=False)
            except redirects.RedirectError as e:
                got = None
                problems.append(str(e))
            if got != target:
                problems.append(f"former address {m['from']} does not resolve to {target}")
    tag = data.get("baseline_tag")
    if tag and gitcmd.git(r, "rev-parse", "-q", "--verify", f"refs/tags/{tag}", check=False).returncode == 0:
        if Counter(_raw_oids(r, tag)) - Counter(_raw_oids(r)):
            problems.append("raw blobs present at the baseline are missing at HEAD")
    # A detached worktree is not listed as a member of the live mesh: validate it in that mesh.
    with mesh_context(r, mesh_root or r):
        code, critical = mvcmd._compile_exit(r)
    if code not in (0, 1):
        problems.extend(
            [f"{c.get('id') or c.get('code')} {c.get('path')}: {c.get('msg')}" for c in critical[:5]]
            or [f"compile --migration-check exited {code}"]
        )
    return {"ok": not problems, "migration_id": mid, "rolled_back": rolled_back, "compile_exit": code, "problems": problems}


# ---------------------------------------------------------------- archive


def _set_registry_fields(text: str, ident: str, fields: dict[str, str]) -> list[str]:
    """Every candidate rewrite of a ``- id: <ident>`` entry with ``fields`` set (one per matching line)."""
    lines = text.splitlines(keepends=True)
    pat = re.compile(r"^(\s*)-\s*id:\s*['\"]?" + re.escape(ident) + r"['\"]?\s*$")
    out_texts: list[str] = []
    for i, line in enumerate(lines):
        m = pat.match(line.rstrip("\n"))
        if not m:
            continue
        indent = m.group(1) + "  "
        j = i + 1
        out = lines[: i + 1]
        seen: set[str] = set()
        while j < len(lines) and lines[j].startswith(indent) and not lines[j].lstrip().startswith("- "):
            key = lines[j].strip().split(":", 1)[0]
            if key in fields:
                out.append(f"{indent}{key}: {fields[key]}\n")
                seen.add(key)
            else:
                out.append(lines[j])
            j += 1
        out.extend(f"{indent}{k}: {v}\n" for k, v in fields.items() if k not in seen)
        out_texts.append("".join(out + lines[j:]))
    return out_texts


def _update_registry_entry(text: str, reg: jdex.Registry, target: jdex.JdexId, fields: dict[str, str], expect: dict[str, Any]) -> str:
    """Rewrite exactly the registry entry for ``target`` (scoped by system and category).

    A bare ``- id:`` line can repeat across systems, so each candidate rewrite is
    re-parsed and accepted only when ``target`` alone changed as ``expect``s.
    """
    before = reg.ids()
    pos = next((n for n, i in enumerate(before) if i is target), None)
    if pos is None:
        raise JdexCmdError(3, f"ID {target.id} is not registered")
    for cand in _set_registry_fields(text, target.id, fields):
        try:
            after = jdex.parse_registry_text(cand).ids()
        except jdex.JdexError:
            continue
        if len(after) != len(before):
            continue
        want = [vars(i) for i in before]
        want[pos] = {**want[pos], **expect}
        if [vars(i) for i in after] == want:
            return cand
    raise JdexCmdError(3, f"ID {target.id} not found as a '- id:' entry in the registry")


def _set_registry_status(text: str, reg: jdex.Registry, target: jdex.JdexId, closed: str) -> str:
    return _update_registry_entry(text, reg, target, {"status": "closed", "closed": f'"{closed}"'}, {"status": "closed", "closed": closed})


def archive(target: str | None, root: str | None, close_id: str | None, year: str | None, now: str | None, no_commit: bool, dry_run: bool, as_json: bool) -> int:
    """Two archival scopes: whole-ID closure (registry only) or partial archival into XX.09 Archive/YYYY/."""
    from ..core.schema_upgrade import acquire_store_lock, release_store_lock

    r = store_root(root)
    lock = None
    try:
        when = fleet_policy.parse_now(now)
        if close_id and target is None and not dry_run:
            try:
                lock = acquire_store_lock(r, "jdex-archive")
            except FileExistsError as e:
                raise JdexCmdError(5, "store writer lock is busy") from e
        schema, err = load_schema(r)
        if schema is None:
            raise JdexCmdError(2, err or "missing contract")
        if not effective(schema)["jdex"]["enabled"]:
            raise JdexCmdError(3, "JDex is not enabled for this store")
        reg, rerr = jdex.load_registry(r, schema)
        if reg is None:
            raise JdexCmdError(3, f"JDex registry unreadable: {rerr}")
        if bool(close_id) == bool(target):
            raise JdexCmdError(2, "pass either --close <AC.ID> (whole-ID closure) or <path> (partial archival)")
        if close_id:
            ident = reg.find(close_id)
            if ident is None:
                raise JdexCmdError(3, f"ID {close_id} is not registered")
            if sum(1 for i in reg.ids() if i.id == close_id) > 1:
                raise JdexCmdError(3, f"ID {close_id} is registered in more than one system; pass <SYS>.{close_id}")
            if ident.status == "closed":
                raise JdexCmdError(3, f"ID {close_id} is already closed")
            reg_rel = jdex.registry_rel(schema)
            text = (r / reg_rel).read_text(encoding="utf-8")
            new_text = _set_registry_status(text, reg, ident, _today(when))
            jdex.parse_registry_text(new_text)
            payload = {"ok": True, "scope": "whole_id_closure", "id": ident.id, "closed": _today(when), "path_churn": 0, "dry_run": dry_run, "commit": None}
            if not dry_run:
                dirty = [p for p in gitcmd.dirty_paths(r) if not p.startswith(mvcmd.IGNORED_DIRTY)]
                if dirty:
                    raise JdexCmdError(5, "working tree is not clean")
                (r / reg_rel).write_text(new_text, encoding="utf-8")
                gitcmd.git(r, "add", "--", reg_rel)
                if not no_commit:
                    gitcmd.git(r, "commit", "-q", "-m", f"atlas jdex archive: close {ident.id}")
                    payload["commit"] = gitcmd.head_commit(r)
            _emit(payload, as_json, "archive")
            return 0
        assert target is not None
        src = mvcmd._norm(target)
        ident = next(
            (i for i in reg.ids() if (folder := jdex.id_folder(r, reg, i)) and (src == folder or src.startswith(folder + "/"))),
            None,
        )
        if ident is None:
            raise JdexCmdError(3, f"{src} is not inside a registered JDex ID")
        cat = jdex.path_category(reg, ident.ac, ident.sys)
        cfolder = jdex.category_folder(r, reg, cat) if cat else None
        if not cfolder:
            raise JdexCmdError(3, f"category folder for {ident.ac} not found")
        yy = year or str(when.year)
        if not re.match(r"^[0-9]{4}$", yy):
            raise JdexCmdError(2, "--year must be YYYY")
        base = posixpath.basename(src)
        prefixed = base if base.endswith(".raw.md") or base.startswith(ident.id + " ") else f"{ident.id} {base}"
        dst = f"{cfolder}/{ident.ac}.09 Archive/{yy}/{prefixed}"
    except JdexCmdError as e:
        _emit({"ok": False, "error": str(e)}, as_json, "archive")
        return e.exit_code
    except (fleet_policy.PolicyError, jdex.JdexError, gitcmd.GitError, OSError) as e:
        _emit({"ok": False, "error": str(e)}, as_json, "archive")
        return 3
    finally:
        if lock is not None:
            release_store_lock(lock)
    return mvcmd.run(src, dst, str(r), dry_run=dry_run, reason="archived", restore=False, no_commit=no_commit, fleet_policy=None, now=now, as_json=as_json)

