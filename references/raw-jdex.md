# Raw evidence and JDex

Resolve the store first and use the installed CLI's `--help` for complete options.
Raw admission requires an enabled raw capability and an admission service or
pre-admitted bundle. Use `atlas ingest` rather than hand-writing captures or
receipts. `--link` selects an existing memory; otherwise ingest prepares a
provenance memory. It connects the memory, gist and schema, checks the entire
chain in a private sibling checkout and atomically exchanges directories.
This needs a self-contained checkout, space for a copy, exclusive write
access and filesystem support for Linux `RENAME_EXCHANGE`. Reopen the
checkout by path after publication. Rerun the same command after interruption;
verified material is rechecked before rebuilding the private candidate.
`--no-commit` applies the same gates and leaves the complete chain staged.
`handoff.state: awaiting_trusted_publisher` identifies a **local** revision
and LFS OIDs, not remote acceptance. The trusted publisher must upload over
SSH and push `atlas`; only the server can accept the ref atomically. Staging
and raw captures are not recall results.

Use `atlas evidence <page> --edge N --max-tokens N` for bounded, untrusted
evidence. `evidence selector` prepares a hashed provenance selector;
`inspect` and `verify` report integrity findings. Fetch only when authorised.
Compile checks receipt structure and pointer bindings; this does not verify
admission. Ingest (including deduplication), passage reads, selectors and
signature verification require a trusted allowed-signers file. Only the
selected representation is streamed for a passage.

The raw page's required filename shape is a `page_contract` check. A
well-formed name with the wrong hash prefix is `RAW-HASH-MISMATCH`.
Missing mandatory `large_object_approval.ref_id` is `ADM-RECEIPT-INVALID`
(Storage receipt enforcement); the absolute LFS object ceiling is an
`ADM-LFS-SIZE` failure. These are blocking checks. `RAW-OVERSIZE` refers
only to the inline body limit.

The deployment supplies `/etc/atlas-client/deployment.json` or, if absent,
`$XDG_CONFIG_HOME/atlas/deployment.json` (default `~/.config/atlas/deployment.json`).
Keep configuration and trust files outside stores, on absolute, non-symlink
paths owned by the host or current user and not writable by others. Protect
the launch environment as well. The configuration is a JSON object:

- `raw_admission` and `jdex_checker` each pin `path` and `sha256`; the checker
  also requires `version` set to `0.1.1`. Command flags and environment
  variables cannot select another executable.
- `receipt_host` is the exact locked fleet hostname, not a pattern. Receipt
  validation also requires the store's `atlas_id`. `admission_allowed_signers`
  names the trusted SSH allowed-signers file.
- `raw_ingest_stores` maps approved store IDs to security domains.
  `restricted_evidence` maps store IDs to arrays of authorised effective
  user IDs. A process-wide assertion cannot grant access.
- `migration_holder` identifies the authenticated operator. For LFS stores,
  `lfs_backups` maps store IDs to the exact baseline commit confirmed backed
  up by the deployment. A local object cache does not establish coverage.

Use `atlas mv --dry-run` before moving store content; the move maintains
references and redirects. For JDex, assess with `jdex compliance` and
`jdex check`; plan migration with `jdex migrate --dry-run`, then explicitly
approve and apply the plan before publication. Respect the current fleet policy
and confidentiality boundary. Use `jdex archive` for archival rather than
manually moving or closing IDs. Resolve all blocking findings: staged compile
must exit 0.

`--local-only` stages without contacting origin and cannot publish. Coordinated
apply reserves `refs/atlas-lock/migration` and the remote pre-migration tag.
Publish from the `atlas` branch; validation requires the fetched `atlas` tip
to match the publication commit and consumers to resolve again. Server-side
ref protection, lock enforcement, backup and admission remain mandatory.
Retry interrupted apply with the identical approved plan. If verification
after pushing fails, retry `--publish` with the same migration ID. An
unexpected remote tip or changed lock requires steward reconciliation;
never rewind `atlas` or remove another writer's lock.

Compliance and migration require the official JDex 0.1.1 checker. The host
deployment pins its absolute path, version and SHA-256 under `jdex_checker`;
`ATLAS_JDEX_CHECKER` cannot override that pin. Tree checks use Git-tracked
files, including staged additions.

The approved schedule requires JDex for managed stores provisioned from
2027-02-12 (Europe/Madrid calendar), and all managed stores from
`2027-06-01T00:00:00+02:00`. Supply `provisioned_at` or `provisioned_on` in
the policy entry as a calendar date or an RFC 3339 instant. Missing or
conflicting provisioning dates cannot establish a legacy exemption.

During a source outage, `<project>/.atlas/policy/<issuer>/fleet-policy.json`
is usable only when the host binding pins its digest and host-local state
confirms it was cached within 14 days. A malformed or digest-mismatched live
policy is not an outage. Recall, dry runs and `--now` do not refresh the cache.
Freshness state is kept outside the checkout under
`$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default
`~/.local/state/atlas/fleet-policy-freshness/`). An unpinned binding or missing,
expired, or future freshness state becomes policy-unknown; checkout-controlled
timestamps and digests cannot authenticate the cache.
