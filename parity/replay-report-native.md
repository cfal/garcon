# Parity replay report

Build: `native`

Passed: 13393/13409 cases
Mismatching: 16/13409 cases
Disk snapshots matched: 129/129 scenarios

## Distinct differences

| id | count | field | kind | first case |
| --- | ---: | --- | --- | --- |
| ef3fb5 | 16 | `$.headers["content-length"]` | value | api-session/executors~head |

## Scenarios

| scenario | passed | mismatching |
| --- | ---: | ---: |
| agent-cli-updates | 52/52 | 0 |
| agent-start-cli-exits-amp-factory | 5/5 | 0 |
| agent-start-cli-exits-antigravity-cursor | 5/5 | 0 |
| agent-start-cli-exits-codex-opencode | 5/5 | 0 |
| agent-start-cli-exits-pi | 3/3 | 0 |
| agent-start-missing-cli-amp-factory | 5/5 | 0 |
| agent-start-missing-cli-antigravity-cursor | 5/5 | 0 |
| agent-start-missing-cli-codex-opencode-pi | 7/7 | 0 |
| agents | 352/352 | 0 |
| api-provider-deletion-references | 7/7 | 0 |
| api-provider-probes | 4/4 | 0 |
| api-providers-management | 4/4 | 0 |
| api-providers-seeded | 373/373 | 0 |
| api-providers | 460/460 | 0 |
| api-session | 196/197 | 1 |
| auth-count-limit | 72/72 | 0 |
| auth-credentials | 29/29 | 0 |
| auth-disabled-provisioned | 49/49 | 0 |
| auth-disabled | 49/49 | 0 |
| auth-login | 20/20 | 0 |
| auth-logout | 5/5 | 0 |
| auth-password | 14/14 | 0 |
| auth-register | 11/11 | 0 |
| auth-seeded | 19/19 | 0 |
| auth-setup | 33/33 | 0 |
| auth-surrogate-register | 3/3 | 0 |
| auth-surrogate-username | 3/3 | 0 |
| auth-username | 15/15 | 0 |
| chat-archive | 21/21 | 0 |
| chat-boards-count-limit | 44/44 | 0 |
| chat-boards-seeded | 144/144 | 0 |
| chat-boards | 367/367 | 0 |
| chat-canvases-count-limit | 44/44 | 0 |
| chat-canvases-seeded | 133/133 | 0 |
| chat-canvases-size-limits | 19/19 | 0 |
| chat-canvases | 527/527 | 0 |
| chat-clear-seeded | 9/9 | 0 |
| chat-controls-seeded | 26/26 | 0 |
| chat-fork-run | 16/16 | 0 |
| chat-handoff-launch-failure | 8/8 | 0 |
| chat-ledger-handoff | 39/39 | 0 |
| chat-ledger-held-addresses | 16/16 | 0 |
| chat-ledger-native-drift | 13/13 | 0 |
| chat-ledger-reload-frozen-prefix | 16/16 | 0 |
| chat-ledger-replay-continuation | 8/8 | 0 |
| chat-ledger-terminal-order | 12/12 | 0 |
| chat-order | 33/33 | 0 |
| chat-parent | 9/9 | 0 |
| chat-permission-decision | 12/12 | 0 |
| chat-queue-entries | 44/44 | 0 |
| chat-queue-seeded | 28/28 | 0 |
| chat-read-seeded | 22/22 | 0 |
| chat-run-reload-seeded | 20/20 | 0 |
| chat-settings-patches | 29/29 | 0 |
| chat-start-seeded | 5/5 | 0 |
| chat-tags | 549/549 | 0 |
| chat-transcript-seeded | 32/32 | 0 |
| chat-turn-interrupt | 6/6 | 0 |
| chat-turn-stop | 18/18 | 0 |
| commands | 10/10 | 0 |
| duplicate-http-headers | 6/6 | 0 |
| executor-files | 37/37 | 0 |
| executor-terminals | 13/13 | 0 |
| executors-connection | 6/6 | 0 |
| executors-seeded | 265/272 | 7 |
| executors | 594/601 | 7 |
| exhausted-revisions | 244/244 | 0 |
| folders-seeded | 83/83 | 0 |
| folders | 114/114 | 0 |
| fork-handoff | 14/14 | 0 |
| generation-actions | 11/11 | 0 |
| gh | 14/14 | 0 |
| git-checkout-discard | 24/24 | 0 |
| git-conflicts | 28/28 | 0 |
| git-generation | 11/11 | 0 |
| git-initial-commit | 26/26 | 0 |
| git-remote | 28/28 | 0 |
| git-repository | 30/30 | 0 |
| git-review | 12/12 | 0 |
| git-stash | 22/22 | 0 |
| git-worktrees | 28/28 | 0 |
| handoff-artifact | 15/15 | 0 |
| handoff-continuation | 6/6 | 0 |
| models | 299/300 | 1 |
| preamble-selection | 15/15 | 0 |
| preambles-count-limit | 26/26 | 0 |
| preambles-seeded | 103/103 | 0 |
| preambles-size-limits | 101/101 | 0 |
| preambles | 621/621 | 0 |
| projects-seeded | 109/109 | 0 |
| projects | 213/213 | 0 |
| pull-request-reviews | 18/18 | 0 |
| runtime | 156/156 | 0 |
| saved-searches-seeded | 148/148 | 0 |
| saved-searches | 172/172 | 0 |
| scheduled-prompts-seeded | 93/93 | 0 |
| scheduled-prompts-size-limits | 60/60 | 0 |
| scheduled-prompts | 778/778 | 0 |
| search-transcript-disabled | 10/10 | 0 |
| settings-shell | 9/9 | 0 |
| shared-representations | 12/12 | 0 |
| shares-export | 33/33 | 0 |
| shell-command-surrogate | 4/4 | 0 |
| shell-fork-run-surrogate | 11/11 | 0 |
| shell-handoff-surrogate | 11/11 | 0 |
| shell-queue-surrogates | 18/18 | 0 |
| shell-reload-frozen-prefix | 16/16 | 0 |
| shell-run-surrogate-retries | 18/18 | 0 |
| shell-scheduled-surrogates | 5/5 | 0 |
| snippets-count-limit | 50/50 | 0 |
| snippets-seeded | 216/216 | 0 |
| snippets-size-limits | 31/31 | 0 |
| snippets | 664/664 | 0 |
| static-assets-base-path | 78/78 | 0 |
| static-assets-duplicate-encoding | 3/3 | 0 |
| static-assets | 368/368 | 0 |
| telegram-seeded | 63/63 | 0 |
| telegram-token-test | 16/16 | 0 |
| telegram | 88/88 | 0 |
| terminals | 244/244 | 0 |
| ticket-source | 15/15 | 0 |
| tickets-mutations | 859/859 | 0 |
| tickets-surrogates | 14/14 | 0 |
| tickets | 980/980 | 0 |
| usage | 283/283 | 0 |
| validator-surrogates | 9/9 | 0 |
| websocket-session | 33/33 | 0 |
| workspace-seeded | 66/66 | 0 |
| workspace | 539/539 | 0 |

## Failing cases

### api-session/executors~head

- at `$.headers["content-length"]` (value)
- expected: `"405"`
- actual: `"425"`

### executors-seeded/executors-seeded~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-after-rename~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-after-disable~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-after-enable~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-after-address-change~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-after-remove~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors-seeded/executors-at-end~head

- at `$.headers["content-length"]` (value)
- expected: `"832"`
- actual: `"873"`

### executors/executors-local-only~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-after-create~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-after-update~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-after-disable~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-after-remove~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-at-end~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### executors/executors-after-creates-from-host~head

- at `$.headers["content-length"]` (value)
- expected: `"2961"`
- actual: `"3107"`

### models/list-executors~head

- at `$.headers["content-length"]` (value)
- expected: `"405"`
- actual: `"425"`
