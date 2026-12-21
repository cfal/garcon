---
title: "Docker workers"
description: "Run a Garcon executor container with separate persistent state, configure either connection direction and verify readiness."
---

Use the same image revision for the controller and every worker. The standalone `docker-compose.executor.yml` requires Docker Compose 2.30 or newer and keeps worker volumes separate from controller state.

## Prepare a dialing worker

This recipe requires an [HTTPS reverse proxy](/deployment/#reverse-proxy) reachable from the worker. Forward both WebSocket connections to the controller. Set the external HTTPS URL in the controller's `.env`, replacing the example hostname with your own.

```dotenv
GARCON_PUBLIC_URL=https://garcon.example.com
```

Without that setting, the container's wildcard listener advertises `ws://127.0.0.1` on the controller port. From the worker, that address points back to the worker itself.

Recreate the controller before generating the connection URL. From the controller checkout, run

```sh
docker compose up --no-build -d garcon
docker compose exec garcon garcon-cli executor create \
  --label 'Build machine' --direction executor-connects
```

Replace `<executor-id>` throughout with the returned UUID, omitting the angle brackets. Export the connection into a new private environment file without displaying it:

```sh
(
  set -euC
  umask 077
  printf 'GARCON_CONTROLLER_URL=' > executor.env
  docker compose exec -T garcon garcon-cli executor connection <executor-id> >> executor.env
)
```

Transfer that file securely to the worker host with owner-only permissions. Keep it out of version control and routine logs. Set `GARCON_EXECUTOR_ENV_FILE` to use a private path outside the checkout. Container administrators can inspect environment secrets; this does not isolate the credential from them.

On the worker host, use a checkout containing the Compose file and configure `.env`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

Confirm the worker can reach the proxy and trusts its TLS certificate before starting the container. Use a matching pinned `sha-<full commit SHA>` image for repeatable deployment. The project directory must be accessible to UID/GID 1000 and appears as `/projects` inside the container.

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml pull executor
docker compose -p garcon-worker -f docker-compose.executor.yml up --no-build -d
```

Do not combine this file with the controller Compose file. Use a distinct project name for every independent worker. The standalone recipe publishes no port because this worker connects outward.

## Run a listening worker

Create `executor-listen.yml` beside the Compose files. Remove the dialing credential source rather than configuring both directions:

```yaml
services:
  executor:
    env_file: !reset []
    environment:
      GARCON_CONTROLLER_URL: ""
    command:
      - garcon-executor
      - --project-base-dir
      - /projects
      - --listen
      - "19781"
      - --bind-address
      - 0.0.0.0
      - --tls-cert
      - /run/executor-tls/fullchain.pem
      - --tls-private-key
      - /run/executor-tls/key.pem
    ports:
      - "19781:19781"
    volumes:
      - /private/executor-tls:/run/executor-tls:ro
```

Restrict inbound traffic to the controller. Make TLS files readable by the non-root container account while keeping the key private. Use both files for every command in this mode:

```sh
docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml up --no-build -d
```

Reveal the listener URL into a new private file, not the terminal transcript:

```sh
(
  set -euC
  umask 077
  mkdir -p "$HOME/.config/garcon-onboarding"
  docker compose -p garcon-worker -f docker-compose.executor.yml -f executor-listen.yml \
    exec -T executor garcon-executor connection-url \
    --advertise-url wss://worker.example.com:19781/executor \
    > "$HOME/.config/garcon-onboarding/listener-connection.txt"
)
```

Securely transfer the file to the controller operator, then register it from the controller host:

```sh
docker compose exec -T garcon garcon-cli executor create \
  --label 'Listening worker' --direction controller-connects \
  --connection-url - < "$HOME/.config/garcon-onboarding/listener-connection.txt"
```

Behind a protected TLS proxy, replace both TLS flags with `--no-tls`, restrict the backend host binding to the proxy and advertise the external `wss:` URL. Restart the worker after certificate renewal.

## Verify and authorize

From the controller:

```sh
docker compose exec garcon garcon-cli executor wait <executor-id> --ready --timeout 60
```

Assign needed API profiles and authenticate native agents on the worker. Test browsing `/projects`, then run a harmless task. Leave the worker's [CLI rules](/executors/connect/#cli-grants) **Off** unless container processes need to control Garcon through the CLI. **Allow executor administration** is a separate switch.

## Persist and upgrade

Worker state lives under `/home/garcon/.garcon/executor` in its private volume. Native agent state, SSH, Git and skills use independent worker volumes. Recreating an image preserves them; deleting volumes does not. Add project language runtimes to a derived image because host-installed tools are unavailable inside the container.

Pull and recreate workers with the same selected revision as the controller. Inspect readiness and bulk health before resuming work. Do not rely on a restart to recover active turns or undelivered mutation replies.
