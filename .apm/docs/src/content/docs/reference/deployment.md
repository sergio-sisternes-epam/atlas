---
title: Host deployment and trust
description: Reference for the host-owned deployment.json that pins the raw admission command, the JDex checker, receipt signers and per-store grants, with its lookup order, file-safety rules and failure modes.
---

Raw evidence and JDex depend on trust that a store cannot grant itself: which admission executable may sign receipts, which SSH key signs them, which stores may admit raw content, and who may read restricted evidence. Atlas reads all of this from one host-owned file, `deployment.json`. Atlas never reads it from a store, from a command-line flag or from an environment variable.

Host operators write and maintain this file. Store stewards ask for grants. Agents never create or edit it. Without it, the trusted paths fail closed: `atlas ingest`, every `atlas evidence` verb, compile for a JDex-enabled store and coordinated JDex migration.

## Where Atlas looks

Atlas checks two locations in order and uses the first file that exists:

1. `/etc/atlas-client/deployment.json`
2. `$XDG_CONFIG_HOME/atlas/deployment.json` (default `~/.config/atlas/deployment.json`)

If the system file exists, Atlas uses it even when it is invalid. There is no fallback to the user file. If neither file exists, the deployment is empty, so every grant and pin is missing.

## File safety rules

Atlas applies the same checks to `deployment.json` itself and to every file it names (the pinned executables and the allowed-signers file):

- The path is absolute and has no symlink anywhere in it.
- The path is outside the store, and no parent directory holds a store contract.
- The file is a regular file with exactly one hard link.
- The file and every parent directory are owned by root or by the current user, and none is group- or world-writable. The only exception is a root-owned sticky parent directory.

When `deployment.json` fails any of these checks or is not valid JSON, every consumer reports only `invalid deployment configuration`. The specific cause is not shown. Check the owner, mode, link count and path of the file and its parents. A file that is valid JSON but not an object gives `deployment configuration must be an object`.

Protect the launch environment as well. The guards below can only refuse; they cannot widen trust.

## Example

A complete synthetic `deployment.json`. Every value is illustrative: the digests and commit are placeholders, and `receipt_host` must be the fleet hostname that your operators supply (see [receipt host](#receipt-host)).

```json
{
  "raw_admission": {
    "path": "/opt/atlas-client/bin/atlas-raw-admission",
    "sha256": "sha256:1111111111111111111111111111111111111111111111111111111111111111"
  },
  "jdex_checker": {
    "path": "/opt/atlas-client/jdex/jdex_checker.py",
    "version": "0.1.1",
    "sha256": "2222222222222222222222222222222222222222222222222222222222222222"
  },
  "admission_allowed_signers": "/etc/atlas-client/allowed_signers",
  "receipt_host": "git.example.org",
  "raw_ingest_stores": {
    "git.example.org/example-org/example-atlas": "example-domain"
  },
  "restricted_evidence": {
    "git.example.org/example-org/example-atlas": [1000, 1001]
  },
  "migration_holder": "example-operator",
  "lfs_backups": {
    "git.example.org/example-org/example-atlas": "3333333333333333333333333333333333333333"
  }
}
```

Store ids are the `atlas_id` in each store's `CONTRACT.json`, compared exactly.

## Keys

| Key | Value | Used by | When missing or wrong |
|---|---|---|---|
| `raw_admission` | `{path, sha256}`. A single executable; no arguments, no shell splitting. `sha256` is bare hex or `sha256:` plus hex. | `atlas ingest` in source mode. Bundle mode (`--bundle`) does not run it. | `FAIL [ADM-INTERNAL]: untrusted admission command: …`, exit 5. |
| `jdex_checker` | `{path, version, sha256}`. `version` must be `"0.1.1"`. Atlas runs it as `python -I <path>` with a 120-second timeout. | Compile of a JDex-enabled store, `atlas jdex check`, `atlas jdex compliance`, `atlas jdex migrate` planning. | Compile reports critical `JDEX-RULE` `JD018: JDex v0.1.1 checker unavailable: …`; the `jdex` verbs refuse. |
| `admission_allowed_signers` | Path to an SSH allowed-signers file, checked with the file safety rules. | `atlas ingest` (including deduplication), `atlas evidence show`, `selector`, `inspect` and `verify`. | `ADM-SIGNER-UNTRUSTED` `… trusted admission allowed-signers file is not configured`, exit 4. |
| `receipt_host` | The exact locked fleet hostname. | Receipt schema validation everywhere: compile, ingest and evidence. | Every receipt fails with `$.store_key: missing or mismatched deployment receipt host`: critical `ADM-RECEIPT-INVALID` in compile, exit 4 in ingest and evidence. |
| `raw_ingest_stores` | Object: store id → security domain. The domain must equal the store's `capabilities.raw.security_domain`. | `atlas ingest` preflight, in source and bundle mode. | `FAIL [ADM-RAW-DISABLED]: store and security domain are not enabled for raw admission in the deployment`, exit 3. |
| `restricted_evidence` | Object: store id → array of integer effective user IDs. | `atlas evidence show` and `selector` when the receipt sensitivity is `restricted`. | `restricted evidence requires authorisation for this store and user`, exit 3. |
| `migration_holder` | A slug, `[a-z0-9][a-z0-9-]*`, naming the authenticated operator. It is not an e-mail address. | Coordinated `atlas jdex migrate --apply` and `--publish`: it owns the migration lock. | `deployment must identify the authenticated migration_holder`; the migration refuses. |
| `lfs_backups` | Object: store id → the exact 40-hex baseline commit that the deployment has confirmed is backed up. | `atlas jdex migrate --apply`, also with `--local-only`, when the baseline holds Git LFS pointers. | `LFS backup coverage is not confirmed for this store and baseline revision`. A local LFS object cache does not count. |

A restricted grant is checked before the receipt signature. With a grant, a signature failure still exits 4. `atlas evidence inspect` and `verify` do not need a grant: they report integrity, not content.

## Match-only guards

These flags and variables never select a file or an executable. If one is set, its value must equal the pinned path exactly, otherwise the command fails closed. If it is unset, Atlas uses the pin.

| Guard | Must match | Mismatch |
|---|---|---|
| `atlas ingest --admission-cmd` | `raw_admission.path` | `FAIL [ADM-INTERNAL]: --admission-cmd differs from trusted deployment`, exit 5 |
| `ATLAS_RAW_ADMISSION_CMD` | `raw_admission.path` | `FAIL [ADM-INTERNAL]: untrusted admission command: ATLAS_RAW_ADMISSION_CMD differs from the deployment pin`, exit 5 |
| `--allowed-signers` (`ingest`, `evidence inspect`, `evidence verify`) | `admission_allowed_signers` | `allowed-signers override differs from trusted deployment`, exit 4 |
| `ATLAS_ADMISSION_ALLOWED_SIGNERS` | `admission_allowed_signers` | as above |
| `ATLAS_JDEX_CHECKER` | `jdex_checker.path` | `ATLAS_JDEX_CHECKER differs from the deployment pin`, reported as `JD018` |

There is no `PATH` lookup, no built-in JDex fallback and no discovery of checkers or admission commands. A guard cannot stand in for a missing pin: with no `admission_allowed_signers` key, `--allowed-signers` still gives `trusted admission allowed-signers file is not configured`.

## Exit codes by cause

| Cause | Command | Exit |
|---|---|---|
| Store not granted in `raw_ingest_stores`, or the domain differs | `atlas ingest` | `3` (`ADM-RAW-DISABLED`) |
| Fleet policy is bound but has no entry for the store, or is unknown | `atlas ingest` | `3` (`ADM-POLICY-UNKNOWN`) |
| Store is `confidential_local_only` (fleet entry or contract) | `atlas ingest` | `3` (`ADM-RAW-DISABLED`) |
| Restricted receipt without a UID grant | `atlas evidence show`, `selector` | `3` |
| Signers not configured, unsafe, or a guard mismatch | `atlas ingest`, every `atlas evidence` verb | `4` (`ADM-SIGNER-UNTRUSTED`) |
| Signature missing or does not verify | `atlas ingest`, every `atlas evidence` verb | `4` (`ADM-UNSIGNED`, `ADM-SIGNATURE-INVALID` or `ADM-SIGNER-UNTRUSTED`) |
| `receipt_host` missing or wrong | `atlas ingest`, `atlas evidence` | `4` (`ADM-RECEIPT-INVALID`) |
| Admission command not pinned, unsafe, digest mismatch, or a guard mismatch | `atlas ingest` | `5` (`ADM-INTERNAL`) |

Real output from a scratch store with raw enabled and no deployment file:

```text
$ atlas ingest "$SOURCE" --dir notes --slug meeting-notes
atlas ingest — FAIL [ADM-RAW-DISABLED]: store and security domain are not enabled for raw admission in the deployment
[exit 3]
```

The same store with a `raw_ingest_stores` grant but no `raw_admission` pin:

```text
atlas ingest — FAIL [ADM-INTERNAL]: untrusted admission command: no pinned raw_admission in deployment configuration
[exit 5]
```

And `atlas evidence verify` with no `admission_allowed_signers`:

```text
atlas evidence verify — 0 envelopes, 0 payloads verified, 0/0 signatures
  CRITICAL [ADM-SIGNER-UNTRUSTED] .atlas/receipts: signatures unchecked: trusted admission allowed-signers file is not configured
FAIL
[exit 4]
```

## Receipt host

Every admission receipt carries a `store_key`. It must equal the store's `atlas_id`, and its first segment must equal `receipt_host`. Atlas also checks `receipt_host` against a digest of the locked fleet hostname that is built into the client. Any other value fails. A store can hold valid receipts only if its `atlas_id` is on the fleet host, and only on a host whose deployment names that host. Ask your operators for the value; do not guess it.

## Signers file

Receipts are signed with an Ed25519 SSH key, embedded in the receipt. Atlas verifies them with `ssh-keygen -Y verify`, principal `kings-guard-admission`, namespace `atlas-admission-receipt-v1`. The allowed-signers file holds the admission service's public key only:

```text
kings-guard-admission namespaces="atlas-admission-receipt-v1" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA...
```

The signing key stays with the admission service. Never put it in a store or on an agent host.

## Fleet policy binding and freshness

Fleet policy is separate from `deployment.json`, but it is also host state. Atlas finds the binding in `--fleet-policy`, then `ATLAS_FLEET_POLICY`, then `$XDG_CONFIG_HOME/atlas/fleet-policy.binding.json`. The last-known-good cache lives under the project at `.atlas/policy/`. Trusted freshness state lives at `$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default `~/.local/state/atlas/fleet-policy-freshness/`). The cache is used only during a real source outage, with a pinned digest, within 14 days. See [fleet policy](/atlas/concepts/fleet-policy/).

## Raw publication topology

Raw admission spans several trust zones:

1. **Host-owned trust inputs.** `deployment.json`, the pinned admission executable and the allowed-signers file are on the admission host, outside every store.
2. **A self-contained admission checkout.** `atlas ingest` needs a plain clone of the store. A mounted submodule or a linked worktree does not qualify.
3. **Local preparation.** `atlas ingest` verifies the capture and builds the raw, memory, gist and schema chain. It ends in `awaiting_trusted_publisher` (or `staged` with `--no-commit`) and pushes nothing.
4. **Trusted publisher.** A separate, trusted step uploads the LFS objects over SSH and pushes the `atlas` branch.
5. **Server acceptance.** Only the server can accept the ref. A capture is published once the server accepts it.

The [capture guide](/atlas/guides/capture-evidence/#where-ingest-runs) walks through each step.

## Source of truth

This page derives from the bundled reference `references/raw-jdex.md`. Read the installed copy at `$ATLAS_SKILL/references/raw-jdex.md`, or [on GitHub](https://github.com/sergio-sisternes-epam/atlas/blob/main/references/raw-jdex.md). Where the two differ, the CLI's behaviour is what counts. Report the difference.

## Sources

- `references/raw-jdex.md`
- `scripts/atlas_cli/core/deployment.py`
- `scripts/atlas_cli/core/receipts.py`
- `scripts/atlas_cli/core/migration_refs.py`
- `scripts/atlas_cli/core/jdex.py`
- `scripts/atlas_cli/core/fleet_policy.py`
- `scripts/atlas_cli/commands/ingest.py`
- `scripts/atlas_cli/commands/evidence.py`
- `scripts/atlas_cli/commands/jdex_cmd.py`
