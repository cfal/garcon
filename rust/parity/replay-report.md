# Parity replay report

Build: `garcon-server`

Passed: 12774/12774 cases
Matched natively: 122/12774 cases
Matched via fallback: 12652/12774 cases
Unported: 0/12774 cases
Blocked by an unported step: 0/12774 cases
After an unported write: 0/12774 cases
Mismatching: 0/12774 cases

## Scenarios

| scenario | passed | matched natively | unported | blocked | after an unported write | mismatching |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| agent-cli-updates | 51/51 | 0/51 | 0 | 0 | 0 | 0 |
| agents | 351/351 | 0/351 | 0 | 0 | 0 | 0 |
| api-provider-deletion-references | 6/6 | 0/6 | 0 | 0 | 0 | 0 |
| api-provider-probes | 3/3 | 0/3 | 0 | 0 | 0 | 0 |
| api-providers-management | 3/3 | 0/3 | 0 | 0 | 0 | 0 |
| api-providers-seeded | 371/371 | 0/371 | 0 | 0 | 0 | 0 |
| api-providers | 458/458 | 0/458 | 0 | 0 | 0 | 0 |
| api-session | 196/196 | 0/196 | 0 | 0 | 0 | 0 |
| auth-count-limit | 71/71 | 0/71 | 0 | 0 | 0 | 0 |
| auth-credentials | 28/28 | 0/28 | 0 | 0 | 0 | 0 |
| auth-disabled-provisioned | 48/48 | 0/48 | 0 | 0 | 0 | 0 |
| auth-disabled | 48/48 | 0/48 | 0 | 0 | 0 | 0 |
| auth-login | 19/19 | 0/19 | 0 | 0 | 0 | 0 |
| auth-logout | 4/4 | 0/4 | 0 | 0 | 0 | 0 |
| auth-password | 13/13 | 0/13 | 0 | 0 | 0 | 0 |
| auth-register | 10/10 | 0/10 | 0 | 0 | 0 | 0 |
| auth-seeded | 18/18 | 0/18 | 0 | 0 | 0 | 0 |
| auth-setup | 32/32 | 0/32 | 0 | 0 | 0 | 0 |
| auth-surrogate-register | 2/2 | 0/2 | 0 | 0 | 0 | 0 |
| auth-surrogate-username | 2/2 | 0/2 | 0 | 0 | 0 | 0 |
| auth-username | 14/14 | 0/14 | 0 | 0 | 0 | 0 |
| chat-archive | 19/19 | 0/19 | 0 | 0 | 0 | 0 |
| chat-boards-count-limit | 43/43 | 0/43 | 0 | 0 | 0 | 0 |
| chat-boards-seeded | 142/142 | 0/142 | 0 | 0 | 0 | 0 |
| chat-boards | 365/365 | 0/365 | 0 | 0 | 0 | 0 |
| chat-canvases-count-limit | 43/43 | 0/43 | 0 | 0 | 0 | 0 |
| chat-canvases-seeded | 131/131 | 0/131 | 0 | 0 | 0 | 0 |
| chat-canvases-size-limits | 18/18 | 0/18 | 0 | 0 | 0 | 0 |
| chat-canvases | 525/525 | 0/525 | 0 | 0 | 0 | 0 |
| chat-clear-seeded | 8/8 | 0/8 | 0 | 0 | 0 | 0 |
| chat-controls-seeded | 26/26 | 0/26 | 0 | 0 | 0 | 0 |
| chat-order | 31/31 | 0/31 | 0 | 0 | 0 | 0 |
| chat-parent | 8/8 | 0/8 | 0 | 0 | 0 | 0 |
| chat-queue-seeded | 27/27 | 0/27 | 0 | 0 | 0 | 0 |
| chat-read-seeded | 21/21 | 0/21 | 0 | 0 | 0 | 0 |
| chat-run-reload-seeded | 17/17 | 0/17 | 0 | 0 | 0 | 0 |
| chat-start-seeded | 4/4 | 0/4 | 0 | 0 | 0 | 0 |
| chat-tags | 547/547 | 0/547 | 0 | 0 | 0 | 0 |
| chat-transcript-seeded | 31/31 | 0/31 | 0 | 0 | 0 | 0 |
| commands | 9/9 | 0/9 | 0 | 0 | 0 | 0 |
| duplicate-http-headers | 5/5 | 0/5 | 0 | 0 | 0 | 0 |
| executor-files | 36/36 | 0/36 | 0 | 0 | 0 | 0 |
| executor-terminals | 12/12 | 0/12 | 0 | 0 | 0 | 0 |
| executors-connection | 5/5 | 0/5 | 0 | 0 | 0 | 0 |
| executors-seeded | 271/271 | 0/271 | 0 | 0 | 0 | 0 |
| executors | 600/600 | 0/600 | 0 | 0 | 0 | 0 |
| exhausted-revisions | 243/243 | 0/243 | 0 | 0 | 0 | 0 |
| folders-seeded | 81/81 | 0/81 | 0 | 0 | 0 | 0 |
| folders | 112/112 | 0/112 | 0 | 0 | 0 | 0 |
| fork-handoff | 13/13 | 0/13 | 0 | 0 | 0 | 0 |
| generation-actions | 10/10 | 0/10 | 0 | 0 | 0 | 0 |
| gh | 13/13 | 0/13 | 0 | 0 | 0 | 0 |
| git-generation | 10/10 | 0/10 | 0 | 0 | 0 | 0 |
| git-repository | 29/29 | 0/29 | 0 | 0 | 0 | 0 |
| git-review | 11/11 | 0/11 | 0 | 0 | 0 | 0 |
| handoff-artifact | 14/14 | 0/14 | 0 | 0 | 0 | 0 |
| handoff-continuation | 5/5 | 0/5 | 0 | 0 | 0 | 0 |
| models | 299/299 | 0/299 | 0 | 0 | 0 | 0 |
| preamble-selection | 14/14 | 0/14 | 0 | 0 | 0 | 0 |
| preambles-count-limit | 25/25 | 0/25 | 0 | 0 | 0 | 0 |
| preambles-seeded | 102/102 | 0/102 | 0 | 0 | 0 | 0 |
| preambles-size-limits | 100/100 | 0/100 | 0 | 0 | 0 | 0 |
| preambles | 620/620 | 0/620 | 0 | 0 | 0 | 0 |
| projects-seeded | 108/108 | 0/108 | 0 | 0 | 0 | 0 |
| projects | 212/212 | 0/212 | 0 | 0 | 0 | 0 |
| pull-request-reviews | 17/17 | 0/17 | 0 | 0 | 0 | 0 |
| runtime | 155/155 | 0/155 | 0 | 0 | 0 | 0 |
| saved-searches-seeded | 146/146 | 0/146 | 0 | 0 | 0 | 0 |
| saved-searches | 170/170 | 0/170 | 0 | 0 | 0 | 0 |
| scheduled-prompts-seeded | 91/91 | 0/91 | 0 | 0 | 0 | 0 |
| scheduled-prompts-size-limits | 59/59 | 0/59 | 0 | 0 | 0 | 0 |
| scheduled-prompts | 776/776 | 0/776 | 0 | 0 | 0 | 0 |
| search-transcript-disabled | 9/9 | 0/9 | 0 | 0 | 0 | 0 |
| settings-shell | 7/7 | 0/7 | 0 | 0 | 0 | 0 |
| shared-representations | 11/11 | 0/11 | 0 | 0 | 0 | 0 |
| shares-export | 32/32 | 0/32 | 0 | 0 | 0 | 0 |
| snippets-count-limit | 49/49 | 0/49 | 0 | 0 | 0 | 0 |
| snippets-seeded | 215/215 | 0/215 | 0 | 0 | 0 | 0 |
| snippets-size-limits | 30/30 | 0/30 | 0 | 0 | 0 | 0 |
| snippets | 663/663 | 0/663 | 0 | 0 | 0 | 0 |
| static-assets-base-path | 77/77 | 9/77 | 0 | 0 | 0 | 0 |
| static-assets-duplicate-encoding | 2/2 | 2/2 | 0 | 0 | 0 | 0 |
| static-assets | 367/367 | 111/367 | 0 | 0 | 0 | 0 |
| telegram-seeded | 62/62 | 0/62 | 0 | 0 | 0 | 0 |
| telegram-token-test | 15/15 | 0/15 | 0 | 0 | 0 | 0 |
| telegram | 87/87 | 0/87 | 0 | 0 | 0 | 0 |
| terminals | 243/243 | 0/243 | 0 | 0 | 0 | 0 |
| ticket-source | 14/14 | 0/14 | 0 | 0 | 0 | 0 |
| tickets-mutations | 857/857 | 0/857 | 0 | 0 | 0 | 0 |
| tickets-surrogates | 13/13 | 0/13 | 0 | 0 | 0 | 0 |
| tickets | 979/979 | 0/979 | 0 | 0 | 0 | 0 |
| usage | 282/282 | 0/282 | 0 | 0 | 0 | 0 |
| websocket-session | 32/32 | 0/32 | 0 | 0 | 0 | 0 |
| workspace-seeded | 64/64 | 0/64 | 0 | 0 | 0 | 0 |
| workspace | 537/537 | 0/537 | 0 | 0 | 0 | 0 |
