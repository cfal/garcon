---
title: "Troubleshooting"
description: "Diagnose unavailable executors, missing models, stuck queues, authentication issues and uncertain outcomes without duplicating work."
---

Start with the selected executor, not just the browser. Most operations have both a controller and an execution-machine context. Record the Garcon revision, target machine, operation and sanitized error before changing configuration.

## Local is unavailable

Check for `--without-local-executor` or a disabled `GARCON_LOCAL_EXECUTOR`. If startup reports a missing executor, restore the matching `garcon-executor` beside the controller or pass its absolute path with `--executor-binary`. The controller does not search `PATH` for Local.

## An executor is unavailable

Confirm the worker process is running and matches the controller revision. Check the configured connection direction, reachable URL, TLS certificate and private shared secret. The secret-bearing URL must not be pasted into public logs or issue reports.

For an outward-dialing worker, `GARCON_CONTROLLER_URL` must contain the full connection descriptor. The old `--connect` argument is rejected. For a listener, configure both TLS files, or explicit `--no-tls` only on a protected backend. Renewed certificate files require a restart.

Set `EXECUTOR_ID` to the worker UUID and run a bounded readiness check:

```sh
garcon-cli --runtime controller executor wait "$EXECUTOR_ID" --ready --timeout 60
```

An offline executor never falls back to Local. Do not change the target just to hide a connection failure if work must run on the original machine.

## Chats work but Files or Git do not

Inspect bulk health separately from the primary link. Proxies must support two simultaneous WebSocket upgrades to the configured endpoint. Bulk-dependent operations wait within their deadline and fail visibly; they do not reroute to Local or the primary channel.

Also check the project directory, ownership, tool availability and credentials on the executor. A host path outside a container mount is not available inside that container.

## A model or provider is missing

Check the selected machine's CLI installation and native login. **Other Agents** shows status and login commands, not an enable switch. For custom profiles, verify explicit executor assignment, endpoint protocol and saved model list. Discovery and testing need a ready executor; offline configuration edits alone do not validate connectivity.

`localhost` means the machine making the request. In Docker, it means the container, not the host. An Ollama endpoint reachable from a browser may still be unreachable from the executor. See [Local models](/local-models/).

## A queue stopped advancing

Inspect the queue pause reason, pending approval or structured question, executor readiness and last turn outcome. Manual pause, turn failure and completion uncertainty are different conditions. Correct the cause, review queued prompts and resume deliberately. Do not bypass a safety decision just to make the queue run.

## A workflow will not start

Check that the selected executor is ready and the project folder exists there. Choose **Save and run** to start a draft from a new saved revision.

## A Script request is refused

Open **Settings > Server > Executors**, choose the executor's **Permissions** and check the rule for that operation. A denied Script row in the chat links to those permissions. **Deny** is final. **Ask** waits for a person to answer in the chat, and an unattended turn cannot. A request that names a chat or executor on another machine needs a wider scope under **Where can Script work**. A legacy command uses the same rule as its Script function.

## A result is unknown

A lost connection or response may occur after the operation succeeded. Inspect current chat status, transcript, Git state or executor configuration before repeating a mutation. Preserve exact turn handles for CLI waits. Worker restart, expired reconnect grace and controller restart do not guarantee recovery of active execution.

Use native Reload only for integrations that expose it, and understand that it can replace the displayed history rather than reproduce every Garcon-only row.

## Authentication repair

Credential changes revoke old browser tokens. Sign in again on other devices. If storage durability is uncertain or authentication files are corrupt, inspect filesystem health and permissions, then resolve the storage problem and restart; do not disable authentication to work around a failed-closed state.

Logout does not stop work. A failed logout network request may remove local access without confirming server revocation. Close tabs and clear browser data on a shared computer; see [Security](/security/).

## A save conflicts

Another editor, agent or terminal may have changed the file since it was opened. Read the current revision, compare it with your draft, and reconcile deliberately. Do not assume retry means overwrite is safe. Browser recovery can retain drafts, but save important work before clearing local storage.

## Common questions

**Does Garcon synchronize repositories between machines?** No. Clone, mount or synchronize them yourself. Identical paths on two executors are separate filesystem identities.

**Can I keep working with an offline worker?** Saved workspace content remains visible, but new execution needs readiness. Some native work continues during temporary disconnection; that is not a fully offline workflow or a durable job queue.

**Can several people share one instance?** The current account model is single-user. Do not treat shared credentials as isolated accounts or executor grants as per-person access controls.

**Does moving a chat move its files?** No. Explicit handoff changes execution context; prepare the destination directory and toolchain first.
