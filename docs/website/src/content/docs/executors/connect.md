---
title: "Connecting a machine"
description: "Connect a Garcon worker in either direction with TLS, private credentials, readiness checks and optional workspace CLI grants."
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

## CLI grants

**Allow workspace CLI access** is default-off and is not needed merely to run a remote agent. Enable it when worker-side shells or agents need to control the Garcon workspace. It grants workspace-wide operations, including work on other machines and permission decisions.

**Allow executor management via CLI** is a separate default-off administrative grant, effective only with workspace CLI access. New workers cannot grant themselves authority. See [CLI targeting](/cli/#runtime-and-execution-target).

## Docker workers

Use the repository's standalone `docker-compose.executor.yml` with Compose 2.30 or newer, a private `executor.env`, and separate worker volumes. Do not combine it with the controller Compose file or share state. [Docker workers](/executor-docker/) includes complete recipes for both directions.
