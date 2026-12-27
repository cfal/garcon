---
title: "Connecting a machine"
description: "Connect a Garcon worker in either direction with TLS, private credentials, readiness checks and optional CLI rules."
---

Configure both ends with the same Garcon build. Connection URLs contain a secret: keep them out of commits, screenshots, agent transcripts, command arguments and routine logs.

## Choose a direction

| Connection | Use when |
| --- | --- |
| [Worker → controller](#worker-connects-outward) | The worker can reach the controller but does not accept incoming traffic. |
| [Controller → worker](#controller-connects-to-a-listener) | The worker has a stable address reachable from the controller. |

The arrow shows which machine opens the connection. Traffic flows both ways once connected.

## Prepare the controller

For a controller behind a TLS proxy, set its public URL explicitly. If mounted below a path, configure both values consistently:

```sh
garcon-controller \
  --base-path /garcon \
  --public-url https://controller.example.com/garcon/
```

This keeps the default loopback binding for a proxy on the controller host. For a container or separate proxy host, bind to a reachable interface and restrict direct backend access. Preserve the prefix at the proxy, which must support two concurrent WebSocket upgrades to the executor endpoint. Forwarded headers alone do not configure Garcon's public address.

## Worker connects outward

1. Open **Settings > Server > Executors** and add an executor that connects to the controller.
2. On the controller host, export the full connection URL with `garcon-cli --runtime controller executor connection <executor-id> --output ./worker-connection.txt`, using the executor ID the dialog shows. The browser never displays the URL, because its `#secret=...` fragment is a credential. The command refuses to overwrite an existing file.
3. Transfer the file privately to the worker and store it as a private file or service secret.
4. Start the worker with that credential in its environment, not a `--connect` argument:

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

Use mode `0600` and a trusted operator account for the credential file. Garcon consumes the variable before starting provider and terminal children, but privileged processes and service diagnostics can still inspect the initial environment.

## Controller connects to a listener

Start a worker with a certificate and private key readable by its account:

```sh
garcon-executor --listen 19781 --bind-address 0.0.0.0 \
  --tls-cert /private/fullchain.pem --tls-private-key /private/key.pem \
  --config-dir "$HOME/.garcon" --project-base-dir /srv/repos
```

Reveal the existing listener credential explicitly:

```sh
garcon-executor connection-url \
  --config-dir "$HOME/.garcon" \
  --advertise-url wss://worker.example.com:19781/executor
```

Paste that URL into a **controller connects to executor** entry. The reveal command does not start a worker or create a credential. Its stdout is sensitive. Replace wildcard bind addresses with a reachable hostname.

Behind a protected TLS proxy, use `--no-tls` instead of both TLS flags, restrict the raw listener to the proxy and advertise the external `wss:` URL. Do not combine TLS flags and `--no-tls`. Certificate renewal requires a worker restart.

## Verify the connection

Confirm readiness in Executors. Test directory browsing on the target, inspect its model catalog, then start a harmless task in the intended folder. Primary and bulk connection health are separate; inspect both if chats work but Files or Git do not.

Every connection uses mandatory Noise shared-secret encryption, including `ws:` connections. TLS also protects outer transport metadata and certificate identity. Do not enable unverified certificates as a routine fix for a bad hostname or missing CA. See [security](/security/).

To check a running app, [preview a remote change from your phone](/browser/#preview-a-remote-change-from-your-phone). Keep the dev server bound to the worker's localhost and open the tab on that worker.

## CLI grants

In **Settings > Server > Executors**, follow the remote worker's **Permissions** link and open **CLI rules**. Leave them set to **Off** unless processes running under the worker account need to issue Garcon CLI commands. The worker's Script rules are edited on the same page and apply independently.

| Preset | Actions |
| --- | --- |
| Off | Denies worker CLI access. The built-in default for a new executor, which can still run remote agents. |
| Read-only | Allows chat metadata, transcripts, ticket reads and schedule reads. |
| Privileged | Allows every action except **Workspace maintenance**, and turns **Allow executor administration** off. |
| Admin | Allows every action. |
| Custom | Sets each action to **Allow** or **Deny**. Editing a preset selects Custom. |

Each preset combines with a scope under **Where can the CLI work?**

| Scope | Direct actions on a known target | Chat lists and searches | Shared schedules |
| --- | --- | --- | --- |
| This executor only | Origin executor | Origin executor | Out of scope |
| Direct access to other executors | Any executor | Origin executor | Out of scope |
| All executors with shared search | Any executor | All executors | Subject to the schedule and related grants |

The executor running the CLI is the origin, and these rules belong to that worker alone. **This executor only** limits chat operations that target an executor to the worker's own chats. **Direct access to other executors** also allows a known chat or executor on any machine, including Local, while lists and searches stay on the worker. **All executors with shared search** also lists and searches across executors. Each operation still needs its own rule set to **Allow**. Separately granted operations that have no executor target, such as reading and updating tickets, reach workspace-wide data in every scope. The built-in defaults for a new executor are every action denied and the scope **This executor only**. **Defaults** in the Executors settings sets what new executors receive. The Local CLI is separate. It uses a private connection to the controller and has no CLI rules.

With **Start and resume chats** allowed, a worker can start a turn on an in-scope chat through `resume-async` with the chat's saved `manualBypass` or `bypassPermissions` mode, even when **Answer permission requests** and **Stop and control chats** are denied. Both resume commands also need **Chat metadata** and **Transcripts, search and exports**. **Stop and control chats** is required for steering and reading receipts. See [resuming through a gateway](/cli/#resuming-through-an-executor-gateway).

**Allow executor administration** is a separate switch and defaults off. Without it a worker cannot reveal connection credentials or assign providers. See [permission boundaries](/permissions/#keep-boundaries-explicit) and [CLI targeting](/cli/#runtime-and-execution-target).

## Docker workers

Use the repository's standalone `docker-compose.executor.yml` with Compose 2.30 or newer, a private `executor.env`, and separate worker volumes. Do not combine it with the controller Compose file or share state. [Docker workers](/executor-docker/) includes complete recipes for both directions.
