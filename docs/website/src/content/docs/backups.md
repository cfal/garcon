---
title: "Storage, backups and upgrades"
description: "Back up controller data, tickets and native agent state, preserve private credentials and upgrade matching Garcon builds together."
---

Back up controller data, project repositories and executor-native state as different things. A controller backup does not contain every remote checkout or every agent's native history.

## Storage ownership

| Location | Owner and purpose |
| --- | --- |
| `~/.garcon`, or `--config-dir` | Controller configuration, credentials, workspaces and runtime discovery |
| Selected controller workspace | Chat metadata, ledgers, tickets, schedules, saved [workflows](/workflows/) and their run journals |
| `<config-dir>/executor` | Worker state, integration data and listener credential |
| Native agent directories | Provider-specific login and native session history on each executor |
| Project directories | Repositories and working files on their owning machine |
| Browser storage | Layout, preferences, cached content and local editor/composer drafts |

`--workspace` and `--workspace-dir` select controller storage. They do not relocate executor state or change the CLI's config-root discovery. Two controllers cannot share a controller role's storage; independent workers need separate roots.

## Take a backup

For the simplest consistent backup, stop new dispatches, let active work settle, stop the controller and relevant workers, then copy their private state and project data. Preserve file ownership and restrict access: authentication state, executor secrets, provider keys and native logins are sensitive.

Tickets live in an independent SQLite database. Workflows use `workflows.sqlite` plus one `workflow-runs/<id>/journal.sqlite` for each run. Do not copy only a live database file while ignoring its WAL. Use SQLite's online backup API or `VACUUM INTO` for a live backup, or stop the owning process before copying its complete state. Derived transcript search indexes can be rebuilt, but that does not make ticket data or committed transcripts disposable.

Browser-local drafts are not a substitute for a file save or a server backup. Save important edits before clearing site data or signing out. Public transcript snapshots and downloaded exports are additional copies to account for.

## Docker volumes

The controller Compose file persists Garcon data, agent configuration, skills, Claude/Codex/Cursor/Factory/Pi histories, OpenCode XDG data and state, Amp device state and SSH configuration in named volumes. Include Google Antigravity’s `gemini-home` volume, mounted at `/home/garcon/.gemini`. Worker Compose uses separate volumes, including `executor-gemini-home` for that same path.

Back up the Vercel fx profile at `/home/garcon/.fx` in each container. The controller uses `fx-home` for its Local executor. The standalone worker uses `executor-fx-home`. These volumes hold native sessions and may contain credentials.

Use a distinct Compose project for each worker. Keep the controller and worker volumes separate. `docker compose down` preserves named volumes; `docker compose down -v` deletes them permanently.

Back up the project bind mount separately. Changing an image does not install host language tools into the container; keep derived-image build instructions with your deployment configuration.

## Upgrade together

Read relevant changes, back up and settle active work before upgrading. Controllers, workers, CLI and browser assets must agree on the current protocol. Matching package version strings alone are insufficient; use the same source revision or `sha-<full commit SHA>` image tag.

For installed bundles, rerun the [stable or Canary installer](/installation/#updates) on each machine and restart. Keep a copy of the exact bundle if you need to reproduce a Canary deployment.

For a source checkout, update to the chosen revision, repeat the [source build](/installation/#source-installation) and restart. For a moving Docker tag:

```sh
docker compose pull garcon
docker compose up --no-build -d
```

Pull and recreate each worker with its own Compose files and matching image. Reopen the browser to load current assets. Confirm sign-in, executor readiness, model catalogs, file access and a harmless chat before resuming automation.

## Restore and verify

Restore into stopped processes with the expected UID/GID and private permissions. Keep controller and worker identities consistent with saved chat references. Restore native agent data on its owning executor, not on the controller merely because it coordinates that chat.

An old auth backup can re-enable old sign-ins; revoke or rotate credentials as appropriate. Active execution and in-memory replies are not reconstructed by restoring files. Inspect uncertain work and native history before retrying it. Test a backup restoration separately before relying on it for recovery.
