---
title: "Connecting a machine"
description: "Connect a Garcon worker in either direction with TLS, private credentials, readiness checks and optional CLI permissions."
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
2. Save the generated full connection URL in a private file or service secret on the worker. The URL has a `#secret=...` fragment.
3. Start the worker with that credential in its environment, not a `--connect` argument:

```sh
GARCON_CONTROLLER_URL="$(cat /private/controller-connection-url)" \
garcon-executor \
  --config-dir "$HOME/.garcon" \
  --project-base-dir /srv/repos
```

To export the URL on the controller without printing it, run `garcon-cli executor connection <executor-id> --output ./worker-connection.txt` with the actual executor ID. Transfer the new file privately to the worker. The command refuses to overwrite an existing file.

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

In **Settings > Server > Permissions**, expand the remote worker under **Executor permissions** (or follow its **Permissions** link from **Settings > Server > Executors**). Leave **CLI access** set to **Off** unless processes running under the worker account need to issue Garcon CLI commands.

| Mode | Operations and targets |
| --- | --- |
| Off | Denies worker CLI access. New workers start here and can still run remote agents. |
| Global | Uses **Remote CLI defaults** for rules and scope. Initially all operations are denied and scope is **This executor only**. |
| Custom | Allow or deny each rule, or keep **Global** to inherit **Remote CLI defaults**. Scope starts at **This executor only**. |
| Full | Allows every ordinary CLI operation on **All executors**, including Local. |

In **Custom**, **Start and resume** lets a worker start a turn on an in-scope chat through `resume-async` with the chat's saved `manualBypass` or `bypassPermissions` mode, even if **Answer provider permissions** and **Control running chats** are denied. Both resume commands also need **Chat metadata** and **Transcripts, search and exports**. **Control running chats** is required for steering and reading receipts. See [resuming through a gateway](/cli/#resuming-through-an-executor-gateway).

Select **All executors** only when the worker needs other targets. Even **Full** requires a separate [executor management grant](/security/#cli-grants) to reveal connection credentials or assign providers.

See [permission boundaries](/permissions/#keep-boundaries-explicit) and [CLI targeting](/cli/#runtime-and-execution-target).

## Docker workers

Use the repository's standalone `docker-compose.executor.yml` with Compose 2.30 or newer, a private `executor.env`, and separate worker volumes. Do not combine it with the controller Compose file or share state. [Docker workers](/executor-docker/) includes complete recipes for both directions.
