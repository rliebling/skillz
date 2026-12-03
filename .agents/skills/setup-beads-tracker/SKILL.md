---
name: setup-beads-tracker
description: >-
  Write docs/agents/issue-tracker.md for a repo that uses Matt Pocock's
  engineering skills with Beads (br) as the issue tracker. Use when
  setup-matt-pocock-skills asks which tracker to use, or when the user wants
  a Beads issue-tracker doc with a chosen 1–3 character id prefix.
---

# Setup a Beads issue tracker

Write `docs/agents/issue-tracker.md` from [references/issue-tracker.md](references/issue-tracker.md). That file is the whole tracker contract. Do not restate it here, and do not edit `to-tickets` or `setup-matt-pocock-skills`.

## Prefix

Ask for the id prefix when the user has not already chosen one. Accept 1–3 letters or digits. Reject anything else, including a hyphen. The skillz repo uses `z`.

## Write the file

If `docs/agents/issue-tracker.md` already exists, show the user its path and stop. Replace it only when they ask.

Read `references/issue-tracker.md`, replace every `{prefix}` with the chosen prefix, and write that text to `docs/agents/issue-tracker.md`.

During `setup-matt-pocock-skills` Section A, choose Beads rather than the GitHub default, and use this rendered text as the draft that skill shows before it writes.

## Agent skills pointer

If `CLAUDE.md` or `AGENTS.md` already has an `## Agent skills` section and that section does not point at `docs/agents/issue-tracker.md`, add this line under that heading:

```markdown
Issues are tracked with Beads (`br`, prefix `<prefix>`). See `docs/agents/issue-tracker.md`.
```

Do not create `CLAUDE.md` or `AGENTS.md`. Do not run `br setup`.
