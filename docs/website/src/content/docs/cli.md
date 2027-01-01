---
title: "CLI workflows"
description: "Discover executors and models, start visible chats, wait for exact turns and inspect uncertain outcomes through the Garcon CLI."
---

The native Rust CLI ships alongside the controller and executor. Release binaries run without Bun or a Rust toolchain. The CLI operates ordinary visible Garcon chats through a running controller. Run `garcon-cli` under the same OS account as the controller or executor. Discover exact agents, models and providers instead of guessing IDs.

## Runtime and execution target

`--config-dir` selects the local configuration root. `--runtime controller|executor|auto` selects the authenticated local origin. `--executor local|<uuid>` selects where new work runs through that origin. These options are not interchangeable.

The CLI connects over private local IPC. Automatic selection works when exactly one role has an endpoint. If both exist, specify the role explicitly. In Docker, run the CLI inside the container. See [connection rules](/cli-reference/#connection-rules).

Remote gateway use requires the worker's [CLI rules](/permissions/#cli-rules) to allow the operation and target. Executor administration is a separate switch. Resumes and forks retain a chat's saved executor and reject a replacement `--executor` option.

## Discover and start

```sh
garcon-cli --runtime controller executor list --json
garcon-cli --runtime controller list agents --json
garcon-cli --runtime controller list models --executor <executor-id> --agent codex --json
garcon-cli --runtime controller start-async \
  --executor <executor-id> --cwd /srv/project \
  --agent codex --model <model-id> 'Review the changes without editing files.'
```

Cross-executor starts require an explicit absolute target `--cwd`. The CLI does not expand remote `~` or inspect that path on its own machine. Add `--parent <chat-id>` for a delegation relationship; it does not inherit settings or copy context.

`start` waits; `start-async` returns the accepted chat and turn IDs. Both create visible work. `--json` yields structured results; diagnostics go to stderr. Retain both IDs for exact-turn waiting.

## Resume and inspect

```sh
garcon-cli --runtime controller resume-async <chat-id> 'Check the regression test.'
garcon-cli --runtime controller status <chat-id> --messages 20
garcon-cli --runtime controller wait <chat-id> --turn <turn-id> --json
garcon-cli --runtime controller stop <chat-id>
```

Use the exact returned turn handle with `wait` when a later turn must not satisfy your wait. `resume-async --allow-steer` permits supported active-turn guidance. Permission decisions require current request identities; retrieve fresh status rather than approving a stale prompt.

### Resuming through an executor gateway

Both resume commands need an in-scope chat, **Chat metadata and snippets** and **Read transcripts** for the snapshot, then **Start and resume chats** for Run.

- `resume-async` inherits saved permissions, including `manualBypass` and `bypassPermissions`. With `--allow-steer`, only a busy Run (409 `SESSION_BUSY`) leads to Steer. That also requires **Control running chats**. A denied action ends the attempt.
- Same-agent `resume` never steers. To start a turn on a chat saved with either bypass mode, choose a supported mode with `--permissions`.
- **Control running chats** is also required to read receipts. If polling fails on the same controller after `start`, `resume` or a prompted `fork`, execution may continue. Check the chat and turn IDs printed on stderr before resubmitting. JSON stdout stays empty.

## Reference families

| Task | Commands |
| --- | --- |
| Catalogs | `list agents`, `list models`, `list providers`, text or script snippet discovery |
| Execution | `start`, `start-async`, `resume`, `resume-async`, `fork`, `fork-async`, `wait`, `status`, `stop` |
| Context | `chats`, `search`, `read`, `export`, `handoff`, `lookup-native-session` |
| Organization | Rename, tag, archive and metadata operations described in CLI help |
| Approvals | `permission-decision`, `permission-answer` |
| Work records | `ticket list/read/create/update/claim/release/close` and related operations |
| [Browser tabs](/browser/) | `browser open`, `browser snapshot`, `browser release` |
| [Schedules](/schedules/) | `schedule list`, `schedule show`, `schedule history`, `schedule disable` |
| Machines | `executor list/create/update/connection/wait/enable/disable/delete` and provider assignment |

See the [CLI reference](/cli-reference/) for complete examples or run `garcon-cli --help` for the commands in your installed build.

## Mutations and retries

Do not automatically retry an executor create, chat start or other mutation after losing its reply. Inspect state first. Ticket mutations have a specific deduplicated retry identity: retain the printed request ID, store ID, payload and resolved runtime. A different role or executor is a different authority and does not deduplicate the original write.
