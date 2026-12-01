---
name: bridge-clean-worktrees
description: Run Bridge's clean-worktrees workflow when explicitly invoked as $bridge-clean-worktrees.
---

# Bridge workflow: clean-worktrees

---
arguments: {"positionals":[],"flags":[{"name":"baseBranch","flag":"--base-branch","type":"string"},{"name":"epic","flag":"--epic","type":"string"},{"name":"epicRunId","flag":"--epic-run-id","type":"string"}]}
---

# Clean Worktrees: $ARGUMENTS

This skill is explicitly invoked as `$bridge-clean-worktrees <input>`.
Treat the text after `$bridge-clean-worktrees` in the user's message as this workflow's input.
If no input follows the invocation, follow the canonical workflow's existing usage/error behavior.

This command clears the standing backlog of local Git worktrees. It shows every registered worktree, grouped into four populations, removes the ones proven merged, and asks **one** question before anything unproven moves to the recoverable system trash.

All cleanup policy belongs to the packaged `worktrees` CLI (`@bridge_gpt/mcp-server worktrees`). This command only runs it, presents its structured result, and asks for consent. It never decides on its own that a worktree is safe to remove.

Safety rules that hold for the whole command:

- **Unknown means keep.** Anything the CLI retained stays on disk. Never offer to override a retention, an incomplete inspection, or `scope_incomplete`.
- **No forced removal.** Never pass `--force` (or `-f`) to any Git command, never run a global `git worktree prune`, never run `git worktree unlock`, and never edit files under `.git/worktrees/` directly.
- **No permanent delete.** The trash is the only path for unproven work. If the trash command is missing or fails, the worktree stays and is reported. There is no `rm -rf` fallback.
- **The trash tier applies only with the shown plan token.** Trash is applied only through `--apply-trash <plan_token>` from the dry run this command showed, and only after the user approves that exact set.
- **Output carries only paths, branch names, PR numbers, and SHAs.** Never show the plan token, a credential, a header, a URL, raw CLI stderr, or the raw JSON document.

---

# Instructions

Execute every stage in order, in the main thread.

## Stage 0 — Parse arguments

Parse `$ARGUMENTS`. Accept only these flags, each at most once, in either the separated (`--flag value`) or equals (`--flag=value`) form:

- `--base-branch <branch>` — the base branch to prove merges against.
- `--epic <KEY>` — limit cleanup to one epic: `epic/<KEY>` plus every child branch of every run of that epic. Forward it as-is; never rebuild the epic's branch list yourself.
- `--epic-run-id <id>` — narrow `--epic` to one run. It requires `--epic`.

Reject anything else and stop with a short usage line: `Usage: $bridge-clean-worktrees [--base-branch <branch>] [--epic <KEY> [--epic-run-id <id>]]`. In particular, reject `--force`, `--older-than`, `--prune`, `--trash`, `--apply-trash`, and any other policy option: this command always uses the CLI's defaults, including the 14-day consented-trash age.

Validate `--base-branch` the same way `$bridge-start-tickets` does: after trimming it must be non-empty, at most 255 characters, must not start with `-`, and must not contain ASCII control characters. Validate `--epic` against `[A-Z][A-Z0-9_]*-[0-9]+`.

**Base branch.** Track `base_args`:

- When the user gave `--base-branch`, `base_args` is `--base '<branch>'`.
- When the user gave `--epic` but no `--base-branch`, `base_args` is empty: the CLI resolves the epic run's recorded `epic.base_branch` itself, and refuses with a base conflict when runs disagree.
- Otherwise `base_args` is empty, and the CLI resolves the repository's configured base from Bridge.

Never pass a literal `main` (or any other guessed branch) as a fallback. When no base is given, omit `--base` entirely.

**Scope.** Track `scope_args`: `--epic '<KEY>'` and, when given, `--epic-run-id '<id>'`. Empty for a repository-wide run.

## Packaged CLI launcher (`BAPI_MCP_CLI`)

Resolve the packaged-CLI launcher **once**, before the first shell-out below, and reuse that one resolved value for every packaged-CLI invocation in this command. Call it `<launcher>`.

- Read the `BAPI_MCP_CLI` environment variable.
- **Unset, empty, or whitespace-only** — `<launcher>` is exactly `npx -y @bridge_gpt/mcp-server`.
- **Otherwise** — `<launcher>` is that value, used verbatim as the command prefix (for example `node /absolute/path/to/mcp_server/build/index.js`).

Quote every dynamic argument (branch names, epic keys, run ids, paths) independently with POSIX single quotes: replace each `'` with `'\''`, then wrap the value in single quotes. Never concatenate an argument into the launcher value. Never put a credential, an API key, or an environment assignment carrying one into any command line. The CLI resolves Bridge credentials itself through the shared credential store.

## Stage 1 — One dry run

Run exactly once, with the Bash tool, capturing stdout and stderr separately:

```
<launcher> worktrees --prune --trash --dry-run --json <base_args> <scope_args>
```

This run changes nothing. It inspects every worktree and, when consented-trash candidates exist, writes a single-use trash plan and returns its `plan_token`.

**Validate before using.** Parse stdout as one JSON object. It is valid only when `worktrees` is an array whose entries each carry a string `path`, a `branch` (string or null), a `population` of `dot-worktrees`, `claude-agent`, `worktrunk-sibling`, or `other`, a `tier`, a `size_bytes` (number or null), a boolean `size_complete`, and an `outcome`; and when `missing_folder_registrations` and `trash_receipts` are arrays. If stdout is missing or invalid, report `Worktree cleanup unavailable: the worktrees command did not return a usable result.` and stop. Do not run any later stage, and do not show raw stderr.

Keep `plan_token` in memory only. Never print it, echo it, or include it in a preview or summary.

## Stage 2 — Present the plan

Show four population rows, always all four, in this order. A population with no worktrees shows `0 worktrees, 0 B`:

| Population | JSON `population` |
| --- | --- |
| `.worktrees/` | `dot-worktrees` |
| `.claude/worktrees/` | `claude-agent` |
| Worktrunk siblings | `worktrunk-sibling` |
| Other registered worktrees | `other` |

For each row show the worktree count and the size total (sum of `size_bytes`, in human units). Mark the total `approximate` when any entry in that population has `size_complete: false` or `size_bytes: null`.

Then list, per worktree, its path, branch, and what the CLI will do: `remove` or `auto-trash` (applied next, without asking), `consented trash` (part of the one question), or `retained` with its `retained_reasons`.

Then list:

- **Registrations whose folder no longer exists** — every path in `missing_folder_registrations`.
- **Trash receipts** — every entry in `trash_receipts`, shown as its recovery ref (`ref`) and HEAD SHA (`head`). These name worktrees moved to the trash earlier; restoring one is a manual step.

## Stage 3 — Apply the automatic tiers (no question)

Run once, with the same base and scope and **without** `--trash`:

```
<launcher> worktrees --prune --json <base_args> <scope_args>
```

This applies the remove and auto-trash tiers: proven-merged, clean worktrees are removed with a non-forcing `git worktree remove`, and proven-merged worktrees that hold only disposable ignored files move to the system trash. Validate the JSON as in Stage 1, then report **one line per worktree** whose `outcome` is not `listed` or `retained`, using the outcome from this result, never from the dry run: for example `Removed <path> (<branch>)`, `Moved to trash <path> (<branch>)`, `Kept <path> (<branch>): trash failed`. If this run's JSON is missing or invalid, report that the automatic tiers could not be confirmed, and do not claim anything was removed.

## Stage 4 — One question for the consented set

Build the question set from the **Stage 1 dry run only**:

- **Trash set** — entries with `tier` `consented_trash` (dirty, unmerged, or unproven worktrees older than the default 14 days). Include them only when Stage 1 returned a `plan_token`.
- **Missing-folder set** — the `missing_folder_registrations` paths, **only on a repository-wide run**. When `--epic` was given, list them but do not offer them: their epic membership cannot be established, so they are kept.

If both sets are empty, skip this stage. Otherwise ask **exactly one** question that shows every entry in both sets (path and branch for each), such as: `Move these N worktrees to the system trash and remove these M missing-folder registrations? Branches and recovery refs are kept.` No answer, an unclear answer, or a decline means **decline**: nothing in either set moves, and you report `Declined — nothing in the question's set was changed.`

Before asking, take a read-only registration snapshot for the missing-folder set: run `git worktree list --porcelain -z` and record, for each shown path, its `HEAD`, its `branch`, and whether a `locked` line is present (a lock with an empty reason is still a lock).

## Stage 5 — Apply only what was approved

**Trash set.** On approval, run once:

```
<launcher> worktrees --apply-trash '<plan_token>' --json <base_args>
```

Pass the token from the Stage 1 dry run and the same `--base` only if Stage 1 passed one. Never add `--prune`, `--trash`, `--dry-run`, `--epic`, `--epic-run-id`, `--branch`, or `--older-than`: the saved plan owns its scope. The CLI acts only on entries whose content fingerprint is unchanged; report each entry from this result's `outcome`: `trashed` as moved, `changed` as `Kept <path>: changed since the plan was shown`, and `trash_failed` or `trash_uncertain` as kept or uncertain. If the plan is missing, expired, already used, or refused, report that nothing from the trash set moved. Never generate a replacement plan and never apply a different token.

**Missing-folder set.** On approval, handle each path on its own:

1. Re-read `git worktree list --porcelain -z`. Keep the entry unless the same path is still registered with the same `HEAD` and `branch` as in the snapshot.
2. Confirm the folder is still absent (for example `test ! -e '<path>' && test ! -L '<path>'`). Keep the entry if the path exists again, is a symlink, or cannot be checked.
3. Confirm the fresh registration has no `locked` line. A locked registration is left alone and reported as `Kept <path>: locked`.
4. Only then run `git worktree remove '<path>'` — no `--force`, one path per command.

Report one line per entry: `Removed registration <path>` or `Kept <path>: <reason>`. Every other registration, including locked ones, stays in place.

## Stage 6 — Summary

End with a short summary: counts removed, moved to trash, kept, and declined, plus the four population totals from Stage 2. Use only paths, branch names, PR numbers, and SHAs.

Re-running the command is safe: each run is a fresh inspection, registrations already gone are simply absent, and a used plan token cannot be replayed.
