# Garcon in Rust

This directory holds the incremental Rust rewrite of the Garcon controller and
the verification loop that proves each step. The approach follows
[rust-anything](https://github.com/erkamyaman/rust-anything) (permalinks below
are at commit `1f84dc4d17d5276880900ba5b34b1721095c97ff`): record what the
original does from the outside, port one unit at a time, and replay every
recording against the Rust build before a unit counts as done.

- [`DECISIONS.md`](DECISIONS.md) records the architecture decisions as ADRs.
- [`MAP.md`](MAP.md) is the port plan: every unit, its state, and what blocks it.

## Layout

```text
rust/
  garcon-server/      The front door: a Rust binary that owns the listener,
                      serves ported units natively, and proxies the rest to
                      the TypeScript original it starts as a child process
  parity/             The verification loop (Bun, workspace @garcon/parity)
    cli.ts            record and replay commands
    scenarios/        What to send: HTTP and WebSocket steps per scenario
    golden/           What the original did, with placeholders and wildcards
    fixtures/         A deterministic web build used for every recording
    replay-report.md  The committed result of replaying the front door
```

## The front door

`garcon-server` accepts the controller's arguments and environment. It binds the
requested address, starts `bun server/main.ts` on an ephemeral loopback port,
relays its logs (rewriting the `Started at` line to its own URL), and mirrors
its lifetime: SIGTERM and SIGINT are forwarded so the original shuts down
gracefully, and the front door exits with the original's status. Help,
`executor` mode, maintenance flags, and arguments it cannot parse run the
original directly.

```bash
bun run rust:build
rust/target/release/garcon-server --port 8080
```

| Variable | Effect |
| --- | --- |
| `GARCON_RS_ORIGINAL_ROOT` | Checkout containing `server/main.ts` (default: working directory) |
| `GARCON_RS_BUN` | Bun executable used to start the original (default: `bun`) |
| `GARCON_RS_FALLBACK_LOG` | Appends `METHOD path` for every request handed to the original |
| `GARCON_RS_SHADOW_LOG` | Compares every native response with the original's answer and appends `match` or `diverge` |
| `GARCON_RS_UNIT_<UNIT>=original` | Sends a native unit's routes back to the original without a rebuild |

Unit names for the kill switch are listed in [`MAP.md`](MAP.md).

## Opt-in packaging

The TypeScript launcher, executable builds, and Docker image remain the
defaults. To build a native bundle for the Cargo host (Rust and a C toolchain
required), run `bun run build-exe:rust`, or `bun run build-exe:compile --rust`
if the production web build already exists. The bundle is in `dist/rust/`;
keep `bin/` and `web/build/` together. The existing Bun artifacts in `dist/`
are not replaced. Run the combined server with
`GARCON_RS_CONTROLLER=native dist/rust/bin/garcon-server`, or use the
standalone `garcon-executor` and `garcon-controller` binaries directly.
`garcon-cli` is included once its executable target exists, not merely when
its library is in the workspace.

From the checkout, `GARCON_IMPLEMENTATION=rust bun run start --port 8080`
builds and starts the combined server with its Local executor. Use
`bun run start executor`, `bun run start controller`, or `bun run start cli`
with the same opt-in to build and run a standalone role. An unavailable
binary is an error, not a fallback. The server and controller reuse the
web-build cache unless `GARCON_WEB_BUILD_DIR` is supplied.

To opt the Docker build in, run
`docker build --target rust-runtime -t garcon:rust .`. The image starts the
combined server; pass `garcon-executor` or `garcon-controller` as the
container command to run that role instead. The Rust image does not supply
the TypeScript CLI in place of a missing Rust CLI. The Docker Compose files
and publication workflow continue to select the TypeScript image.

The Linux **Rust Parity** job always tests and builds the release workspace,
including the native-worker interop in both dial directions. It replays the
original, front door, and native controller. Native replay permits no unported
cases and checks the complete generated `parity/replay-report-native.md`.

## The verification loop

Run the recording, replay, trace, and suite comparison commands on the build machine through
`garcon-rs-remote <lane> -- bash -c 'cd .. && ...'`: the wrapper starts in
`rust/`, and these commands run from the repository root.

A scenario is a sequence of HTTP and WebSocket steps run against a fresh server
in an isolated config, workspace, project, and home directory, with seeded
credentials. The server's PATH is a private directory containing links to
`sh`, `bash`, and `git` only. Optional shells and provider CLIs installed on
the host cannot change catalog responses. `"account": "none"` in `server` starts it without a provisioned
account, for `POST /api/v1/auth/register` and the setup-required states; no
session token is taken, and `auth: "token"` then sends none. `"auth":
"disabled"` in `server` starts it with `--disable-auth`, as a user behind
their own authentication runs it: every request counts as authenticated, no
session token is taken, and the routes that register, sign in, change
credentials, or log out answer 403 `AUTH_CHANGE_FORBIDDEN`. A file seeded
through `server.files` under `config/` or `workspace/` is written with mode
0600 in a directory of mode 0700, as the original writes its own, so a seeded
credential file such as `workspace/executors.json` passes the check that
refuses one readable by another account. Scenarios marked `traps` also run
generated variants of every step: missing and forged
credentials, HEAD, trailing and doubled slashes, dot segments, encoded
traversal, non-ASCII path segments, and malformed or non-ASCII JSON bodies.

`server.projectFixture` accepts `git`, `gh`, `git-empty`, or `git-remote`.
The Git fixtures fix authors, dates, and content. `gh` adds the fake GitHub
CLI to the private PATH with no credentials. `git-empty` starts on an unborn
branch. `git-remote` adds a local bare remote with a fast-forward and a
divergent branch, so fetch, pull, and push never need a network.
`server.terminalFixture: "quiet-shell"` runs a fixed prompt-free peer on the
real terminal service so attachment snapshots do not depend on prompt timing.
`server.modelFixture: "openai-sse"` seeds one direct chat and a credential-free
loopback model with a fixed SSE response. A receipt step with
`waitForTurnReceipt: true` releases that response and polls pending receipts
for up to ten seconds so later steps see committed output.
`server.modelFixture: "openai-sse-git"` uses the same loopback server with
fixed commit-message and Git-name replies.
`server.modelFixture: "openai-sse-ledger"` holds each fixed reply until its
receipt step releases it, including for turns after restart. The
`server.transcriptFixture: "claude-drift"` seed gives a chat a committed
ledger row and a newer synthetic row that exists only in Claude native history.

```bash
bun run parity:record        # run the original twice per scenario, write golden/
bun run parity:replay        # the original must replay its own recordings
bun run rust:build
bun run parity:replay:rust   # the front door must match every case
```

To replay a release binary on the build machine:

```bash
"$HOME/bin/garcon-rs-remote" "$WORKTREE_LABEL" -- bash -c \
  'cd .. && bun rust/parity/cli.ts replay --build "$CARGO_TARGET_DIR/release/garcon-server" --label garcon-server'
```

Leave the replay's default temporary root in place. Recorded HEAD content
lengths can include the length of the original's temporary workspace path.

On a build replay, HTTP 501 with `X-Garcon-Rs-Unported: 1` means the build
does not serve that case yet; a 501 without the marker is compared normally.
A WebSocket reply with `"garconRsUnported": true` has the same meaning. The
step captures a reply matched by `clientRequestId`, a typed terminal frame
matched by `attachmentId`, or a marked `ws-fault`
without an ID; an unmarked reply compares normally.
A step is blocked if an unavailable earlier response supplies a required
placeholder, directly or through another blocked step. It is not sent.
If an unported or blocked step is a write (any HTTP method other than GET,
HEAD, or OPTIONS, or a WebSocket request), subsequent differing steps in
that scenario are counted as after an unported write. Matching steps still
count as matches. This includes missing placeholders that are not directly
blocked; otherwise a missing placeholder is a mismatch.

The report counts native matches, unported cases, blocked cases, differences
after an unported write, and mismatches per scenario and in total, and the
scenarios whose disk snapshot matched. It names
the supplier of each blocked step and the first unavailable write for each
affected later step. These cases are not matches and do not use known
differences. A partial port may use `replay --build "<command>" --allow-unported`
to accept all three unavailable categories. Mismatches still fail. The lift
gate omits the flag and requires zero in all three categories.

What is compared, per case:

- HTTP: status, the contract headers listed in `parity/src/capture.ts`
  (`Content-Length` only for uncompressed bodies), and the decoded body: JSON
  structurally, text exactly, binary by SHA-256. A textual body over 64 KB is
  recorded as `text-digest`, the SHA-256 and byte length of its text after the
  placeholders below are applied, so a large body that holds a value of the
  server start is still compared.
- WebSocket: whether the upgrade succeeded, the negotiated subprotocol, the
  replies to the step's own requests (matched by `clientRequestId` or a typed
  terminal frame's `attachmentId`), the close
  code and reason of a connection the server accepted and then closed, and for
  a refused upgrade the raw HTTP status and body, which WebSocket clients do
  not expose. A refused upgrade has no close record: the code and reason a
  client reports for one are the client's own (Bun 1.4.3 says 1002, 1.4.5 says
  1006), not the server's. Unsolicited broadcasts are not recorded, because
  their timing is outside the step's control. A WebSocket step with
  `activateChat` opens the socket before issuing the activation GET, then
  captures the HTTP response and the operational notice for that chat.
- Values that belong to one server start (temporary paths, port, session
  token) become placeholders such as `{{projectDir}}`. Timestamps, UUIDs, and
  JWTs become `{{timestamp}}`, `{{uuid}}`, and `{{jwt}}`, so their presence and
  position are still checked.
- The run's own day becomes `{{today}}`, wherever a response holds it as a
  whole `YYYY-MM-DD` day, so a golden does not go stale overnight. Other dates
  stay as recorded.
- Anything else that differs between the original's two runs becomes a `[..]`
  wildcard, trimmed to whole words. Where both runs vary the same way, in
  length and alphabet, the wildcard keeps that shape: `[..hex:44]` matches
  exactly 44 lowercase hexadecimal characters, and `digits`, `HEX`, and
  `base64url` name the other alphabets. `record` prints every wildcard it
  creates; review each one, since order and count differences are exactly what
  a port can get wrong for real.

The last case of every scenario is `disk-snapshot`: what the stopped server
left in `config/` and `workspace/`. A response only shows what a route
answers, and a route can answer every recorded case correctly while writing
the wrong thing or never flushing. After the last step the harness waits
1.2 s for deferred writes to land on their own, stops the server with SIGTERM,
and fails the scenario if the server has to be killed. Directories (including
empty directories) are recorded by path and mode. Files are recorded by path
from the parity root and by mode: a JSON file structurally, other
text exactly, a SQLite database by its `user_version`, its schema, and the
sorted rows of every table, and any other file by its SHA-256. A database is
read from a copy, together with any write-ahead log beside it, so nothing is
checkpointed; side-car files are recorded by name. The server runs under a
fixed umask of 022, so the mode of an entry it creates with default permissions
does not depend on the machine. The placeholders above apply, and on disk:

- An identifier a response made (a UUID or a chat ID) is shown under that
  response's placeholder wherever the server stores it, whether or not a later
  request named it. A row must then keep the identifier its reply gave.
- Anonymous UUIDs that would collapse distinct paths get numbered aliases
  throughout the snapshot. Bound sessions get aliases in chat identity order;
  unbound paths use their normalized contents. Any remaining duplicate path
  fails the snapshot in both recording and replay.
- A value the scenario fixed itself, such as a request's `requestId` or a
  seed's timestamp, compares as written.
- A number that holds a day in epoch milliseconds shows that day's
  placeholder: `{{todayPlus30}}` for a session that expires in thirty days.
- The bcrypt hash and the JWT secret the fixture account was written with
  compare as themselves wherever the server keeps them, unless a route
  replaced them.

A golden recorded before snapshots existed fails its replay until it is
recorded again. The report's `Disk snapshots matched` line counts the
scenarios whose snapshot matched.

A step can restart the server instead of sending a request:

```json
{ "name": "restart", "restart": true }
```

It stops the server and starts it again on the same directories, and the
steps after it run against the new process with the session the first start
took. Its case holds what the stopped server left, as `disk-snapshot` does,
so a restart between a write and a readback checks that the write reached the
disk and was loaded again. The stop comes right after the previous step, so
a deferred save has only the shutdown to flush it. Scenarios restart for
settings, chat order, archive and tags, tickets, schedules, provider profiles
and assignments, saved searches, folders, boards, and canvases.

On `GET /api/v1/chats/details`, `waitForChatMetadata: true` waits for
the selected chat's non-null activity in the public list, then captures the
full details response once. It is for seeded chats with known activity when
the details check is about durable state, not about startup repair timing.

An HTTP step can append `rawHeaders`, an ordered array of `[name, value]` pairs,
to its regular `headers`. Unlike Fetch, this writes each pair as a separate
HTTP/1.1 field, including repeated names. For example:

```json
"rawHeaders": [
  ["Authorization", "Bearer invalid-fixture-token"],
  ["Content-Type", "application/json"],
  ["Content-Type", "text/plain"]
]
```

Default `auth: "token"` puts the provisioned Authorization before the raw
fields, so this sends the session credential first and the invalid value
second. For an exact order within the raw list, use `auth: "none"` and
`["Authorization", "Bearer {{token}}"]` as a pair. Raw values accept
placeholders and are recorded with those placeholders unexpanded.

A request can hold these placeholders, in a path, a query, a header, or a body:

- `{{token}}`, `{{username}}`, `{{password}}`, `{{projectDir}}`, and
  `{{workspaceDir}}`: values of the server start.
- `{{today}}`, `{{todayPlus<N>}}`, `{{todayMinus<N>}}`: a calendar day in UTC
  as `YYYY-MM-DD`, the form `GET /api/v1/usage` takes. A response that holds a
  day the scenario names shows it under the same placeholder.
- `{{<step>.body.<path>}}`: the value at `path` in the JSON body of another
  step's response, for example `{{bootstrap.body.storeId}}` or
  `{{create.body.endpoints[0].id}}`. Brackets also name literal object keys,
  for example `{{review.body.files[example.txt].patchDigest}}`.
  Use `{{<step>.frames[0].<path>}}` for a value in an earlier WebSocket reply,
  for example `{{replay-first.frames[0].nextAfterOrdinal}}`.
  Use `{{<step>.headers.<name>}}` for a
  response header, with a lowercase name, for example
  `{{catalog.headers.etag}}`. Both are read from that step's response when
  the step runs, so the recorded request keeps the placeholder and the golden
  stays machine independent. A later response that repeats the value shows it
  under the placeholder too, so the golden checks that an update answers with
  the same identifier. In a JSON body, a field whose whole value is the
  placeholder takes the value with its type, so a number stays a number. A
  value that cannot be had, because the step did not run before or the response
  has no such path or header, fails the scenario.

`replay` reports passed and total cases, the share served without falling back
to the original, a table of distinct differences grouped by field, and the
first difference of each failing case as a JSON path. The report has no
timings or temporary paths, so CI checks the committed report with
`git diff --exit-code`. CI also replays the original against its own
recordings, so a TypeScript change to recorded behavior fails until the
scenarios are recorded again.

The loop is only as good as its coverage. Before trusting a green replay for a
unit, plant a deliberate bug in it (a header, a status, an off-by-one) and
confirm the replay fails on the expected field; a surviving mutant means a
scenario is missing.

## Unit cases

A ported function is proven by what the original's own unit tests make it do
(ADR-020). The recorder runs a module's tests with a preload that replaces the
module's function exports through `mock.module` from `bun:test`, and writes
every call down with its arguments and what it returned or threw.

```bash
bun run parity:unit:record common/chat-id.ts --tests common/__tests__/chat-id.test.js --out rust/garcon-contract/tests/cases/chat-id
bun run parity:unit:record common/executors.ts --tests common/__tests__/executors.test.js \
  --guard parseExecutorId:0=isExecutorId --out rust/garcon-contract/tests/cases/executors
bun run parity:unit:replay rust/garcon-contract/tests/cases/chat-id
```

A recording is two files. `cases.jsonl` holds one `{ id, fn, args, result,
origin }` per line; `manifest.json` holds the module, the tests, the SHA-256 of
the case file, the guards, JSON argument declarations, the Bun version, and
the calls that were not captured. Use the repository's pinned Bun (1.4.3):
`record` refuses a different version unless given `--any-bun`, and
`replay` warns about version mismatches.

- `fn` is the export's name, `Class.method` for a static method, and
  `new Class` for a constructor call. A function the module calls through its
  own binding is captured as well, so one test can record several cases. A
  class's methods reach their own class through its inner name, which is not
  replaced, so a call made there is not captured.
- JSON holds most values. What it cannot hold is a marker: `undefined` is
  `{"$":"undefined"}`; NaN, the infinities, and negative zero are
  `{"$":"number","value":"NaN"}` and the like; a Date, a Map, a Set, bytes, and
  a bigint are `date`, `map`, `set`, `bytes`, and `bigint` markers; a thrown
  Error is `{"$":"error","name","message","properties"}` with its other own
  properties, and any other thrown value is a `throw` marker.
- Strings with lone surrogates are `utf16` markers: `value` holds the
  original 16-bit units and `text` holds the projected string with U+FFFD
  for each lone unit. Objects with such keys use an `object-entries` marker
  holding encoded key-value pairs. JavaScript replay reconstructs the
  original string from the units. Rust JSON argument readers use the
  projected text, but results compare the original units. Different units
  across recording runs fail rather than becoming wildcards. Use
  `garcon_cases::markers::utf16(&units)` to build such a result.
- Trap variants follow the recorded calls. Each string leaf of a call's
  arguments is replaced in turn by an empty string, accented text, CJK, an
  astral emoji, a combining sequence, the dotless i, the Kelvin sign, a
  no-break space, a 10,000-unit string, and the object keys `__proto__`,
  `constructor`, `toString`, and `hasOwnProperty`. Object keys are only
  whole-leaf replacements. Each number leaf is replaced by 0, -0, -1,
  0.5, 1e21, 1e-7, and 2^53. An argument that is itself a number, which a
  port receives as the exact JavaScript number, is replaced by NaN and the two
  infinities as well. A nested number or an argument declared with
  `--json <function>:<argument index>` (repeatable, zero-based) does not get
  those traps: it reaches the port as JSON, which cannot carry them. Calls
  the tests make with those values are still recorded. A string leaf that keeps its value
  then takes the trap after its first character and at its end, so that a trap
  reaches past a check on how a value has to start: replacing a whole argument
  with the Kelvin sign never tests `parseBasePath('/K')`. A function gets at
  most 60, the replacements first, spent so that every position has a trap
  with the first call that has it before any trap comes back with a later
  call. The `origin` of such a case names the trap, the leaf, and how the trap
  meets it: `trap:kelvin+after-first@$.args[0]`.
- Every recorded case can be delivered to a port. A port whose function takes
  a value of a type the original checks, such as `parseExecutorId(value:
  unknown)`, cannot receive a trap variant that is an object or a number its
  own parser rejects. Such an argument gets a guard:
  `--guard <function>:<argument index>=<guard>`, repeatable, where `<guard>`
  is an export of the recorded module or `<file>#<export>`. A trap variant of
  that argument is recorded only when the original's guard accepts the value:
  it does not throw and returns something other than `null`, `undefined`, or
  `false`. Calls the tests made themselves are always kept, and so is every
  variant of another argument within the function's budget. Rejected
  variants do not spend that budget: the recorder continues in candidate order
  until 60 variants are accepted or none remain. `record` prints what each
  guard dropped, and the manifest keeps the counts for review.
- Every call is recorded twice, from two runs of the tests and two runs of the
  trap variants. A result that differs becomes a `[..]` wildcard and is printed
  as `noise:`; review each one, and prefer a test or an input whose result is
  stable, since a wildcard lets a port return anything there.
- A call whose arguments or result cannot be encoded is printed and kept in
  the manifest as `not captured`, with the test location. Custom class
  arguments and functions are never encoded. Pass `--instances` to encode
  returned or thrown class instances (including Error properties) recursively
  as `{"$":"instance","name":"ClassName","fields":{...}}`,
  where `fields` contains the encoded enumerable own properties. The
  manifest records this flag for self-replay. Build these Rust results with
  `garcon_cases::markers::instance("ClassName", fields)`, passing a
  `serde_json::Map` of encoded fields. Fields set to `undefined` in the
  original may be omitted from the Rust result.

`record` then calls the original with every case in a fresh process. It writes
the two files only when all of them answer as recorded, so a recording never
contains a result that depends on a test double or on an earlier call the
recording does not hold. `replay` verifies the manifest's digest first: a case
file edited by hand fails before anything is called.

Shapes the interception does not reach take an inputs file instead, with
`--inputs <file.jsonl>` of `{ "fn", "args" }` lines (markers allowed):

- functions that live on instances, since only exports are replaced;
- functions held in an exported object or registry rather than exported
  themselves;
- calls that only ever return a function; give the calls that return an
  encodable value.

A ported crate replays its recording from its tests. `garcon-cases` is a
dev-dependency:

```toml
[dev-dependencies]
garcon-cases.workspace = true
```

```rust
use garcon_cases::{CaseError, replay, unknown};
use serde_json::json;

#[test]
fn recorded_cases_match() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-id"),
        |function, args| match function {
            "parseChatId" => Ok(json!(parse_chat_id(&unknown(function, args.first())?))),
            _ => Err(CaseError::unhandled(function)),
        },
    );
}
```

`replay` calls the dispatcher with each case's function and arguments, as
recorded, and compares what it returns with the recorded result. Numbers
compare by mathematical value without rounding integers.
The Rust replay compares results at the JSON boundary:
recorded `undefined` matches an absent object property or `null` in an
array, but at the root it still requires a marker. Recorded negative zero
also matches a Rust integer zero; float outputs must preserve the sign.
Rust replay rejects any result with a wildcard by default. After reviewing
the listed cases, call
`garcon_cases::replay_with_expected_wildcards(cases_dir, count, dispatch)`
to allow exactly that many wildcarded results. Both an increase and a decrease
fail the test. A function the dispatcher does not handle fails whatever the
recording holds. On a difference
it prints the first one per case with its JSON path, then the distinct
differences grouped by path, and panics unless every case matches.

Replay compares object key order as recorded, including nested objects and
JavaScript's integer-like keys first. A result with different key order fails
even if its values match. The old `GARCON_CASES_AUDIT_KEY_ORDER=1` setting is
accepted as a no-op; no environment setting is needed.
For a typed result, give the dispatcher the port's actual serialized output:
serialize it with `serde_json::to_vec` and read those bytes directly into the
result `Value` with `garcon_js::json::from_slice`. Do not sort or reconstruct
the map's keys to match the recording. This checks the order produced by the
port's actual serializer, including custom `Serialize` implementations.

For a caller-owned object the original passes through unchanged, use
`replay_with_options(cases_dir, options, dispatch)` with
`ReplayOptions { result_order_exceptions: &[ResultOrderException { function,
path, reason }], ..Default::default() }`. The exception covers only the named
function and subtree: `$.result` is the whole result, `$.result.connection`
is one property, and `$.result[*]` is each array element. It does not excuse
different values or array order. Replay prints each exception's reason and
the number of matching subtrees, and fails if an exception matched none.
The exact wildcard count can also be set in these options with
`expected_wildcards`.

A dispatcher reads an argument with the readers of `garcon_cases`, which give
the port the JSON the recorded value round-trips to:

- `round_tripped(function, argument)` is the argument as JSON, or `None` where
  the original received `undefined` or no argument. A property whose value was
  `undefined` is left out, and `undefined` inside an array is `null`.
- `unknown` is the same for an argument the original typed `unknown`, where
  `undefined` and `null` read alike: `null` where it received either.
- `text` is the argument when it is a string, and `None` for `undefined`,
  `null`, or no argument.
- `javascript_number` is the argument as the exact JavaScript number the
  original received, negative zero, NaN, and the infinities included.
- `bigint` is the argument as the `bigint` the original received.

A port that takes a JSON value gets negative zero as `-0.0`. NaN and the
infinities have no JSON form; one that reaches a JSON reader fails the replay
case. Use `javascript_number` when the port takes a number, or declare the
argument with `--json` to avoid generating non-finite traps. An
argument that holds any other marker, such as a Date, a Map, or a Set, is not
handled by these readers: the dispatcher decodes it with
`garcon_cases::markers`, which also builds the markers a result needs.

The demonstration is `common/base-path.ts`: its recording is in
`rust/garcon-cases/tests/cases/common/base-path`, and
`rust/garcon-cases/tests/common_base_path.rs` ports the two functions beside
the ported unit tests and replays all 155 cases.

## Unit coverage dispositions

Every original unit test file has one row in a disposition table, so a port can
be audited file by file instead of by a search for ported test names. A table
lives at `rust/<crate>/tests/unit-coverage.md` and holds the files that crate
ports:

| Original file | Tests | Status | Coverage |
| --- | ---: | --- | --- |
| server-agents/codex/src/agents/codex/__tests__/usage-format.test.ts | 26 | tests | `tests/cases/usage_format.rs`: `recorded_codex_usage_lines_match`. |
| server-agents/codex/src/agents/codex/app-server/__tests__/build-user-input.test.js | 7 | recording | `tests/cases/app-server-request-builders` (184 cases). |
| server-agents/codex/src/agents/codex/app-server/__tests__/paginated-history-source-long.test.js | 1 | suite | `codex-scripted-paginated-history.test.ts`. |
| <path> | <count> | partial | <existing evidence and the remaining gaps> |
| <path> | <count> | not applicable | <the reason none of the port applies> |
| <path> | <count> | unreviewed | |

- `Original file` is the repository path of a `*.test.*` or `*.spec.*` file
  under `server/**/__tests__`, `server-agents/**/__tests__`,
  `common/__tests__` or `cli/__tests__`. It appears in exactly one table.
- `Tests` is the number of declarations in the file: a call or a tagged
  template of `test` or `it`, an `it.each` table once. The checker recounts
  the file, so the row changes with it.
- `Status` is `tests` (Rust tests), `recording` (a directory under
  `tests/cases`), `suite` (an integration or scripted suite), `not applicable`
  (with the reason), `partial` (where evidence exists but has gaps), or
  `unreviewed`, the state a row starts in. A row cannot claim complete
  coverage while describing missing, partial, untraced, or nearest coverage.
- `Coverage` names the Rust tests, the recording or the suite, and says where a
  named behavior has no Rust test. Use `path.rs::test_name` to name a specific
  Rust test and a repository-relative path for an integration suite. SACS
  driver citations use `driver` followed by the backticked registered ID.
  A cell cannot contain `|`.

For a specific title that does not apply, write
``Not applicable: KIND `TITLE` [reason: EVIDENCE]``. Use exactly one of
`injection-only`, `no production caller`, `unit stays JavaScript`, or
`input not representable`.
Name the original title and give the production evidence. For
`unit stays JavaScript`, the reason is the backticked shipped asset path,
then `; `, then the backticked original test file that still covers it.
For `input not representable`, name the Rust type or signature that excludes
the input, then `; `, then a backticked `file.rs::test_name` checking the
untyped entry point or the literal `no untyped entry` when no such entry exists.
An exempt title is not a coverage gap; any remaining applicable gap still
requires `partial`. A whole-file `not applicable` row needs a prose reason.

The checker prints the file, test and unreviewed counts of every table,
including a separate count of partial files and original tests in those files:

```bash
bun test ./rust/parity/src/__tests__/unit-coverage.test.ts
```

It fails when a file has no row or has more than one, whatever the other rows
say, when a row names a file that does not exist, when the `Tests` count is
stale, and on a malformed row: the separator and every row need exactly the
four columns. A new original test file fails it until it has a row; a moved
test takes its row along. Every table in a file is read, and a row left
without its header is a problem, so a merge that keeps two copies of a table
fails. The checker resolves cited Rust files, qualified test names, suite files,
and SACS drivers. Whether those tests pin the claimed behavior is the owner's
statement.

Rows start in the table of the crate that owns the original's directory. An
owner may move a row to the table of the crate that actually covers the file.

| Original path | Table |
| --- | --- |
| `cli/` | `garcon-cli` |
| `common/` | `garcon-contract` |
| `server/common/` | `garcon-base` |
| `server/runtime/` | `garcon-runtime` |
| `server/remote/transport/` | `garcon-link` |
| the rest of `server/remote/` | `garcon-executor` |
| `server/controller/ledger/` | `garcon-ledger` |
| `server/controller/chats/` | `garcon-chats` |
| `server/controller/chat-execution/`, `commands/`, `agents/`, `executors/` | `garcon-execution` |
| `server/controller/routes/`, `ws/` | `garcon-http` |
| `server/controller/auth/`, `api-providers/`, `settings/`, `snippets/`, `preambles/`, `chat-boards/`, `chat-canvas/`, `tickets/`, `scheduled-prompts/`, `pull-request-reviews/` | `garcon-stores` |
| the rest of `server/controller/` | `garcon-controller` |
| `server-agents/interface/` | `garcon-interface` |
| `server-agents/common/src/search/` | `garcon-search` |
| the rest of `server-agents/common/` | `garcon-agents-common` |
| `server-agents/<id>/` | `garcon-agent-<id>` |

## Shadowing the end-to-end suites

Recorded scenarios only cover the inputs someone wrote down. Following
Anthropic's account of [migrating its API to Rust](https://www.anthropic.com/research/migrating-api-to-rust),
whose port passed 98% of its tests while matching only about a quarter of real
traffic, the front door is also verified on the traffic of the existing
end-to-end suites:

- `GARCON_TEST_CONTROLLER=front-door` makes the integration fixtures start
  the controller behind the front door, so the server integration suite (with
  the deterministic scripted providers standing in for live models, as the
  article replays one model output to both implementations) and the Chromium
  suite run unchanged against it.
- `GARCON_RS_SHADOW_LOG` shadows that traffic: each response a native unit
  serves is compared with the original's answer to the same request. A
  `diverge` line names the first differing field and, for bodies, the byte
  offset of the first difference and both lengths, so divergences with one
  cause group together.
- `bun rust/parity/compare-junit.ts <original> <front-door>` compares the JUnit
  reports of the two runs test by test and fails on any outcome that differs.

```bash
cd integration-tests
GARCON_TEST_CONTROLLER=original bun run-server-tests.ts --reporter=junit --reporter-outfile=/tmp/original.xml
GARCON_TEST_CONTROLLER=front-door GARCON_RS_SHADOW_LOG=/tmp/shadow.log \
  bun run-server-tests.ts --reporter=junit --reporter-outfile=/tmp/front-door.xml
bun ../rust/parity/compare-junit.ts /tmp/original.xml /tmp/front-door.xml
grep -c ^diverge /tmp/shadow.log
```

A test that fails or skips under both controllers is reported separately;
neither is a passing parity result. Shared failures fail the gate.

## Harness modes

Server integration tests default to the TypeScript controller and worker.
Set `GARCON_TEST_CONTROLLER=rust` to start the native controller (no front
door), and `GARCON_TEST_WORKER=rust` to use the standalone native worker on a
remote lane. Both selections are independent. The binary overrides are
`GARCON_TEST_RUST_CONTROLLER_BINARY` and `GARCON_TEST_RUST_EXECUTOR_BINARY`;
without them the fixtures use the release binaries in `rust/target/release/`.
Set `GARCON_TEST_RUST_COMBINED_BINARY` with `GARCON_TEST_WORKER=rust` to
test the combined `garcon-server executor` for serving and credential reveal
instead of the standalone worker.

To compare existing JUnit reports, pass corresponding runs of the same
tests and lane to `compare-junit.ts`. It pairs by file, classname, and test
name, using report order for repeated parameterized titles. Missing
occurrences and shared failures fail the comparison.

To produce quadrant evidence directly, run `cli.ts suites` from the repository
root on the build machine. Each stack is `controller,worker,cli`, independently
set to `original` or `rust`. The lane sets the fixture's default backend;
some suites select their own backend explicitly. Build the release binaries
used by the stacks first. The runner uses `rust/target/release/` or
`$CARGO_TARGET_DIR/release/`, and honors the fixture binary overrides including
`GARCON_TEST_RUST_CLI_BINARY`.

```bash
bun rust/parity/cli.ts suites --lanes local,controller-dials,worker-dials \
  --left original,original,original --right rust,original,original \
  --report rust/parity/outcomes.md 'tests/server/persistence-*.test.ts'
```

Pass files, directories, or quoted globs relative to `integration-tests/`
(or prefixed with `integration-tests/`), or use `--files-from` with one selector
per line. Blank lines and lines starting with `#` are ignored. Browser suites
use the same command: select `--lanes local` with `tests/e2e` or `tests/chromium`
after building the SPA and installing the pinned browsers and their system
dependencies as in the integration-test workflow.

For a lift evidence run, pass `--evidence <full commit SHA>` of the source and
binaries under test. The runner writes the report to `rust/parity/evidence/<SHA>/`
even when outcomes differ; `--report` then names the Markdown file in that
directory (default `suite-outcomes.md`). Pass the SHA explicitly because the
build-machine mirror has no `.git`. Pull the evidence directory back through
the wrapper and commit only the generated Markdown outcome reports (`*.md`).
Evidence runs and `traces record` require `command -v sh` to select
`/usr/bin/sh` resolving to dash. Shell goldens retain that path in stderr.
For every suite and side, the report points to
`raw/<report>/<attempt>/<lane>/<suite>/`. That ignored directory keeps the
runner's JUnit XML and verbatim `.xml.launches` file when produced, even for
passing suites. It also keeps Bun stderr for failed or incomplete runs and
summarizes assertion failures in the report. Check the final candidate's
reports with the [original trace completeness census](parity/README.md).

The first evidence report and its raw diagnostics are not overwritten. To
investigate a flake, reuse its `--evidence` SHA and `--report` name with
`--rerun-test <test name>` and `--rerun-cause <cause>`. The attempt writes a
separate report and both stacks' JUnit, even if it passes, and adds the test,
SHA, cause, and report links to `flakes.md`.

Each file runs in a separate Bun process on each stack with concurrency one.
Server files use the same lane setup as the regular integration runner.
The report names missing or changed outcomes, shared failures, and shared
skips. To count as equal, a file must have comparable tests, all passing, and
paired launches of the requested implementations for every changed role the
left run actually launched. At least one changed role must be exercised (or
one paired launch for identical stacks). The report lists each side's
launches and the required, paired, and missing roles per file. A passing
controller-only suite can match without a worker or CLI launch; an original
worker launch without a corresponding Rust worker launch is partial stack
evidence. A suite
that starts the CLI itself does so through `spawnCli` in
`integration-tests/support/cli-fixture.ts`, which honors the CLI binary
override and records the launch; spawning `cliCommand()` directly leaves no
launch evidence. A file without a paired launch for any compared role is
listed separately with its [native test
counterpart](parity/suite-native-counterparts.json) or `none`. Differences,
shared failures, incomplete suite runs, partial stacks, and missing counterparts exit 1;
invalid invocation or setup errors exit 2.
[`suite-original-only.json`](parity/suite-original-only.json)
lists exact JUnit identities for original-only controller tests, with the
reason and native test source. These cases still run, but only the listed
passing original occurrences are reported separately from the parity counts.
Files with no comparable tests are not counted as equal. The native tests
named by the list are run by Cargo, not by this command.
The original still compares any recorded trace for these titles. On a
Rust controller their traces are reported as not compared, with the
counterpart path, and do not enter the trace match or regression counts.

## SACS on a Rust worker

Run one SACS driver and its scripted server suites at a time. Compare the
original and Rust workers on the same build machine with the original
controller in both dial directions. The Local (`in-process`) lane starts no
worker; it cannot verify a Rust integration under the original controller.

OpenCode is the worked example. Use the pinned `opencode-ai` package from
`integration-tests/bun.lock`, not a system install. The Linux scripted tier
checks the real binary version, isolates configuration and storage, and
serves model responses from a fake Chat Completions server. Run the sequence
through the build wrapper using your worktree label (here, `link`):

```bash
"$HOME/bin/garcon-rs-remote" link -- bash -c '
  set -e
  export CARGO_BUILD_JOBS=1
  cargo test -p garcon-executor -- --test-threads=1
  cargo clippy --locked -p garcon-executor --all-targets -- -D warnings
  cargo build --locked -p garcon-executor --release
  export GARCON_TEST_RUST_EXECUTOR_BINARY="$CARGO_TARGET_DIR/release/garcon-executor"

  cd ../integration-tests
  test -x node_modules/.bin/opencode || bun install --frozen-lockfile
  node_modules/.bin/opencode --version
  out="$HOME/tmp/link-opencode-parity"
  mkdir -p "$out"
  export GARCON_TEST_CONTROLLER=original GARCON_SACS_DRIVERS=opencode
  for worker in original rust; do
    export GARCON_TEST_WORKER="$worker"
    for lane in remote-controller-dials remote-executor-dials; do
      export GARCON_TEST_EXECUTION_BACKEND="$lane"
      status=0
      bun test --max-concurrency=1 --timeout=30000 --reporter=junit \
        --reporter-outfile="$out/server.$lane.$worker.xml" tests/server/opencode-*.test.ts \
        > "$out/server.$lane.$worker.log" 2>&1 || status=$?
      printf "%s server %s (%s)\n" "$lane" "$worker" "$status"
      tail -n 6 "$out/server.$lane.$worker.log"
      status=0
      bun run test:sacs --reporter=junit --reporter-outfile="$out/sacs.$lane.$worker.xml" \
        > "$out/sacs.$lane.$worker.log" 2>&1 || status=$?
      printf "%s SACS %s (%s)\n" "$lane" "$worker" "$status"
      tail -n 6 "$out/sacs.$lane.$worker.log"
    done
  done
  cd ..
  compare_status=0
  for lane in remote-controller-dials remote-executor-dials; do
    for suite in server sacs; do
      bun rust/parity/compare-junit.ts "$out/$suite.$lane.original.xml" "$out/$suite.$lane.rust.xml" \
        > "$out/$suite.$lane.compare.txt" || compare_status=$?
      printf "%s %s comparison\n" "$lane" "$suite"
      head -n 2 "$out/$suite.$lane.compare.txt"
      tail -n 1 "$out/$suite.$lane.compare.txt"
    done
  done
  exit "$compare_status"
'
```

`remote-controller-dials` means the controller dials the worker; the fixture
uses the Rust binary for `connection-url` in that lane. For
`remote-executor-dials` the fixture sets `GARCON_CONTROLLER_URL`; do not set it
yourself. Set `GARCON_SACS_DRIVERS` and the server suite paths for the provider
being registered. Install its pinned CLI using that provider's fixture
instructions. Report the counts from the top-level JUnit suites (one per
file), and use the `DIFFERS` lines and corresponding test logs to explain
each mismatch. A case that fails on both workers is not positive parity
evidence.

For a preflight before the full matrix, run
`tests/server/opencode-scripted-model.test.ts` in both dial directions with
`--test-name-pattern "creates native session identity before the first turn terminal"`.
The worker awaits every integration's `lifecycle.stop()` before its
`LocalSet` exits, so a provider's stop must wait for its own child processes
to settle.

## Suite traces

`GARCON_TEST_TRACE_DIR` writes one private JSONL file per test file. The
test client records its HTTP exchanges, replies to its own WebSocket
requests, and broadcasts in arrival order within each chat and event type.
Trace recording is off unless that variable is set.

```bash
bun rust/parity/cli.ts traces record --suite integration-tests/tests/server/tickets.test.ts --out "$HOME/tmp/golden"
(cd integration-tests && GARCON_TEST_TRACE_DIR="$HOME/tmp/run" bun test --max-concurrency=1 tests/server/tickets.test.ts)
bun rust/parity/cli.ts traces compare "$HOME/tmp/golden" "$HOME/tmp/run"
```

The suite runner checks committed broadcast goldens under
`rust/parity/suite-traces/<lane>/` for each selected file and stack. Record
these on the corresponding `--lane` with `traces record --broadcasts-only`.
The record command defaults to Local and always uses the original stack.
Remote recording requires an observed original worker launch. For the
eight traced suites, record and compare the two remote lanes separately
from their Local goldens:

```bash
suites=(
  tests/server/chat-boards.test.ts tests/server/chat-lifecycle.test.ts
  tests/server/claude-scripted-permissions.test.ts tests/server/claude-scripted-steer.test.ts
  tests/server/fork-run.test.ts tests/server/queue-lifecycle.test.ts
  tests/server/reconnect-transcript.test.ts tests/server/tickets.test.ts
)
for lane in controller-dials worker-dials; do
  bun rust/parity/cli.ts traces record --lane "$lane" --broadcasts-only \
    --out "rust/parity/suite-traces/$lane" --suite "${suites[@]}"
done
bun rust/parity/cli.ts suites --lanes controller-dials,worker-dials --require-traces \
  --left original,original,original --right rust,rust,original "${suites[@]}"
```

`traces record --strict` also records the client-dependent order: `projection`
names the projection that recorded the golden, `chatOrder` gates the order
tracks, and `receiveOrder` with `replyPayloads` diagnoses interleavings. The
comparer refuses a golden whose stamp is missing or older than
`PROJECTION_VERSION` in `src/chat-order.ts`. The suite runner gives that file
its own `stale-golden` status and lists each title as `TRACE STALE GOLDEN`;
`traces compare` and `traces replay` report it the same way. That is neither a
match nor a difference, and the run fails until the golden is recorded again.
Approved re-publications are collapsed before the recorded runs are
compared. Only explicitly variable leaves can become wildcards. A title
with an unresolved broadcast group, payload, or contract-order difference
stays legacy only and is reported as `UNSTABLE CONTRACT`; a stamped golden
cannot omit a group marked unstable. Bump the constant whenever the
projection changes what a golden holds.

Set `GARCON_PARITY_RAW_TRACES` to a directory to keep each sample's raw JSONL
beside its JUnit report, in `<directory>/<lane>/<suite>/<stack>-record-<run>/`
for the recorder and `<directory>/<lane>/<suite>/<stack>-compare-<side>/` for
the runner. Rebuild using the same number of original samples without
launching a suite:

```bash
bun rust/parity/cli.ts traces record --strict --from-raw "$HOME/tmp/kept-traces" \
  --runs 3 --lane controller-dials --suite integration-tests/tests/server/tickets.test.ts \
  --out "$HOME/tmp/rebuilt"
```

Live recording and offline rebuilding require an original controller launch
on every lane, an original worker launch on dial lanes, and no non-original
launches. Rebuilding requires complete passing JUnit reports, the verbatim
`.launches` file, and capture-time SHA-256 digests for the log, JUnit and
JSONL in `capture.json`. A rerun replaces the prior sample directory rather
than mixing files from two attempts. The rebuild uses the live recorder's
projection and merge, not native samples. See [recording provenance](parity/README.md)
for the trust boundary, the approved legacy cohorts, and the corrections to
the stamp-7 and stamp-8 evidence.

Fresh raw captures include where the fixture parsed a new turn's HTTP
acceptance relative to parsed frames on the same socket. This is diagnostic,
not a difference or a field stored in the golden. Use
`traces action-order <raw trace dir>` to inspect accepted actions and the
raw record numbers of their correlated terminals. A `null`
`replyAfterTerminal` means no terminal could be correlated, not an on-time reply.

`--require-traces` checks every selected lane and file for a golden or a
whole-test unstable-original declaration before starting tests. The projection
retains each socket's broadcast payloads and its per-chat order of row,
processing, and terminal events, without HTTP bodies or direct reply payloads.
A golden with `chatOrder` gates the independent order tracks under ADR-033
instead of the legacy mixed per-chat order. The tracks distinguish transcript
and turn rows, processing, view replacement, transient revisions, lifecycle,
reload requests, terminal attachments, and same-type last-write updates.
The comparer still checks payloads, including `replyPayloads` where recorded.
Order-free frames may reorder; counts for coalesced frames and settings
capture suffixes are reported separately from payload failures.

`receiveOrder` records the complete per-socket sequence of broadcast and
correlated reply types with chat identity and selected protocol fields. It is
informational: the report calls a reorder `accepted interleaving` only when
the payload and `chatOrder` checks pass. A legacy golden without that proof
produces an unclassified observation instead. All projections respect group
exclusions. When an older receive slot has no revision coordinate, the
settings and board inventory comes from its stored broadcast payloads; the
comparer does not invent the missing receive position. The normal record
command does not opt titles into the additional projections.

Traced fixtures fence initial socket attachment on executor readiness and
search startup. The comparer does not drop initial search status or executor
bulk-ready frames on live captures. Raw captures from before the fixture fence
need their original, narrowly scoped startup omissions when reprojected.

On sockets opened by the fixture after a controller restart, the projection
also leaves out the first list refresh if it is the workspace-wide
`chat-list-refresh-requested` with reason `metadata-repaired`. A socket that
attaches after repair has no stale list to refresh. Other list refreshes
stay compared. Reports count the omissions and cite the publication tests.

For terminal attachments, the broadcast projection joins ordinary replay and
live output into a byte stream per socket, terminal and attachment. Sequence
breaks stay visible; status watermarks reference byte offsets instead of
chunk counts. Other terminal status fields and fragmented delivery stay
compared frame by frame. Fixture-only aliases for roots, CLI entry points,
and command delimiters apply to the joined text, not individual chunks.

A missing trace or different broadcast fails the suite comparison, except for
traces in [the open trace regression list](parity/suite-trace-regressions.json).
These are not approved differences or passing parity. A moved divergence is
reported. A listed trace that now matches fails until removed. A regression
explicitly marked intermittent is still reported when it matches and does not
count as equal. Exclusions
and open regressions are counted separately in the same outcome report.

To replay one trace and see adjacent events on both sides of the first
divergence:

```bash
bun rust/parity/cli.ts traces replay --lane worker-dials --stack rust,rust,original \
  --suite tests/server/chat-lifecycle.test.ts \
  --test 'chat lifecycle > preserves provider context across direct turns'
```

`--test` is the trace name: the describe path and the test joined by ` > `,
with a parameterized title formatted as Bun's runner formats it, `$property`
included. The replay applies the suite's known differences and exclusions,
and selects exactly that test. Without options it replays on the Rust
controller and original worker and CLI on Local. For standalone
`traces compare`, pass the lane of the recordings with `--lane` to select
the matching exclusions.

Recordings use two sequential runs with the pinned Bun and the original
controller and worker; use `--runs <N>` to sample more. Review every printed
wildcard. `rust/parity/trace-unstable.json` declares original nondeterminism by
lane, suite and either full test name or normalized chat ID (or `null`) and
event type. A declaration without `lane` applies only to Local. A test declared
at the broadcast root (`"path": "$.broadcasts"`) requires an explicit lane and
is reported as unstable-original, with no golden or parity result. Other test
declarations with a `path` exclude only that JSON path.
Declarations include a reason and are counted separately. HTTP and
reply structure and order otherwise block recording on change. Broadcast
groups that disagree across recording runs are also reported and saved as
exclusions in the golden, not replaced with wildcards. Comparison reports the
first difference per test and groups differences by JSON path and kind.

The trace oracle does not count `preambles.test.ts` against a port: its two
scheduled chats share `runAtUtc` and their first broadcasts can arrive in
either order. This swaps their chat aliases and changes the subsequent HTTP
trace even when each chat's preamble order is correct.

`rust/parity/native-smoke-stage.sh` is the gate's native smoke stage: nine
provider-free suites on Local, the original against the release Rust
controller and executor, with strict traces required. It fails on an
assertion failure, a trace difference, a stale golden or a partial stack, and
takes about four minutes after a release build:

```bash
GARCON_SMOKE_RELEASE_DIR="$CARGO_TARGET_DIR/release" bash rust/parity/native-smoke-stage.sh
```

## Known differences

The [lift inventory](parity/known-differences.md) lists the recorded
exceptions and the decisions outside the recordings. Update its matching row
when adding, changing, or removing a fixture exception. The inventory test
checks the linked source line and its fingerprint against the fixture.

Only user-approved exceptions under ADR-015 go into
`rust/parity/known-differences.json`. An entry names either a `scenario` or
a repo-relative `suite`, and includes `case`, `path`, the exact Rust
`result` at that JSON path, and a `reason`. For example, a scenario case
named `range` would use a path such as `$.headers["content-range"]`.
Use the containing object's path when the approved result omits a field.
The edge replay uses these entries only with `--build`. A scenario approval
may include `"buildLabels": ["native"]`: run the named build with `--label native`
to apply it. Other labels compare against the golden with no approval or
staleness check for that entry. Without `buildLabels`, the approval applies
to all build labels. A suite approval may include
`"lanes": ["controller-dials", "worker-dials"]`; other lanes neither apply
the approval nor require that case to be present. Without `lanes`, it applies
on all suite lanes.

For a recorded unit, use `known-differences.jsonl` beside its manifest.
Each line has `fn`, the recorded `args`, the exact encoded Rust `result`,
and a `reason`. The Rust replay counts approved results separately; the
original's replay ignores this file. Approved results are literal, without
wildcards. A case fails if it differs in another way or matches the original
again, so obsolete entries must be removed.

## Benchmarks

`bun run rust:bench` compares the original, the native Rust controller, and
the default front door. It writes [`BENCHMARKS.md`](BENCHMARKS.md) and raw
samples (`--raw` sets their path). Build the production web app with
`bun run build` and release binaries with `bun run rust:build`, which also
builds the `garcon-bench` load generator. Run it on an otherwise idle Linux
machine; the driver and servers share its CPU. `--phase core` measures
process, HTTP, and WebSocket ping first. `--phase workloads --previous <raw>`
adds the stateful and remote workloads to those results on the same build.
`--phase recheck --previous <full-raw>` reruns only settled shutdown and the
remote executor workloads, retaining the other measurements.

## Porting a unit

1. Claim the unit in [`MAP.md`](MAP.md) and read its ADRs.
2. Extend or add scenarios until every route the unit serves, its error paths,
   and the state it reads are exercised. Record and review the noise.
3. Implement the unit in `garcon-server/src/<unit>.rs` with a `claim` function
   that accepts only requests the unit fully owns, and a kill switch.
4. `bun run rust:build && bun run parity:replay:rust` must pass every case.
   Commit the updated `parity/replay-report.md`.
5. Run `bun test ./scripts/__tests__/test-inventory.test.js`.
6. Run the mutation check described above, then mark the unit done in the map
   with its replay result.

Rust code is formatted with `cargo fmt` and must pass
`cargo clippy --all-targets -- -D warnings`. A C compiler and linker are
required for bundled dependencies.
