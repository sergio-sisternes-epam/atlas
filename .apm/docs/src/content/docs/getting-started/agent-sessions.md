---
title: Use Atlas from an agent
description: How SKILL.md routes an agent session through activation cards and one guided path per intent before it touches a store.
---

Atlas is designed to be operated by agents. The installed `SKILL.md` is a
**router**: it does not contain procedures itself. For every intent it names a
path module under `references/paths/`, and the agent must emit an activation
card and load that module before it acts. The CLI verbs (`recall run`,
`compile`, …) are tools used *inside* paths; they are not the paths.

## Ask in plain language

After installation, invoke the skill in an agent session:

```text
/atlas How can I get started?
/atlas Recall what we know about <topic> from the project Atlas.
/atlas Remember this decision and its source: <decision and source>.
```

The skill's description lists the triggers it answers to (for example *atlas
recall*, *atlas compile*, *remember knowledge*, *atlas help*, *atlas-memorise*,
*atlas-optimise*, *atlas restamp*). Unqualified "help" outside an Atlas
context is deliberately **not** routed to Atlas.

## Activation cards

Before a formal query or any store mutation, the agent emits the `mount` card
and loads `references/paths/mount.md`:

```text
skill: atlas
skill_path: <resolved Atlas skill directory>
mode: run | discussion
subject: atlas | <project>
path: mount
path_module: references/paths/mount.md
intent: <one line>
atlas_id: github.com/sergio-sisternes-epam/atlas-atlas
ref: main
root: <set after resolve>
```

Once `root` is resolved it emits an operational card for the real intent and
loads that module:

```text
skill: atlas
skill_path: <resolved Atlas skill directory>
mode: run | discussion
subject: atlas | <project>
path: recall | remember | work | landscape | schema | configure | ci | memory-migrate
path_module: references/paths/<path>.md
intent: <one line>
root: <atlas store root>
```

A missing `atlas_id` or an unloaded module means the entry is incomplete and
the agent must not proceed. Cards are rendered as fenced `text` blocks; an
unfenced field list does not satisfy the contract.

To **create** a store the agent emits path `init` instead of `mount`
(default `strategy: shared`; a `dedicated` store needs an existing `remote`,
and Atlas never creates the host repository). To **explain** Atlas without
touching a store it emits `help` or `getting-started`, which are read-only.

## The path registry

| Path | When |
| --- | --- |
| `mount` | Mount-if-missing and resolve `--root`. |
| `init` | New store; shared (`atlas` branch) by default or a dedicated existing remote. |
| `migrate` | Relocate a legacy skill store, or rehost shared ↔ dedicated. |
| `memory-migrate` | Assess, inventory or apply a named batch toward the memory model, including the opt-in restamp. |
| `recall` | Find or answer from a store. |
| `remember` | Write experiences, decisions, lessons, recipes; end on compile green. |
| `atlas-memorise` | Choose the four-layer write target, then hand off to `remember`. |
| `atlas-recall` | Navigate the four-layer model by loading `recall`. |
| `atlas-forget` | Drop memory with keep, vary or abandon. |
| `atlas-optimise` | Operator-chosen fill and tidy of a named target, dry-run first; never on install or compile. |
| `work` | Open, update or close `work_id` hubs. |
| `landscape` | On-demand competitor and symbiont research. |
| `schema` | Init, overlay install/new/uninstall, Atlas overlays from APM packages. |
| `configure` | SCHEMA 2.0 recall inspect, upgrade, explicit profile selection. |
| `ci` | Assess, install or repair CI for a mount. |
| `help` | Explain installed modules without running them. |
| `getting-started` | First-use purpose, prerequisites, first journey, storage choices. |

For raw admission, evidence and JDex operations the agent also reads
`references/raw-jdex.md`.

## The hard rules an agent follows

These rules from `SKILL.md` are what make an agent's use of Atlas predictable:

1. **Formal lookup is path `recall`.** Text and topic questions use
   `atlas recall run`; structural questions use `atlas graph
   nodes|edges|neighbours`. Unbounded whole-tree `grep`/`rg`/`find` is not
   recall.
2. **`staging/` never answers.** Compile hard-fails while staging is
   non-empty.
3. **Writes end on compile green.** `atlas compile --root <root>` must exit
   `0` before the agent claims memory is stored.
4. **`relates_to` and `kind` are authoritative**; a body `## Related` section
   is only a mirror.
5. **Work cluster.** Pages with a `work_id` link `work/<work_id>.md` with
   `kind: implements`.
6. **`log.md` is append-only** for structural store changes.
7. **Format-only questions go to the `okf` skill.**
8. **The write home is the active git repository.** No git repository means
   no persist; never write into the skill package.
9. **Contract mutations go through path `schema` and the CLI.** Never hand-edit
   `CONTRACT.json`, `SCHEMA.json` or `schema.d/`; recall policy changes go
   through path `configure`.
10. **Help explains; it does not execute.** Reading help for `mount` must not
    mount.

`SKILL.md` contains the full list, including the gated-inventory rule for
writing `lesson`, live `decision` or `recipe` pages and the wrong-frame
correction that hands off to the companion `discuss` skill.

## Run the CLI from the skill, not the project

Commands resolve against the installed skill directory, not the consumer
project:

```bash
python3 <atlas-skill>/scripts/atlas.py recall run "rotation" --root <atlas-root>
```

Paths `help` and `getting-started` may, only when the packaged baseline cannot
answer, `atlas resolve` an already registered checkout and run
`atlas recall run --engine grep` under their own card. They must not mount,
build indexes or run the operation being explained.

## Related pages

- [How Atlas works](/atlas/concepts/how-atlas-works/)
- [Agent and skill integration](/atlas/guides/agent-integration/)
- [CLI conventions](/atlas/reference/cli/)

## Sources

`SKILL.md`, `README.md`, `references/paths/mount.md`,
`references/paths/getting-started.md`, `references/paths/atlas-memorise.md`,
`references/raw-jdex.md`
