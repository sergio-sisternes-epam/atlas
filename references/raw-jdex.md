# Raw evidence and JDex

Resolve the store first and use the installed CLI's `--help` for complete options.
Raw admission requires an enabled raw capability and an admission service or
pre-admitted bundle. Use `atlas ingest` rather than hand-writing captures or
receipts; link a memory page with `--link` when provenance is needed. Staging
and raw captures are not recall results.

Use `atlas evidence <page> --edge N --max-tokens N` for bounded, untrusted
evidence. `evidence selector` prepares a hashed provenance selector;
`inspect` and `verify` report integrity findings. Fetch only when authorised;
restricted evidence requires `ATLAS_EVIDENCE_AUTHORISED=1`.

Use `atlas mv --dry-run` before moving store content; the move maintains
references and redirects. For JDex, assess with `jdex compliance` and
`jdex check`; plan migration with `jdex migrate --dry-run`, then explicitly
approve and apply the plan before publication. Respect the current fleet policy
and confidentiality boundary. Use `jdex archive` for archival rather than
manually moving or closing IDs. Run compile and address critical findings.

During a policy outage, a checkout-local cache is usable only when the host
binding pins its digest and host-local state confirms it was cached within the
last-known-good window. Freshness state is kept outside the checkout under
`$XDG_STATE_HOME/atlas/fleet-policy-freshness/` (default
`~/.local/state/atlas/fleet-policy-freshness/`). An unpinned binding or missing,
expired, or future freshness state becomes policy-unknown; checkout-controlled
timestamps and digests cannot authenticate the cache.
