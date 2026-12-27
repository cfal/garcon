---
title: "Security and authentication"
description: "Understand Garcon account sessions, executor trust, provider credentials, CLI grants, encrypted connections and compromise response."
---

Garcon is a self-hosted, single-user control plane for trusted execution machines. Agents and terminal commands run with the selected machine account's authority. Garcon is not a sandbox for mutually untrusted agents.

## Account and sessions

First launch opens `/setup` to create an account. Authentication is enabled by default. **Settings > Server > Authentication** provides logout, username changes and password changes. Both credential changes require the current password.

A successful credential change retains the submitting tab's session and revokes previous browser tokens. Same-origin tabs adopt the replacement best effort; other devices must sign in again. Changing a login name does not change ticket ownership, assignments or historical author labels.

The controller owns private `auth.json` and `auth-sessions.json` files. External edits require a restart; concurrent writers are unsupported. Missing or corrupt session state fails closed. If a credential-change response is lost, sign in to determine the outcome rather than retrying blindly.

## Logout and shared computers

Logout revokes the current browser session, including tabs sharing it, but not other devices. It discards browser-local drafts and attempts to clear cached workspace data. This cleanup is best effort, not guaranteed erasure. Close all Garcon tabs and clear site data before leaving a shared computer.

Logout does not stop agents, terminal processes, executor connections or CLI capabilities. Already admitted work may finish. It cannot erase downloads, clipboard history, password-manager entries or external copies. Prefer private browsing and HTTPS on computers you do not own.

Restoring old authentication and session-registry backups can restore old authorization. Treat those backups as credentials.

## Executor trust

Each executor is a trusted machine and OS-account boundary. Provider subprocesses, files, native history, Git and terminals share that account's authority. Separate config roots do not isolate processes under the same OS account; use separate accounts or containers where isolation is required.

API profiles and assignments belong to the controller. An assigned worker can receive credentials when executing a provider request. Assume those keys are disclosed to the worker account. Unassigning a profile or disconnecting the worker cannot recall a disclosed key; rotate it at the provider after compromise.

Review [proxy settings](/providers/#provider-proxies) before saving a shared profile. Changing the route affects future requests from every assigned executor, and HTTP traffic is readable by the proxy.

Native logins, Git credentials, SSH keys and toolchains remain executor-local. A project filesystem boundary is not containment of arbitrary native commands.

## CLI grants

A worker's connection credential authenticates its link to the controller. Ordinary remote execution works with the worker's **CLI rules** set to **Off**, the built-in default for a new executor. Find them beside the executor's **Permissions** link under **Settings > Server > Executors**. Rules apply to the worker's OS account. Shell commands can use them even when the worker's Script rules are Off. See [permission boundaries](/permissions/#keep-boundaries-explicit).

Review both the [actions and scope](/executors/connect/#cli-grants). **Read-only** allows reads on the origin executor. **Privileged** allows every action except **Workspace maintenance** and turns executor administration off. **Admin** allows every action. **Custom** lets you allow specific actions on this executor, on known IDs anywhere, or across executors with shared search. Actions on other executors include starting work on Local and answering provider approvals.

**Allow executor administration** is a separate opt-in per remote worker. It is disabled by default and has no effect while CLI rules are **Off**. It permits executor administration, revealing connection secrets and assigning existing provider profiles to other machines. Those machines can receive provider credentials. It cannot change Script or CLI rules, and only the controller operator can change them.

Revoking a rule invalidates old authorization leases and cancels bridge waits best effort. It does not roll back admitted operations or stop unrelated running work.

## Encryption and connection credentials

Executor links require Noise shared-secret authentication and encryption in both directions, including over `ws:`. Use an independently generated random 32-byte secret for each executor. The underlying Noise library is new and unaudited; integration tests are not a security audit.

Use TLS as well. It protects outer transport metadata and verifies the endpoint certificate. Noise does not protect browser HTTP, hide traffic timing, eliminate denial of service or secure the CLI management API that returns full connection descriptors. Avoid unverified certificates; install the correct certificate or trusted private CA instead.

Connection URLs are credentials. Keep their `#secret` fragment out of commits, routine logs, screenshots and command arguments. Supply a dialing worker's URL using `GARCON_CONTROLLER_URL` from a private service secret. The worker consumes it before launching agent and terminal children, but administrators can still inspect the initial environment.

Listener credentials live in `<config-dir>/executor/executor-secret.json`; controller descriptors live in private `executors.json`. Restrict these files, parent directories, backups and TLS private keys to the operator account. Explicit connection-URL reveal commands print sensitive output.

## Compromise response

1. Contain network access and set the worker's **CLI rules** to **Off** under **Settings > Server > Executors**.
2. Stop native work on the worker as needed. Disabling an in-use executor or editing its connection can be refused; these controls are not an emergency process kill switch.
3. Disable the executor and replace its shared secret on both endpoints, retaining its ID when saved chats still reference it.
4. Rotate any provider, Git or other credentials disclosed to the compromised account.
5. Inspect accepted mutations and reconnect only after rebuilding trust in the worker.

For a listening worker, stop it, remove only its private listener-secret file, restart to generate a new secret, explicitly reveal it and update the controller descriptor. For a dialing worker, update the controller's saved connection with a new random secret and replace its service credential.

Disconnection is not cancellation. Native turns may continue during the reconnect grace; controller restart does not restore active execution state. See [executor recovery](/executors/#offline-and-disconnected-machines).
