# Suite parity at fc6f03f4a5d8b3b433fb47be9dae07a6b2ddac40

Suite selectors: ["tests/server/chat-activity-recovery.test.ts","tests/server/delegated-start-progress.test.ts","tests/server/execution-backend.test.ts","tests/server/execution-worker-process.test.ts","tests/server/executor-delete-cleanup.test.ts","tests/server/executor-reference-deletion.test.ts","tests/server/executor-restart.test.ts","tests/server/persistence-lifecycle.test.ts","tests/server/repeated-agent-handoff.test.ts"].

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| local | 0 | 1 | 0 | 0 | 8 | 0 | 0 | 3 | 0 | 0 | 0 | 0 | 0 | 0 |

STACK EVIDENCE local integration-tests/tests/server/chat-activity-recovery.test.ts: paired=controller; missing changed=worker,cli
DIFFERS local integration-tests/tests/server/chat-activity-recovery.test.ts :: restart activity recovery accepts deeply nested valid transcript JSON: left=pass, right=fail
ORIGINAL ONLY local integration-tests/tests/server/chat-activity-recovery.test.ts :: a delayed launch rejection cannot restore status after completed-run queue acceptance: original=pass, native=fail. The TypeScript launch fault is injected by a Bun preload. Native: rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs
ORIGINAL ONLY local integration-tests/tests/server/chat-activity-recovery.test.ts :: optional worker contention at restart leaves transcript reads and execution available: original=pass, native=fail. The TypeScript outcome reader fault is injected by a Bun preload. Native: rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs
ORIGINAL ONLY local integration-tests/tests/server/chat-activity-recovery.test.ts :: held replacement recovery cannot block terminal settlement or successor admission: original=pass, native=fail. The TypeScript outcome reader is held by a Bun preload. Native: rust/garcon-http/src/server_event_wiring/lifecycle/tests/activity_recovery.rs
ASSERTION local integration-tests/tests/server/chat-activity-recovery.test.ts :: a delayed launch rejection cannot restore status after completed-run queue acceptance (right): Error: Timed out waiting for 1795999637857002 terminal turn c07fdfd6-9c66-42dd-9c07-82f89530ef56. | [ | { | "index": 0,
ASSERTION local integration-tests/tests/server/chat-activity-recovery.test.ts :: optional worker contention at restart leaves transcript reads and execution available (right): Error: Timed out waiting for worker failure | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/activity-worker-contention-1795999658172.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-h9Y6Er",
ASSERTION local integration-tests/tests/server/chat-activity-recovery.test.ts :: restart activity recovery accepts deeply nested valid transcript JSON (right): UnavailableChatHistoryError: Chat 1795999658240005 history is degraded | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/activity-deep-json-1795999658312.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-A77vjJ",
ASSERTION local integration-tests/tests/server/chat-activity-recovery.test.ts :: held replacement recovery cannot block terminal settlement or successor admission (right): Error: Timed out waiting for held replacement recovery | Integration diagnostics: /work/garcon/harness/src/integration-tests/artifacts/server/activity-replacement-held-1795999668415.json | Directories: { | "root": "[run-artifacts]/harness-evidence.VNbEIDhy/garcon-integration-406JrG",
RAW local integration-tests/tests/server/chat-activity-recovery.test.ts: raw/restart-crash-local/local/tests/server/chat-activity-recovery.test.ts
STACK EVIDENCE local integration-tests/tests/server/delegated-start-progress.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/execution-backend.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/execution-worker-process.test.ts: paired=worker; missing changed=controller,cli
STACK EVIDENCE local integration-tests/tests/server/executor-delete-cleanup.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/executor-reference-deletion.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/executor-restart.test.ts: paired=controller,worker; missing changed=cli
STACK EVIDENCE local integration-tests/tests/server/persistence-lifecycle.test.ts: paired=controller; missing changed=worker,cli
STACK EVIDENCE local integration-tests/tests/server/repeated-agent-handoff.test.ts: paired=controller; missing changed=worker,cli
