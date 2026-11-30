---
name: bridge-define-epic
description: Run Bridge's define-epic workflow when explicitly invoked as $bridge-define-epic.
---

# Bridge workflow: define-epic

Alias of `$bridge-define-tickets`: explore the codebase for a task, settle its acceptance criteria, and define the ticket or epic that delivers it.

This skill is explicitly invoked as `$bridge-define-epic <input>`.
Treat the text after `$bridge-define-epic` in the user's message as this workflow's input.
If no input follows the invocation, follow the canonical workflow's existing usage/error behavior.

---

# Instructions

This command is a permanent alias. It runs no recipe and makes no MCP calls of its own. It behaves exactly like `$bridge-define-tickets`: the run still decides the ticket shape, so it can end with one or two ordinary tickets when the work is not epic-sized.

If `$ARGUMENTS` is empty or whitespace-only, stop immediately and display:
```
Usage: $bridge-define-epic <prompt describing your task and goals> [--auto] [--allow-duplicate] [--max-children=N]
```

Otherwise, invoke, in this same session, with no notice:
```
$bridge-define-tickets [--auto] [--allow-duplicate] [--max-children=N] <prompt>
```

Forward every supplied token and the prompt text unchanged, in the order given. Do not re-validate the flags here: `$bridge-define-tickets` Stage 0 handles any invalid token or invalid child limit.

When this workflow runs in Codex, invoke this instead:

$bridge-define-tickets [--auto] [--allow-duplicate] [--max-children=N] <prompt>

In Claude and Cursor retain the slash-command form above.
