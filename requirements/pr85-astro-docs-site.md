---
type: "decision"
title: "PR #85: Astro documentation site contract"
created: "2026-12-22"
description: "PR #85 adds an Astro/Starlight documentation site confined to .apm/docs/, keeps the no-site/-on-main docs-branch guard intact, and makes GitHub Pages deployment opt-in."
origin: "derived"
sensitivity: "public"
relates_to:
  - path: requirements/pr84-sgmr-raw-and-jdex.md
    kind: related
  - path: requirements/pr86-rust-cli-coexistence-and-release.md
    kind: related
---

# PR #85: Astro documentation site contract

PR #85 adds an Astro/Starlight documentation site confined to .apm/docs/, keeps the no-site/-on-main docs-branch guard intact, and makes GitHub Pages deployment opt-in.

PR #85 (`feat/v0.15.0-astro-docs` -> #84) changes documentation, docs CI and
guard tests only. It changes no runtime code, so it adds no Python <-> Rust
mapping rows. PR #86 later extends the same site with `atlas-rs` install and
engine-selector pages.

## Decisions

| ID | Decision | Evidence (repo path) |
| --- | --- | --- |
| R85-SITE | The site is Astro + Starlight under `.apm/docs/` (55 content pages, 56 built including 404). Each page ends with a Sources list of the repository files it was derived from. APM never deploys `.apm/` from a root-`SKILL.md` package, so the site cannot leak into consumer installs. | `.apm/docs/` |
| R85-GUARD | The docs-branch guard is unchanged. There is no `site/` anywhere on `main`: the `ci.yml` job "No site/ on main (docs-branch guard)" fails if `site/` or `DOCS_BRANCH*` is tracked. `docs-site.yml` stays a stub (`if: false`) for the orphan `docs` branch plan. The consumer-install job also fails if `astro.config.*`, `content.config.ts` or `src/content/docs` reaches a consumer. | `.github/workflows/ci.yml`, `.github/workflows/docs-site.yml` |
| R85-DEPLOY | `.github/workflows/docs.yml` ("Atlas docs (Astro)") runs on PRs and on pushes to `main` that touch `.apm/docs/**`, and on `workflow_dispatch`. Its build job runs a confinement step (every Astro source tracked under `.apm/docs/`), `npm ci`, `npm run test:scripts`, `npm run check` and `npm run build`. Deployment through `actions/deploy-pages` runs only on `workflow_dispatch` from `main` with `publish: true` **and** `vars.ATLAS_DOCS_PUBLISH == 'true'`. `pages: write` / `id-token: write` are granted only to the deploy job, and actions are SHA-pinned. | `.github/workflows/docs.yml` |
| R85-HYG | Public-content hygiene: `check-sanitise.mjs` rejects real IPv4 addresses, token patterns, private keys, secret-store references, home paths and non-example e-mail addresses in sources and `dist/`. `.gitattributes` sets `.apm/docs/ export-ignore`, and `node_modules/`, `dist/` and `.astro/` are ignored. | `.apm/docs/scripts/`, `.gitattributes` |

## Traceability

- Guard tests: `scripts/test_ci_activation.py` (`AstroDocsSiteContractTests`, consumer-leak and confinement checks).
- Rust-port documentation added by #86 on top of this site: `getting-started/install.md`, `reference/cli/index.md`, `reference/environment.md`, `project/contributing.md`. See [PR #86](pr86-rust-cli-coexistence-and-release.md).
