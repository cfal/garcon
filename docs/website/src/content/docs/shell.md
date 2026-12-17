---
title: "Shell chats and Notes"
description: "Run recorded shell commands or keep plain and Markdown notes in Garcon, with clear limits on process state and model usage."
---

Shell provides command/result conversations without a model provider. Notes modes use the same history surface for plain text or sanitized Markdown. Both still belong to an executor and project.

## Select a mode

Create a new chat, choose Shell, then choose Sh, Bash, Zsh, Fish, Notes or Notes (Markdown) from the available catalog. Command shells are discovered on the executor's PATH. Linux and macOS advertise Shell; Windows executors do not.

Changing mode requires an idle chat with no queued user or control input. This prevents text queued as a note from becoming an executable command.

## Command semantics

Each submission starts a fresh process. Only its confirmed working directory continues to the next command. Variables, exports, aliases, functions, shell options and activated environments do not persist. Put dependent commands in one multiline submission.

```sh
cd packages/api
export TEST_MODE=focused
bun test
```

Filesystem changes persist normally. Non-login startup configuration runs for each invocation; terminal-dependent setup can behave differently over pipes. Use an [interactive terminal](/terminals/) for programs that require a TTY.

Stdout and stderr appear after process exit and output draining, not as live output. Prefix a command with `/md ` or `/markdown ` to render stdout as sanitized Markdown; stderr stays literal. Relative links refer to the command's starting directory.

## Literal input

Shell does not automatically interpret ordinary slash commands, file mentions, snippets or preambles. Attachments are disabled. Explicit snippet insertion and prose refinement remain authoring tools, not shell-safe validation. Inspect their output before running it.

The app's confirmed standalone `/clear` action is intercepted; variants such as `/clear argument` are ordinary input. Printed Garcon command envelopes are inert output, not controller instructions.

## Notes

Notes saves the exact submitted text without starting a shell process, loading startup files or producing an assistant reply. Formatting is stored per message, so changing mode does not restyle earlier notes. Copy returns the original source.

Notes is not an offline notepad: the executor and project are still required. Automatic title generation can send the first note to the configured AI model when enabled. Review **Automation** settings if you intend notes to stay entirely out of model requests.

## Stop, fork and handoff

Stop is best effort and does not roll back filesystem effects. Inspect actual state after an uncertain command. Shell forks copy history and directory without executing the copied commands. Shell can hand off to an AI agent; handoffs into Shell are rejected. Its `/compact` does not provide native AI compaction.
