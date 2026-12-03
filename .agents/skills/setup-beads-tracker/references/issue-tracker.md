# Issue Tracker

This repo tracks work with **Beads** via the `br` CLI (agent-first issue tracker). Issue IDs use the prefix `{prefix}`. A typical id is `{prefix}-3fe`. Children created with `--parent` are `{prefix}-3fe.1`, `{prefix}-3fe.2`, and so on. Commit subjects cite these ids, so they stay short.

Do **not** pass `--slug` to `br create`. A slug is embedded in the id (`{prefix}-some-words-abc`) and then in every child id.

Workspace data lives under `.beads/` (SQLite + `issues.jsonl`). Use `br where` to confirm the active workspace before mutating issue state.

Command reference: `br robot-docs guide`, or `br <command> -h` for one command. Do not run `br <command> --help`. The long help repeats every global flag, and its `--slug` example is how slug ids get created.

Do **not** run `br setup` in this repo unless a human explicitly asks.

## Finding work

Use `br ready` to find work that is open, unblocked, and not deferred.

Do not use `br list` to browse for the next task. If `br ready` returns nothing, check `br blocked` for stalled upstream work.

`br ready` does not look at triage labels. An open spec with no blockers stays in the ready list until its status is `in_progress`.

## Reading an issue

`br show <id>` once, for the leaf you are about to work. After `br create`, the printed id is enough. Do not show an issue whose body you just wrote.

`br show` prints the description and, separately, an acceptance-criteria field. Put the checklist in the description. Do not also pass `--acceptance`, or the checklist is printed twice.

`br dep tree` lists what an issue waits on. Children of a spec are `br dep tree -d up <id>`.

## Starting work

Before making code changes for an existing bead, claim it:

```bash
br update <id> --claim
```

Then inspect it:

```bash
br show <id>
```

Claim hygiene (agents):

- Claim **only** the bead for the work you are about to do — the id just printed by `br create`, or an open id from `br ready` / the user.
- **Never** `br update --claim` (or otherwise mutate) a bead from a prior finished change. Closed beads stay closed; reclaiming them rewrites `.beads/issues.jsonl` into the *next* change.
- Before claiming, if unsure, `br show <id>` and confirm status is not `closed`.
- Do not copy a previous `br update <old-id> --claim` from shell history when starting a new bead.

## Creating work

```bash
br create -t task -p P2 "Title" -d "Description"
```

No `--slug`.

For related work, create an epic first and attach children with `--parent`:

```bash
br create -t epic "Umbrella title"
br create -t task --parent <epic-id> "Child task"
```

That child id is `<epic-id>.1`.

When a spec has children, leave the spec body unchanged and take it out of the ready list:

```bash
br update <spec-id> -s in_progress
```

## When a skill says "publish to the issue tracker"

Create a Beads issue. Put the entire spec in the description (not a separate `.scratch/` file):

```bash
br create -t feature -p P1 --title "Spec: <name>" -l ready-for-agent --description-file path/to/spec.md
```

No `--slug`. Apply `ready-for-agent` at create time when the skill asks for that label (or via `br update <id> --add-label ready-for-agent`). A spec that is only waiting for review uses `needs-triage` instead, and is set `in_progress` once its children exist.

## When a skill says "fetch the relevant ticket"

Run `br show <id>` for that bead. For a spec's children, use `br dep tree -d up <id>` rather than showing every child body.

## Dependencies

```bash
br dep add <issue> <depends-on>
```

`<issue>` is the one that waits. `<depends-on>` is the blocker. Use `br dep list <id>` to inspect blockers.

## Updating and closing

Use `br update` for status, labels, description, acceptance criteria, and notes.

Use `br close <id> -r "Reason"` when work is complete. Prefer `br close <id> --suggest-next` when continuing through newly unblocked work.

Close **before** creating the implementation commit so `.beads/issues.jsonl` updates land with the code. Do not commit the work first and then close into a separate revision.

`br close` and the implementation commit are one atomic unit: close only as the immediate prelude to that commit. If you cannot commit yet — including when the user has not asked to commit — leave the bead `open` or `in_progress`. Do not close and then wait.

## Labels

Apply triage labels with `br update <id> --add-label <label>` or `br create ... -l <label>`. See `docs/agents/triage-labels.md`.

## Commits

When a commit implements a bead, end the subject with that bead’s id:

```text
Add Library Binding config ({prefix}-3fe.1)
```

Rules:

- **One leaf bead per commit.** Do not implement or close two leaf beads in one commit, and do not mention a second leaf id in the subject or body.
- **Close with the work.** `br close` (and claim) metadata in `.beads/issues.jsonl` belongs in the same commit as the implementation. Do not leave a follow-up commit whose only change is closing a bead (e.g. subject `Close …`).
- **Do not close without committing.** Closing a bead and leaving the close uncommitted (or closing when you are not about to commit) is wrong; keep the bead `in_progress` until close+commit can happen together.
- Finish, close, and commit the current leaf before starting the next one.
- Exception: when closing the last child of a Spec/epic, the parent Spec’s close may ride in that child’s commit’s beads metadata; the commit subject still uses the child id only.
