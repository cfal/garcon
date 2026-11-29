# Parity replay report

Build: `native`

Passed: 10000/12661 cases
Matched natively: 10000/12661 cases
Matched via fallback: 0/12661 cases
Unported: 2267/12661 cases
Blocked by an unported step: 118/12661 cases
After an unported write: 276/12661 cases
Mismatching: 0/12661 cases

## Scenarios

| scenario | passed | matched natively | unported | blocked | after an unported write | mismatching |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| agent-cli-updates | 51/51 | 51/51 | 0 | 0 | 0 | 0 |
| agents | 351/351 | 351/351 | 0 | 0 | 0 | 0 |
| api-provider-probes | 3/3 | 3/3 | 0 | 0 | 0 | 0 |
| api-providers-management | 3/3 | 3/3 | 0 | 0 | 0 | 0 |
| api-providers-seeded | 338/371 | 338/371 | 4 | 0 | 29 | 0 |
| api-providers | 454/458 | 454/458 | 4 | 0 | 0 | 0 |
| api-session | 178/196 | 178/196 | 11 | 0 | 7 | 0 |
| auth-count-limit | 71/71 | 71/71 | 0 | 0 | 0 | 0 |
| auth-credentials | 28/28 | 28/28 | 0 | 0 | 0 | 0 |
| auth-disabled-provisioned | 48/48 | 48/48 | 0 | 0 | 0 | 0 |
| auth-disabled | 48/48 | 48/48 | 0 | 0 | 0 | 0 |
| auth-login | 19/19 | 19/19 | 0 | 0 | 0 | 0 |
| auth-logout | 4/4 | 4/4 | 0 | 0 | 0 | 0 |
| auth-password | 13/13 | 13/13 | 0 | 0 | 0 | 0 |
| auth-register | 10/10 | 10/10 | 0 | 0 | 0 | 0 |
| auth-seeded | 18/18 | 18/18 | 0 | 0 | 0 | 0 |
| auth-setup | 32/32 | 32/32 | 0 | 0 | 0 | 0 |
| auth-surrogate-register | 2/2 | 2/2 | 0 | 0 | 0 | 0 |
| auth-surrogate-username | 2/2 | 2/2 | 0 | 0 | 0 | 0 |
| auth-username | 14/14 | 14/14 | 0 | 0 | 0 | 0 |
| chat-archive | 19/19 | 19/19 | 0 | 0 | 0 | 0 |
| chat-boards-count-limit | 43/43 | 43/43 | 0 | 0 | 0 | 0 |
| chat-boards-seeded | 142/142 | 142/142 | 0 | 0 | 0 | 0 |
| chat-boards | 365/365 | 365/365 | 0 | 0 | 0 | 0 |
| chat-canvases-count-limit | 43/43 | 43/43 | 0 | 0 | 0 | 0 |
| chat-canvases-seeded | 131/131 | 131/131 | 0 | 0 | 0 | 0 |
| chat-canvases-size-limits | 18/18 | 18/18 | 0 | 0 | 0 | 0 |
| chat-canvases | 525/525 | 525/525 | 0 | 0 | 0 | 0 |
| chat-clear-seeded | 2/8 | 2/8 | 4 | 1 | 1 | 0 |
| chat-queue-seeded | 1/27 | 1/27 | 19 | 7 | 0 | 0 |
| chat-read-seeded | 21/21 | 21/21 | 0 | 0 | 0 | 0 |
| chat-run-reload-seeded | 1/17 | 1/17 | 13 | 2 | 1 | 0 |
| chat-tags | 210/547 | 210/547 | 337 | 0 | 0 | 0 |
| chat-transcript-seeded | 31/31 | 31/31 | 0 | 0 | 0 | 0 |
| duplicate-http-headers | 1/5 | 1/5 | 4 | 0 | 0 | 0 |
| executor-files | 36/36 | 36/36 | 0 | 0 | 0 | 0 |
| executor-terminals | 12/12 | 12/12 | 0 | 0 | 0 | 0 |
| executors-connection | 5/5 | 5/5 | 0 | 0 | 0 | 0 |
| executors-seeded | 271/271 | 271/271 | 0 | 0 | 0 | 0 |
| executors | 600/600 | 600/600 | 0 | 0 | 0 | 0 |
| exhausted-revisions | 180/243 | 180/243 | 63 | 0 | 0 | 0 |
| folders-seeded | 81/81 | 81/81 | 0 | 0 | 0 | 0 |
| folders | 112/112 | 112/112 | 0 | 0 | 0 | 0 |
| fork-handoff | 12/12 | 12/12 | 0 | 0 | 0 | 0 |
| generation-actions | 10/10 | 10/10 | 0 | 0 | 0 | 0 |
| gh | 13/13 | 13/13 | 0 | 0 | 0 | 0 |
| git-generation | 10/10 | 10/10 | 0 | 0 | 0 | 0 |
| git-repository | 29/29 | 29/29 | 0 | 0 | 0 | 0 |
| git-review | 11/11 | 11/11 | 0 | 0 | 0 | 0 |
| handoff-artifact | 14/14 | 14/14 | 0 | 0 | 0 | 0 |
| handoff-continuation | 5/5 | 5/5 | 0 | 0 | 0 | 0 |
| models | 299/299 | 299/299 | 0 | 0 | 0 | 0 |
| preambles-count-limit | 10/25 | 10/25 | 15 | 0 | 0 | 0 |
| preambles-seeded | 46/102 | 46/102 | 45 | 0 | 11 | 0 |
| preambles-size-limits | 40/100 | 40/100 | 60 | 0 | 0 | 0 |
| preambles | 262/620 | 262/620 | 339 | 0 | 19 | 0 |
| projects-seeded | 108/108 | 108/108 | 0 | 0 | 0 | 0 |
| projects | 212/212 | 212/212 | 0 | 0 | 0 | 0 |
| pull-request-reviews | 0/17 | 0/17 | 17 | 0 | 0 | 0 |
| runtime | 155/155 | 155/155 | 0 | 0 | 0 | 0 |
| saved-searches-seeded | 146/146 | 146/146 | 0 | 0 | 0 | 0 |
| saved-searches | 170/170 | 170/170 | 0 | 0 | 0 | 0 |
| scheduled-prompts-seeded | 42/91 | 42/91 | 49 | 0 | 0 | 0 |
| scheduled-prompts-size-limits | 31/59 | 31/59 | 28 | 0 | 0 | 0 |
| scheduled-prompts | 320/776 | 320/776 | 378 | 78 | 0 | 0 |
| search-transcript-disabled | 9/9 | 9/9 | 0 | 0 | 0 | 0 |
| settings-shell | 1/7 | 1/7 | 2 | 0 | 4 | 0 |
| shared-representations | 11/11 | 11/11 | 0 | 0 | 0 | 0 |
| shares-export | 32/32 | 32/32 | 0 | 0 | 0 | 0 |
| snippets-count-limit | 21/49 | 21/49 | 24 | 0 | 4 | 0 |
| snippets-seeded | 94/215 | 94/215 | 102 | 0 | 19 | 0 |
| snippets-size-limits | 12/30 | 12/30 | 18 | 0 | 0 | 0 |
| snippets | 279/663 | 279/663 | 355 | 6 | 23 | 0 |
| static-assets-base-path | 77/77 | 77/77 | 0 | 0 | 0 | 0 |
| static-assets-duplicate-encoding | 2/2 | 2/2 | 0 | 0 | 0 | 0 |
| static-assets | 367/367 | 367/367 | 0 | 0 | 0 | 0 |
| telegram-seeded | 32/62 | 32/62 | 30 | 0 | 0 | 0 |
| telegram-token-test | 6/15 | 6/15 | 9 | 0 | 0 | 0 |
| telegram | 50/87 | 50/87 | 37 | 0 | 0 | 0 |
| terminals | 243/243 | 243/243 | 0 | 0 | 0 | 0 |
| tickets-mutations | 666/857 | 666/857 | 16 | 24 | 151 | 0 |
| tickets-surrogates | 13/13 | 13/13 | 0 | 0 | 0 | 0 |
| tickets | 925/979 | 925/979 | 54 | 0 | 0 | 0 |
| usage | 282/282 | 282/282 | 0 | 0 | 0 | 0 |
| websocket-session | 32/32 | 32/32 | 0 | 0 | 0 | 0 |
| workspace-seeded | 64/64 | 64/64 | 0 | 0 | 0 | 0 |
| workspace | 300/537 | 300/537 | 230 | 0 | 7 | 0 |

