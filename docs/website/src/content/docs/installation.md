---
title: "Installation"
description: "Install Garcon on Linux x86-64 or macOS on Apple Silicon, from source or with Docker, prepare project mounts and agent credentials, and keep controller and worker builds aligned."
---

Install a controller first. Add executors only when you need another machine's repositories, credentials or compute. Controllers and workers should run the same Garcon commit.

After the first run, [start Garcon at login](/services/) with systemd, a macOS LaunchAgent or Windows Task Scheduler.

## Linux and macOS

<span id="linux-x86-64"></span>

Use the installer on Linux x86-64 or macOS on Apple Silicon. On Intel Macs, [build from source](#source-installation). On Linux arm64, use [Docker](#docker) or [build from source](#source-installation).

The controller, executor and CLI are native Rust programs. You only need Rust and Bun to build Garcon from source.

Install Git and the agent CLIs you plan to use separately. Workbench Push needs Git 2.29 or newer. For pull requests, install and authenticate GitHub CLI (`gh`). Sign in under the account that runs Garcon. Replace `~/repos` with an existing directory containing your projects.

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
garcon-controller --project-base-dir ~/repos
```

The installer selects the latest stable bundle and links `garcon-controller`, `garcon-executor` and `garcon-cli` into `~/.local/bin`. Add that directory to your shell profile for future sessions.

The installer uses `curl` and `tar`. On Linux it detects musl with `ldd`, defaults to glibc and verifies downloads with `sha256sum`. On Apple Silicon it selects `darwin-arm64` and verifies downloads with the system `shasum`. Prefer the installer on macOS because Gatekeeper may block browser downloads of binaries without Apple notarization.

To install manually, download the [release bundle](https://github.com/cfal/garcon/releases), keep its contents together and start `bin/garcon-controller` from the extracted directory.

The controller serves the workspace at `http://127.0.0.1:8080` and stores configuration in `~/.garcon` by default. It launches the adjacent executor for Local work. Continue with [account setup](/getting-started/#install-and-start).

## Source installation

Install Git, Bun, a C toolchain, tar and [rustup](https://rustup.rs/). The checkout pins the Rust toolchain. Build the web application and native binaries from the same revision.

```sh
git clone https://github.com/cfal/garcon.git
cd garcon
bun run setup
bun run build
cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli
export PATH="$PWD/target/release:$PATH"
garcon-controller --project-base-dir ~/repos
```

Install agent CLIs and project toolchains on every machine where they will run. Put their executables on the service account's `PATH`. Keep `garcon-web.tar` at the checkout root and the executor beside the controller.

## Docker

Garcon publishes `ghcr.io/cfal/garcon:main` for Linux amd64 and arm64. The image includes the supported agent CLIs, `garcon-cli`, Git, SSH and GitHub CLI. From a Garcon checkout, create `.env` beside `docker-compose.yml`:

```dotenv
GARCON_IMAGE=ghcr.io/cfal/garcon:main
GARCON_PROJECT_DIR=/home/you/repos
```

```sh
docker compose pull garcon
docker compose up --no-build -d
```

The published image uses UID/GID 1000. The project directory must already exist and be accessible to that account. It appears inside the container as `/projects`; use that container path in New Chat, not the host path.

The default host binding is loopback. Set `GARCON_HOST_ADDRESS=0.0.0.0` only when access from another device is intended, and protect the connection with authentication and HTTPS.

## Toolchains and persistence

Container agents cannot use runtimes installed only on the host. Add language tools to a derived image. For a different non-root UID/GID, build locally with `GARCON_UID` and `GARCON_GID`, leaving `GARCON_IMAGE` unset.

Compose uses named volumes for controller data, native agent settings/history, Git configuration, skills and SSH state. `docker compose down` preserves them; `down -v` deletes them. Keep executor volumes separate from controller volumes and use a distinct Compose project for each worker.

Configure Git identity and GitHub access inside the execution environment:

```sh
docker compose exec garcon git config --global user.name "Your Name"
docker compose exec garcon git config --global user.email "you@example.com"
docker compose exec garcon gh auth login
```

## Updates

The [installer for Linux x86-64 and macOS on Apple Silicon](#linux-and-macos) installs the latest stable release. To try the rolling [Canary prerelease](https://github.com/cfal/garcon/releases/tag/canary), run

```sh
curl -q -fsSL https://raw.githubusercontent.com/cfal/garcon/main/install.sh | sh -s -- --canary
```

Canary assets are replaced in place. Back up first, rerun the installer for your chosen channel on each machine and restart Garcon. Run the stable command again to return to stable.

For repeatable Docker deployments, pin the controller and executors to the same `sha-<full commit SHA>` image tag. Upgrade and restart them together; matching package versions alone do not guarantee protocol compatibility. See [backup and upgrades](/backups/) and [remote executor onboarding](/executors/connect/).
