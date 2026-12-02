# Suite parity at 669db7685f94515a64294bfbf1c74ac3719db4e4

Suite selectors: ["tests/e2e/git-virtual-demand-lifecycle.test.ts"].

Flake investigation: continues loading far visible rows after the retained Git surface is hidden and restored. Cause: Uninstrumented repeat 3 of 3 at the lift pin after the retained first-index mismatch..
First [report](../../lightpanda-e2e-all-rust.md).

Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun 1.4.3.

| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions | Files classified unstable-original | Unstable original trace titles | Files with stale goldens | Stale golden titles |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| local | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

STACK EVIDENCE local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts: paired=controller; missing changed=none; required changed=controller; left=controller:original; right=controller:rust
DIFFERS local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts :: Lightpanda Git virtual demand lifecycle > continues loading far visible rows after the retained Git surface is hidden and restored: left=pass, right=fail
ASSERTION local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts :: Lightpanda Git virtual demand lifecycle > continues loading far visible rows after the retained Git surface is hidden and restored (right): AssertionError: expect(received).toBe(expected) | Expected: 62 | Received: 63 | E2E diagnostics: /work/garcon/foundation/src/integration-tests/artifacts/e2e/git-virtual-demand-lifecycle-1796141383453.json
RAW local integration-tests/tests/e2e/git-virtual-demand-lifecycle.test.ts: raw/lightpanda-e2e-all-rust/run-DnJSCn/local/tests/e2e/git-virtual-demand-lifecycle.test.ts
