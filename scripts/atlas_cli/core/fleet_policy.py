"""Managed-store fleet policy: binding, cache and the JDEX-* decision table.

Contract 0.14.0 ``managed_store_policy`` and cli-contracts sections 0.5 and 1.4.
A store is managed only when the authoritative inventory says so; local store
configuration can make a store stricter, never exempt it.
"""

from __future__ import annotations

import base64
import binascii
import datetime as dt
import hashlib
import json
import os
import re
import stat
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any
from zoneinfo import ZoneInfo

import yaml

from . import gitcmd
from .capabilities import (
    B18_NEW_STORE_EFFECTIVE_FROM,
    WAVE3_ENFORCEMENT_AT,
    effective,
    finding,
)
from .deployment import trusted_file
from .migration_history import validated_rollbacks
from .paths import has_symlink_component, join_under

ENV_VAR = "ATLAS_FLEET_POLICY"
BINDING_NAME = "fleet-policy.binding.json"
CACHE_MAX_AGE_DAYS = 14
REQUIRED_FIELDS = ("policy_version", "issued_at", "issuer", "namespaces", "enforcement", "new_store_rule", "stores")
STORE_REQUIRED = (
    "store_key",
    "steward",
    "management_classification",
    "confidentiality_boundary",
    "migration_wave",
    "compliance_state",
)
CLASSIFICATIONS = ("managed", "unmanaged", "retired", "archived")
CONFIDENTIALITY_BOUNDARIES = ("standard", "internal", "epam", "confidential_local_only")
COMPLIANCE_STATES = ("inventoried", "planned", "backed-up", "migrated", "validated", "steward-approved", "enforced")
MIGRATION_RECEIPT_RE = re.compile(r"^[0-9A-HJKMNP-TV-Z]{26}\.json$")
RFC3339 = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}"
    r"(?:\.[0-9]+)?(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])"
)


class PolicyError(ValueError):
    pass


class PolicyUnavailable(PolicyError):
    """Only an unavailable source permits last-known-good cache use."""


def parse_instant(value: str) -> dt.datetime:
    if not isinstance(value, str) or not RFC3339.fullmatch(value):
        raise ValueError("expected an RFC 3339 timestamp with a UTC offset")
    return dt.datetime.fromisoformat(value.upper().replace("Z", "+00:00"))


def parse_now(value: str | None) -> dt.datetime:
    if value is None:
        return dt.datetime.now(dt.timezone.utc)
    try:
        return parse_instant(str(value))
    except ValueError as e:
        raise PolicyError(f"bad --now value {value!r}: {e}") from e


@dataclass
class Binding:
    kind: str  # flag | env | host
    source: str
    digest: str | None = None


@dataclass
class PolicyState:
    binding: Binding | None
    policy: dict[str, Any] | None = None
    digest: str | None = None
    source: str | None = None  # live | cache
    unknown_reason: str | None = None
    entry: dict[str, Any] | None = None
    complete_namespace: bool = False
    notes: list[str] = field(default_factory=list)
    inventory_entry: dict[str, Any] | None = None

    def reconcile_inventory(self, inventory: dict[str, Any]) -> None:
        """Keep fleet enrolment authoritative without rewriting the published policy."""
        if self.entry is None:
            if inventory["management_classification"] == "managed" and not self.unknown_reason:
                self.unknown_reason = "enrolled managed store is missing from the fleet policy"
            self.entry = inventory
        elif self.entry != inventory:
            self.inventory_entry = inventory
            if any(self.entry.get(k) != inventory[k] for k in STORE_REQUIRED):
                self.unknown_reason = "fleet policy contradicts the authoritative inventory"

    @property
    def classification(self) -> str | None:
        entry = self.inventory_entry or self.entry
        return str(entry.get("management_classification")) if entry else None

    def block(self) -> dict[str, Any] | None:
        if self.binding is None and self.policy is None and not self.complete_namespace:
            return None
        enforcement = (self.policy or {}).get("enforcement") or {}
        return {
            "binding": self.binding.kind if self.binding else None,
            "source": self.source,
            "digest": self.digest,
            "classification": self.classification if self.entry else ("unknown" if self.unknown_reason else None),
            "compliance_state": (self.entry or {}).get("compliance_state"),
            "enforcement_at": enforcement.get("enforcement_at") or WAVE3_ENFORCEMENT_AT,
            "enforcement_status": enforcement.get("status"),
            "unknown_reason": self.unknown_reason,
        }


def resolve_binding(flag: str | None, project: Path) -> Binding | None:
    if flag:
        return Binding("flag", flag)
    env = os.environ.get(ENV_VAR, "").strip()
    if env:
        return Binding("env", env)
    xdg = os.environ.get("XDG_CONFIG_HOME") or str(Path.home() / ".config")
    host = Path(xdg) / "atlas" / BINDING_NAME
    unreadable = Binding("host", str(host), digest="unreadable-binding")
    try:
        info = host.lstat()
    except FileNotFoundError:
        return None
    except OSError:
        return unreadable
    try:
        if info.st_nlink != 1:
            return unreadable
        data = json.loads(trusted_file(host, project).read_text(encoding="utf-8"))
    except (OSError, RuntimeError, ValueError):
        return unreadable
    if (
        isinstance(data, dict) and isinstance(data.get("source"), str) and data["source"].strip()
        and ("digest" not in data or (isinstance(data["digest"], str) and re.fullmatch(r"sha256:[0-9a-f]{64}", data["digest"])))
    ):
        return Binding("host", data["source"], data.get("digest"))
    return unreadable


def _load_document(source: str, project: Path | None) -> tuple[bytes, dict[str, Any]]:
    data, doc, _fmt = _load_source(source, project)
    return data, doc


def _load_source(source: str, project: Path | None) -> tuple[bytes, dict[str, Any], str]:
    if source.startswith("atlas://"):
        from .identity import parse_pointer
        from .mesh_scope import (
            STATUS_OK,
            STATUS_UNMOUNTED,
            decode_path,
            discover,
            members,
        )

        try:
            ptr = parse_pointer(source)
            in_store = decode_path(ptr.in_store)
            mesh = discover(project or Path.cwd())
        except ValueError as e:
            raise PolicyError(f"cannot resolve {source}: {e}") from e
        except OSError as e:
            raise PolicyUnavailable(f"cannot resolve {source}: {e}") from e
        target = None
        for member in members(mesh):
            if member.atlas_id != ptr.atlas_id:
                continue
            if member.status == STATUS_UNMOUNTED:
                raise PolicyUnavailable(f"{source}: store {ptr.atlas_id} is not mounted")
            if member.status != STATUS_OK:
                raise PolicyError("invalid or excluded fleet policy source")
            target = join_under(member.root, in_store)
            if target is None or not in_store or has_symlink_component(member.root, in_store):
                raise PolicyError("unsafe fleet policy pointer")
            break
        if target is None:
            raise PolicyError(f"{source}: store is not a mesh member")
        path = target
    else:
        path = Path(source).expanduser()
    try:
        # Recall resolves the policy before filtering pages. A policy path must
        # never turn that metadata lookup into a read of evidence or its aliases.
        if any(p.name.lower().endswith((".md", ".raw.blob")) for p in (path, path.resolve())):
            raise PolicyError("fleet policy cannot be a store page or raw payload")
        info = path.stat()
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise PolicyError("fleet policy must be a regular file without hard links")
        data = path.read_bytes()
    except PolicyError:
        raise
    except (FileNotFoundError, TimeoutError, ConnectionError) as e:
        raise PolicyUnavailable(f"policy source unreadable: {e}") from e
    except (OSError, ValueError) as e:
        raise PolicyError(f"invalid policy source: {e}") from e
    fmt = _document_format(path)
    return data, _parse_document(data, fmt), fmt


def _document_format(path: Path) -> str:
    return "yaml" if path.suffix in (".yaml", ".yml") else "json"


class PolicyLoader(yaml.SafeLoader):
    # Validate the original timestamp spelling rather than PyYAML's coerced datetime.
    yaml_implicit_resolvers = {
        key: [rule for rule in rules if rule[0] != "tag:yaml.org,2002:timestamp"]
        for key, rules in yaml.SafeLoader.yaml_implicit_resolvers.items()
    }


def _parse_document(data: bytes, fmt: str) -> dict[str, Any]:
    try:
        if fmt == "yaml":
            doc = yaml.load(data.decode("utf-8"), Loader=PolicyLoader)
        else:
            doc = json.loads(data.decode("utf-8"))
    except (yaml.YAMLError, ValueError, RecursionError) as e:
        raise PolicyError(f"policy source unparseable: {e}") from e
    if not isinstance(doc, dict):
        raise PolicyError("policy document must be an object")
    try:
        return _normalise(doc)
    except (TypeError, ValueError, RecursionError) as e:
        raise PolicyError("invalid policy document") from e


def _digest(data: bytes) -> str:
    return "sha256:" + hashlib.sha256(data).hexdigest()


def _normalise(doc: dict[str, Any]) -> dict[str, Any]:
    out = json.loads(json.dumps(doc, default=str))
    return out


def validate_document(doc: dict[str, Any], require_header: bool = True) -> str | None:
    fields = REQUIRED_FIELDS if require_header else ("namespaces", "enforcement", "new_store_rule", "stores")
    missing = [k for k in fields if k not in doc]
    if missing:
        return f"policy document missing {', '.join(missing)}"
    if "issued_at" in doc:
        try:
            parse_instant(doc["issued_at"])
        except ValueError:
            return "policy issued_at is not RFC 3339"
    if "issuer" in doc and (not isinstance(doc["issuer"], str) or not doc["issuer"].strip()):
        return "policy issuer must be a non-empty string"
    namespaces = doc.get("namespaces")
    if not isinstance(namespaces, list):
        return "policy namespaces must be a list"
    for i, ns in enumerate(namespaces):
        if not isinstance(ns, dict) or not isinstance(ns.get("prefix"), str) or not ns["prefix"] or not isinstance(ns.get("complete"), bool):
            return f"namespaces[{i}] must be an object with a string prefix and a boolean complete"
    rule = doc.get("new_store_rule")
    if not isinstance(rule, dict):
        return "policy new_store_rule must be an object"
    if rule.get("effective_from") != B18_NEW_STORE_EFFECTIVE_FROM:
        return "policy new_store_rule.effective_from differs from the approved B18 date"
    if not isinstance(doc.get("stores"), list):
        return "policy stores must be a list"
    for i, s in enumerate(doc["stores"]):
        if not isinstance(s, dict):
            return f"stores[{i}] must be an object"
        miss = [k for k in STORE_REQUIRED if s.get(k) is None]
        if miss:
            return f"stores[{i}] missing {', '.join(miss)}"
        if s.get("management_classification") not in CLASSIFICATIONS:
            return f"stores[{i}] management_classification is invalid"
        if s.get("confidentiality_boundary") not in CONFIDENTIALITY_BOUNDARIES:
            return f"stores[{i}] confidentiality_boundary is invalid"
        if s.get("compliance_state") not in COMPLIANCE_STATES:
            return f"stores[{i}] compliance_state is invalid"
        if not isinstance(s["store_key"], str) or not s["store_key"].strip():
            return f"stores[{i}] store_key is invalid"
    enforcement = doc.get("enforcement")
    if not isinstance(enforcement, dict) or "enforcement_at" not in enforcement:
        return "policy enforcement.enforcement_at is required"
    try:
        instant = parse_instant(enforcement["enforcement_at"])
    except ValueError:
        return "policy enforcement.enforcement_at is not RFC 3339"
    if instant != parse_instant(WAVE3_ENFORCEMENT_AT):
        return "policy enforcement.enforcement_at differs from the approved Wave 3 instant"
    for name in ("enforcement", "new_store_rule"):
        if "status" in doc[name] and doc[name]["status"] not in ("proposed", "published"):
            return f"policy {name}.status must be proposed or published"
    return None


CACHE_DIR = (".atlas", "policy")
CACHE_FILE = "fleet-policy.json"


def _cache_project(project: Path) -> Path:
    from .index_location import IndexLocationError, external_project_root, is_store

    try:
        base = external_project_root(project) if is_store(project) else project
    except IndexLocationError as e:
        raise PolicyError(str(e)) from e
    if any(is_store(p) for p in (base, *base.parents)):
        raise PolicyError("policy cache must be outside the store")
    return base


def _cache_issuer(issuer: str | None) -> str:
    safe = re.sub(r"[^A-Za-z0-9._-]", "_", issuer or "unknown")
    return safe.replace(".", "_") if safe in (".", "..") else safe


def _cache_path(project: Path, issuer: str) -> Path:
    return _cache_project(project).joinpath(*CACHE_DIR, _cache_issuer(issuer), CACHE_FILE)


def _cache_unsafe(project: Path, *parts: str) -> bool:
    """True when a cache path under ``project`` crosses a symlink or leaves the project.

    Checked with ``lstat`` before any directory is created, enumerated or read,
    so a checkout-controlled link cannot redirect the cache elsewhere.
    """
    path = join_under(project, *CACHE_DIR, *parts)
    if path is None or has_symlink_component(project, *CACHE_DIR, *parts):
        return True
    try:
        path.resolve().relative_to(project.resolve())
    except (OSError, ValueError):
        return True
    return False


def _cache_source(source: str) -> str:
    try:
        return source if source.startswith("atlas://") else str(Path(source).expanduser().resolve())
    except (OSError, RuntimeError, ValueError) as e:
        raise PolicyError("invalid policy source path") from e


def _exclude_cache(project: Path) -> None:
    """Keep the last-known-good cache out of commits (local ``info/exclude`` only)."""
    if not gitcmd.is_repo(project):
        return
    try:
        rel = gitcmd.out(project, "rev-parse", "--git-path", "info/exclude")
        exclude = Path(rel) if Path(rel).is_absolute() else project / rel
        text = exclude.read_text(encoding="utf-8") if exclude.is_file() else ""
        if "/.atlas/policy/" not in text.splitlines():
            exclude.parent.mkdir(parents=True, exist_ok=True)
            exclude.write_text(text + ("" if not text or text.endswith("\n") else "\n") + "/.atlas/policy/\n", encoding="utf-8")
    except (OSError, gitcmd.GitError):
        pass


def _freshness_path(project: Path, source: str, digest: str) -> Path:
    state_home = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local" / "state")
    if not state_home.is_absolute():
        raise PolicyError("XDG_STATE_HOME must be absolute")
    key = hashlib.sha256(json.dumps([str(project.resolve()), source, digest]).encode()).hexdigest()
    path = state_home / "atlas" / "fleet-policy-freshness" / f"{key}.json"
    try:
        path.resolve().relative_to(project.resolve())
    except ValueError:
        return path
    raise PolicyError("policy freshness state must be outside the checkout")


def _write_record(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False) as handle:
            tmp = Path(handle.name)
            json.dump(data, handle)
        os.replace(tmp, path)
    finally:
        if tmp is not None:
            tmp.unlink(missing_ok=True)


def _read_freshness(project: Path, source: str, digest: str) -> dt.datetime | None:
    try:
        data = json.loads(_freshness_path(project, source, digest).read_text(encoding="utf-8"))
        if not isinstance(data, dict) or not isinstance(data.get("cached_at"), str):
            return None
        return parse_instant(data["cached_at"])
    except (OSError, ValueError, PolicyError):
        return None


def _write_cache(project: Path, doc: dict[str, Any], data: bytes, fmt: str, now: dt.datetime, source: str, *, pinned: bool) -> str | None:
    try:
        base = _cache_project(project)
        path = base.joinpath(*CACHE_DIR, _cache_issuer(doc.get("issuer")), CACHE_FILE)
        if _cache_unsafe(base, path.parent.name, path.name):
            return "policy cache path is unsafe"
        tracked = _tracked_caches(base)
        if tracked is None or str(path.resolve()) in tracked:
            return "policy cache must be untracked"
    except (OSError, PolicyError) as e:
        return f"policy cache could not be saved: {e}"
    _exclude_cache(base)
    record = {
        "cached_at": now.astimezone(dt.timezone.utc).isoformat(),
        "digest": _digest(data),
        "source": source,
        "format": fmt,
        "document": base64.b64encode(data).decode("ascii"),
        "policy": doc,
    }
    try:
        _write_record(path, record)
        if pinned:
            _write_record(_freshness_path(project, source, record["digest"]), {"cached_at": record["cached_at"]})
    except (OSError, PolicyError) as e:
        return f"policy cache could not be saved: {e}"
    return None


def _tracked_caches(project: Path) -> set[str] | None:
    """Cache files committed to the checkout (never trusted), or None when that cannot be established."""
    try:
        proc = gitcmd.git(project, "ls-files", "-z", "--full-name", "--", "/".join(CACHE_DIR), check=False)
        top = gitcmd.git(project, "rev-parse", "--show-toplevel", check=False)
    except gitcmd.GitError:
        return None
    if proc.returncode != 0 or top.returncode != 0:
        # Not a git checkout: nothing can be committed.
        return set()
    base = Path(top.stdout.decode("utf-8", "surrogateescape").strip())
    out = set()
    for rel in proc.stdout.decode("utf-8", "surrogateescape").split("\0"):
        if rel:
            out.add(str((base / rel).resolve()))
    return out


def _verified_cache(cache: dict[str, Any], pinned: str | None, require_header: bool) -> dict[str, Any] | None:
    """The cached policy re-derived from its stored bytes, or None when it cannot be authenticated.

    The digest is recomputed exactly as on the live path and must equal both the
    stored digest and the digest pinned by the binding; the ``policy`` field is
    never trusted on its own. Unpinned caches and older formats fail closed.
    """
    if not pinned:
        return None
    encoded, stored, fmt = cache.get("document"), cache.get("digest"), cache.get("format")
    if not isinstance(encoded, str) or not isinstance(stored, str) or fmt not in ("json", "yaml"):
        return None
    try:
        data = base64.b64decode(encoded.encode("ascii"), validate=True)
    except (binascii.Error, ValueError, UnicodeEncodeError):
        return None
    recomputed = _digest(data)
    if recomputed != stored or recomputed != pinned:
        return None
    try:
        doc = _parse_document(data, fmt)
    except PolicyError:
        return None
    if validate_document(doc, require_header):
        return None
    return doc


def _read_caches(project: Path) -> list[dict[str, Any]]:
    try:
        project = _cache_project(project)
    except (OSError, PolicyError):
        return []
    base = project.joinpath(*CACHE_DIR)
    out = []
    if _cache_unsafe(project) or not base.is_dir():
        return out
    tracked = _tracked_caches(project)
    if tracked is None:
        return out
    for p in sorted(base.glob(f"*/{CACHE_FILE}")):
        if _cache_unsafe(project, p.parent.name, p.name) or str(p.resolve()) in tracked:
            continue
        try:
            data = json.loads(p.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        if isinstance(data, dict) and isinstance(data.get("policy"), dict):
            out.append(data)
    return out


def _namespace_complete(doc: dict[str, Any], store_key: str) -> bool:
    namespaces = doc.get("namespaces")
    for ns in namespaces if isinstance(namespaces, list) else []:
        if isinstance(ns, dict) and ns.get("complete") is True and store_key.startswith(str(ns.get("prefix") or "\0")):
            return True
    return False


def _entry(doc: dict[str, Any], store_key: str) -> tuple[dict[str, Any] | None, str | None]:
    rows = [s for s in doc.get("stores") or [] if isinstance(s, dict) and s.get("store_key") == store_key]
    if not rows:
        return None, None
    if any(row != rows[0] for row in rows[1:]):
        return None, "contradictory entries for this store"
    return rows[0], None


def _last_known_good(
    project: Path, source: str, digest: str | None, now: dt.datetime, require_header: bool
) -> dict[str, Any] | None:
    if not digest:
        return None
    cached_at = _read_freshness(project, source, digest)
    if cached_at is None or not dt.timedelta() <= now - cached_at <= dt.timedelta(days=CACHE_MAX_AGE_DAYS):
        return None
    for cache in _read_caches(project):
        if cache.get("source") != source:
            continue
        try:
            if parse_instant(cache.get("cached_at")) != cached_at:
                continue
        except ValueError:
            continue
        verified = _verified_cache(cache, digest, require_header)
        if verified is not None:
            return verified
    return None


def load_state(
    store_key: str,
    flag: str | None,
    project: Path,
    now: dt.datetime,
    *,
    require_header: bool = True,
    write_cache: bool = True,
) -> PolicyState:
    """Read a binding; dry runs, recall and injected CLI clocks pass write_cache=False."""
    binding = resolve_binding(flag, project)
    state = PolicyState(binding)
    if binding is None:
        # Product default unless a cached policy declares a complete namespace for this id.
        for cache in _read_caches(project):
            if _namespace_complete(cache["policy"], store_key):
                state.complete_namespace = True
                state.unknown_reason = "no policy binding, but the atlas_id lies under a complete namespace"
                return state
        return state
    if binding.digest == "unreadable-binding":
        state.unknown_reason = "host policy binding file is unreadable"
        return state
    try:
        source = _cache_source(binding.source)
        data, doc, fmt = _load_source(binding.source, project)
        digest = _digest(data)
        problem = validate_document(doc, require_header)
        if problem:
            raise PolicyError(problem)
        if binding.digest and binding.digest != digest:
            raise PolicyError("policy digest does not match the binding")
        state.policy, state.digest, state.source = doc, digest, "live"
    except PolicyUnavailable as e:
        state.notes.append(str(e))
        cached = _last_known_good(project, source, binding.digest, now, require_header)
        if cached is None:
            state.unknown_reason = f"policy unavailable ({e}) and no last-known-good cache within {CACHE_MAX_AGE_DAYS} days"
            return state
        state.policy, state.digest, state.source = cached, binding.digest, "cache"
    except PolicyError as e:
        state.unknown_reason = f"policy unavailable ({e})"
        return state
    entry, contradiction = _entry(state.policy, store_key)
    state.complete_namespace = _namespace_complete(state.policy, store_key)
    if contradiction:
        state.unknown_reason = contradiction
        return state
    if state.source == "live" and write_cache:
        cache_note = _write_cache(project, state.policy, data, fmt, now, source, pinned=bool(binding.digest))
        if cache_note:
            state.notes.append(cache_note)
    if entry is None:
        if state.complete_namespace:
            state.unknown_reason = "store is missing from a complete namespace"
        return state
    state.entry = entry
    return state


def _last_enabled_jdex(root: Path) -> dict[str, Any] | None:
    """Find the pre-disable settings even after the downgrade has been committed."""
    if not gitcmd.head_commit(root):
        return None
    contracts = ("CONTRACT.json", "SCHEMA.json")
    revisions = gitcmd.out(root, "log", "--first-parent", "--format=%H", "-G", '"(jdex|enabled)"', "--", *contracts)
    for revision in revisions.splitlines():
        for name in contracts:
            content = gitcmd.out(root, "show", f"{revision}:{name}", check=False)
            if not content:
                continue
            try:
                previous = effective(json.loads(content))["jdex"]
            except ValueError:
                continue
            if previous["enabled"]:
                return previous
    return None


def migration_evidence(root: Path, schema: dict[str, Any] | None, state: PolicyState | None) -> list[str]:
    """Reasons the store counts as previously migrated (rolled-back migrations excluded)."""
    from .redirects import load as load_redirects

    reasons: list[str] = []
    entry = (state.entry if state else None) or {}
    key = str((schema or {}).get("atlas_id") or entry.get("store_key") or "")
    rolled_back = validated_rollbacks(root, key)
    if effective(schema)["jdex"].get("migrated_at"):
        reasons.append("capabilities.jdex.migrated_at")
    mig = Path(root) / ".atlas" / "jdex-migration"
    mig_rel = ".atlas/jdex-migration"
    if not has_symlink_component(Path(root), mig_rel) and mig.is_dir():
        for p in sorted(mig.iterdir()):
            receipt_rel = p.relative_to(root).as_posix()
            if (
                MIGRATION_RECEIPT_RE.match(p.name)
                and not has_symlink_component(Path(root), receipt_rel)
                and p.is_file()
                and p.name[:-5] not in rolled_back
            ):
                reasons.append(f"migration receipt {p.name}")
    red, _err = load_redirects(root)
    if red is not None:
        for e in red.entries:
            if isinstance(e, dict) and e.get("reason") == "jdex-migration" and str(e.get("migration_id")) not in rolled_back:
                reasons.append("redirects with reason jdex-migration")
                break
    try:
        previous = _last_enabled_jdex(root)
    except gitcmd.GitError:
        previous = None
        reasons.append("could not verify JDex downgrade history")
    if previous and Path(str(previous.get("migration_receipt") or "")).stem not in rolled_back:
        registry = str(previous["registry"])
        path = join_under(root, registry)
        if path and (has_symlink_component(root, registry) or path.is_file()):
            reasons.append("retained JDex registry after disablement")
        if red and any(
            re.search(r"(?:^|/)(?:[A-Z][0-9]{2}\.)?[0-9]{2}\.[0-9]{2}(?:\s|/|$)", str(e.get(field)))
            for e in red.active() for field in ("from", "to")
            if str(e.get("migration_id")) not in rolled_back
        ):
            reasons.append("retained JDex address redirects after disablement")
    migrated = COMPLIANCE_STATES[COMPLIANCE_STATES.index("migrated"):]
    for row in (entry, state.inventory_entry if state else None):
        if not row or row.get("compliance_state") not in migrated:
            continue
        if not isinstance(row.get("migration_id"), str) or row["migration_id"] not in rolled_back:
            reasons.append(f"policy compliance_state {row['compliance_state']}")
    if state and not reasons and entry.get("compliance_state") in migrated:
        # Only explicitly bound assertions can be superseded by a compensating commit.
        state.entry = {**entry, "compliance_state": "backed-up"}
    return reasons


def is_new_store(entry: dict[str, Any] | None, policy: dict[str, Any] | None, *, inventory: dict[str, Any] | None = None) -> bool:
    """B18 is a calendar day; use Wave 3's Madrid calendar for instants."""
    dates = set()
    try:
        for row in (entry, inventory):
            for name in ("provisioned_at", "provisioned_on"):
                if not row or name not in row:
                    continue
                value = row[name]
                if isinstance(value, str) and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", value):
                    dates.add(dt.date.fromisoformat(value))
                else:
                    dates.add(parse_instant(value).astimezone(ZoneInfo("Europe/Madrid")).date())
    except (ValueError, OverflowError, KeyError) as e:
        raise PolicyError("invalid managed-store provisioning date or calendar") from e
    if len(dates) != 1:
        raise PolicyError("missing or contradictory managed-store provisioning date")
    return dates.pop() >= dt.date.fromisoformat(B18_NEW_STORE_EFFECTIVE_FROM)


def enforcement_instant(policy: dict[str, Any] | None) -> dt.datetime:
    return parse_instant(WAVE3_ENFORCEMENT_AT)


def decide(
    root: Path,
    schema: dict[str, Any] | None,
    state: PolicyState,
    now: dt.datetime,
    *,
    store_key: str | None,
    fleet_compliance: bool = False,
) -> dict[str, Any] | None:
    """At most one JDEX-* policy finding, evaluated REGRESSION -> REQUIRED -> POLICY-UNKNOWN -> PENDING."""
    path = "CONTRACT.json"
    jdex_on = effective(schema)["jdex"]["enabled"]
    evidence = [] if jdex_on else migration_evidence(root, schema, state)
    if evidence:
        return finding("JDEX-REGRESSION", "critical", path, f"JDex disabled despite migration evidence ({'; '.join(evidence)})", store_key)
    if state.binding is None and not state.complete_namespace:
        return None
    enforcement_at = enforcement_instant(state.policy)
    if not jdex_on and state.classification == "managed":
        if now >= enforcement_at:
            return finding("JDEX-REQUIRED", "critical", path, f"managed store lacks JDex after enforcement ({enforcement_at.isoformat()})", store_key)
        try:
            if is_new_store(state.entry, state.policy, inventory=state.inventory_entry):
                return finding(
                    "JDEX-REQUIRED",
                    "critical",
                    path,
                    f"managed store provisioned on or after {B18_NEW_STORE_EFFECTIVE_FROM} requires JDex immediately (B18)",
                    store_key,
                )
        except PolicyError as e:
            state.unknown_reason = str(e)
    if state.unknown_reason:
        if fleet_compliance:
            return finding("JDEX-POLICY-UNKNOWN", "critical", path, f"managed status cannot be established: {state.unknown_reason}", store_key)
        return finding(
            "JDEX-POLICY-UNKNOWN", "warning", path, f"managed status cannot be established: {state.unknown_reason}", store_key, blocking=False
        )
    if jdex_on or state.classification != "managed":
        return None
    return finding(
        "JDEX-MIGRATION-PENDING",
        "warning",
        path,
        f"managed store has not migrated to JDex; enforcement at {enforcement_at.isoformat()}",
        store_key,
        blocking=False,
    )
