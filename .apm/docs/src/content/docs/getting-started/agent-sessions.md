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

Before it acts, the agent picks the first card from the intent:

| Intent | First card | Then |
| --- | --- | --- |
| Query or change an existing store | `mount` | The operational card for `recall`, `remember`, `work`, `schema` and so on |
| Create a store | `init` | Further work runs on the new `root` |
| Relocate a skill store or move between shared and dedicated | `migrate` (with `migrate_mode`) | The migrate procedure, for one own store per run |
| Explain Atlas without touching a store | `help` or `getting-started` | Nothing: these paths are read-only |

Mount-first applies only to the first row. `init`, `migrate`, `help` and
`getting-started` start with their own card.

### Mount, then operate

After the [Quickstart](/atlas/getting-started/quickstart/), the store
`github.com/example-org/example-project` is mounted on its shared `atlas`
branch. A request such as `/atlas Recall what we know about CLI pinning`
starts with the `mount` card for that store, and the agent loads
`references/paths/mount.md`:

```text
skill: atlas
skill_path: <project>/.agents/skills/atlas
mode: run
subject: example-project
path: mount
path_module: references/paths/mount.md
intent: recall what we know about CLI pinning
atlas_id: github.com/example-org/example-project
ref: atlas
root: <set after resolve>
```

`skill_path` is the installed skill directory (`$ATLAS_SKILL` in the
[shorter command](/atlas/getting-started/install/#a-shorter-command)), and
`<project>` is your project root. The mount path stops if there is no Git
repository. Otherwise it mounts the store only if it is missing, runs
`atlas resolve github.com/example-org/example-project` and copies the printed
path into `root`. The agent then emits the operational card and loads that
module:

```text
skill: atlas
skill_path: <project>/.agents/skills/atlas
mode: run
subject: example-project
path: recall
path_module: references/paths/recall.md
intent: recall what we know about CLI pinning
root: <project>/.atlas/github.com/example-org/example-project
```

`path` is one of `recall`, `remember`, `work`, `landscape`, `schema`,
`configure`, `ci` or `memory-migrate`. A missing `atlas_id` or an unloaded
module means the entry is incomplete and the agent must not proceed. Cards are
rendered as fenced `text` blocks; an unfenced field list does not satisfy the
contract.

:::note[The maintainers' default store]
The `mount` card printed in `SKILL.md` names
`github.com/sergio-sisternes-epam/atlas-atlas` on `ref: main`. That is the
Atlas maintainers' companion store, which holds knowledge about the Atlas skill
itself. It is the default when the subject is Atlas, not the store your
project created. For project work, the card names your own store id, `ref` and
resolved `root`, as above.
:::

## Worked scenarios

Each scenario shows what the agent emits and where it must stop. The cards
follow `SKILL.md` and the path modules it names; the inventories are examples
of content, not a fixed format.

### Create a store

`/atlas Set up Atlas for this project.` The agent emits `init` instead of
`mount` and loads `references/paths/init.md`:

```text
skill: atlas
skill_path: <project>/.agents/skills/atlas
mode: run
subject: example-project
path: init
path_module: references/paths/init.md
intent: create the shared Atlas for example-project
strategy: shared
remote: https://github.com/example-org/example-project.git
atlas_id: github.com/example-org/example-project
root: <set after resolve>
```

`strategy` defaults to `shared`, which keeps knowledge on the project's own
`atlas` branch, and `remote` defaults to the project's `origin`. The agent
stops if there is no Git repository. It then runs
`atlas store init --strategy shared --json` and `atlas resolve` with the new
id, and sets `root`, exactly as in
[Quickstart Step 1](/atlas/getting-started/quickstart/#step-1-create-the-shared-store).
For `strategy: dedicated` the `remote` must be an existing repository: if it
is missing, the agent asks for it and stops. Atlas never creates the host
repository.

### Remember a lesson: design the inventory first

`/atlas Remember the lesson from the last upgrade: bump the CLI pin and run
compile in the same pull request.` The agent emits `mount` and then a
`remember` card for the same store. Because the page is a `lesson`, it designs
an inventory before writing anything: proposed path, type, a one-line claim
and the source URIs.

```text
inventory
1. path:   release/compile-after-pin-bump.md
   type:   lesson
   claim:  Bump the pinned Atlas CLI and run atlas compile in the same pull request.
   source: https://github.com/example-org/example-project/pull/42
```

The same `remember` card covers this step; there is no second card. Human
approval is not a default gate, so with no hold requested the agent writes the
page, runs `atlas compile`, fixes index cues if those are the only findings,
and compiles again. It reports the memory as stored only when compile exits
`0`. The inventory is required for `lesson`, live `decision` and `recipe`
pages, not for an episodic `experience`.

### The human asks to review first

`/atlas Remember these two decisions, but let me review them before you save.`
A request to review, calling the persist important, or saying "hold" or
"approve first" creates a hold. The agent shows the inventory and stops. It
writes and compiles none of those pages until the human approves the inventory
or names the subset to keep.

A hold exists only when the human asks for one. Silence does not create a
hold, and neither does a reply such as "interesting".

### Persistence is declined

There are two common ways a write ends without persisting:

- **The human cuts the set.** After a hold, "only save the first one" means
  the agent writes and compiles that page alone. "Don't save these" means it
  writes nothing and does not claim anything was stored.
- **There is no Git repository.** Paths `mount` and `remember` stop at their
  first step. The CLI refuses as well:

  ```text
  atlas resolve: no git repository (refuse to resolve)
  ```

  The exit code is `2`. The agent tells the human that knowledge can only be
  persisted from a Git repository. It never falls back to writing into the
  skill package.

### The human rejects a thesis

During a session the human says: "That's the wrong comparison, terminate this
branch." An explicit kill like this is the trigger; the model disagreeing with
a page is not. The agent stops writing the dead frame and identifies two
pages:

```text
atlas_root:   <project>/.atlas/github.com/example-org/example-project
subject_node: the page holding the rejected comparison
living_node:  the page holding the correct thesis (created during terminate if it is missing)
```

It then loads the companion `discuss` skill and that skill's
`references/paths/terminate.md`, and follows it on this store. `discuss`
owns the termination procedure. If `discuss` is not installed, the agent stops
and tells the human that this path needs the companion skill; it does not
improvise the procedure.

The dead branch is never deleted, and a page marked `kva: terminated` is never
flipped back to `forming`. If the living branch is about a different subject,
path `remember` adds a new `<name>.schema.md` linked to the prior schema and
cued in the folder `index.md`; a work hub such as `hub.md` stays where it is.
After compile is green, the agent answers only from the living pages and the
recorded exit reason.

## Retire, reject or close: a short lifecycle

Path `atlas-forget` drops memory that an operator names; it never runs on
install or compile. For each page the operator chooses keep, vary or abandon.
A separate path, `work`, keeps an effort's pages connected. Using the
Quickstart's `release/` folder:

| Situation | Path | What changes |
| --- | --- | --- |
| The pin memory is still right | `atlas-forget`, keep | Nothing is written. |
| The pinned version changes | `atlas-forget`, vary, which loads `remember` | The memory is rewritten and the change cascades to its owning gist and schema. Sibling schemas are not rewritten. |
| The team retires the guidance | `atlas-forget`, abandon, which loads `discuss` terminate | The page gets `kva: terminated` and drops out of default recall. The file stays. Its gist and schema are separate pages, so name them too if they should go. |
| The human rejects a thesis mid-session | `discuss` terminate, as in the scenario above | The dead frame is marked terminated and a living page records the correct thesis. |
| The release effort finishes | `work`, close | The hub gets `status: done`, `log.md` gets one bullet and compile runs. |

Abandon is not file deletion, and there is no `kva: abandon` or `kva: keep`
value: keep, vary and abandon are actions, not field values.

The work cluster is two edges. The hub `work/cli-pinning.md` lists its
children (frontmatter excerpt):

```yaml
type: work
work_id: cli-pinning
status: done
relates_to:
  - path: release/pin-cli-version.memory.md
    kind: related
```

Each child that carries the `work_id` points back with `kind: implements`
(excerpt):

```yaml
work_id: cli-pinning
relates_to:
  - path: work/cli-pinning.md
    kind: implements
```

If a child sets `work_id` without that edge, compile exits `1` with
`[page_contract] release/pin-cli-version.memory.md: work_id set but no relates_to kind=implements`.
Like any new folder, `work/` also needs its own `index.md`.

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
3. **Writes end on compile green.** `atlas compile --root "$store"` must exit
   `0` before the agent claims memory is stored.
4. **`relates_to` and `kind` are authoritative**; a body `## Related` section
   is only a mirror.
5. **Work cluster.** Pages with a `work_id` link `work/<work_id>.md` with
   `kind: implements`.
6. **`log.md` is append-only** for structural store changes.
7. **Format-only questions go to the `okf` skill.**
8. **The write home is the active Git repository.** No Git repository means
   no persist; never write into the skill package.
9. **Contract mutations go through path `schema` and the CLI.** Never hand-edit
   `CONTRACT.json` or `schema.d/`; recall policy changes go
   through path `configure`.
10. **Help explains; it does not execute.** Reading help for `mount` must not
    mount.

`SKILL.md` contains the full list, including the designed-inventory rule for
`lesson`, live `decision` and `recipe` pages and the wrong-frame correction
that hands off to the companion `discuss` skill. The
[worked scenarios](#worked-scenarios) show both.

## Run the CLI from the skill, not the project

Commands resolve against the installed skill directory (`$ATLAS_SKILL`), not
the consumer project. With the
[`atlas` shorthand](/atlas/getting-started/install/#a-shorter-command) defined
from the project root:

```bash
store="$(atlas resolve github.com/example-org/example-project)" && test -n "$store" &&
  atlas recall run "CLI pinning" --root "$store"
```

Without the shorthand, write `python3 "$ATLAS_SKILL/scripts/atlas.py"` in
place of `atlas`.

Paths `help` and `getting-started` may, only when the packaged baseline cannot
answer, `atlas resolve` an already registered checkout and run
`atlas recall run --engine grep` under their own card. They must not mount,
build indexes or run the operation being explained.

## Related pages

- [How Atlas works](/atlas/concepts/how-atlas-works/)
- [Agent and skill integration](/atlas/guides/agent-integration/)
- [CLI conventions](/atlas/reference/cli/)

## Sources

- `SKILL.md`
- `references/paths/mount.md`
- `references/paths/init.md`
- `references/paths/remember.md`
- `references/paths/work.md`
- `references/paths/atlas-forget.md`
- `references/paths/getting-started.md`
- `references/paths/atlas-memorise.md`
- `references/recipes/gated-memory-building.md`
- `references/recipes/terminate-wrong-path.md`
- `references/raw-jdex.md`
- `scripts/atlas_cli/commands/resolve.py`
- `scripts/atlas_cli/commands/validate.py`
