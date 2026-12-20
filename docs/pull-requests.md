# Pull Requests

The pull request view is read-only. It shows the open pull requests of one
project checkout. Garcon has no repository connection, scan, review setting or
workflow trigger for pull requests, starts no review and writes nothing to
GitHub. The automatic review feature was removed.

## Viewer

The browser calls three typed routes for the selected executor and project.
`ExecutionGhService` on that executor serves them with the executor's own `gh`.
The [Git contract](./executor/git.md) defines the service.

- `GET /api/v1/gh/status?executorId=...` reports whether `gh` is installed and
  authenticated on that executor.
- `GET /api/v1/gh/pull-requests?executorId=...&project=...` lists the open
  pull requests of that checkout.
- `GET /api/v1/gh/pull-request` returns one pull request with its diff,
  checks, review decision and existing comment threads. It takes the
  executor, project and `number`, plus a mandatory repository identity as
  `repositoryHost` and `repositoryName` that must match the live checkout.

The project is selected as in the Git surfaces. The view follows the current
chat's project until the user picks another executor or folder. An explicit
remote target is kept and nothing falls back to Local. Switching project or
executor clears the open detail and cancels older requests. The list loads
when the view opens and refreshes only on demand.

Settings > GitHub shows only the GitHub CLI status of each executor, backed
by the status route. It requires no setup and links nothing.

The old review automation database is no longer opened. The controller keeps
no repository connection, scan or review state, and a list filter or open
selection belongs to the browser. Chats and files left by the removed feature
stay on disk untouched. Those chats remain ordinary, readable chats.

## Workflows

Garcon starts no workflow from a pull request event. A workflow watches for
pull requests with its ordinary steps. An agent with tools that reach GitHub,
such as `gh` on a signed-in executor, is prompted to wait, check again until it
finds a new pull request, and then emit a workflow signal or return a result.
A Shell step is one optional way to run a check. No step, trigger or setting
is specific to pull requests. The [workflow engine guide](workflow-engine.md#watching-for-pull-requests)
names the primitives.
