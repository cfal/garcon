# Rust Engineering Rules

Read these with the [workspace guide](README.md) and the relevant product
contract before changing Rust code. The TypeScript reference and recordings
pin existing behavior; they do not prescribe the shape of new Rust modules.

## Compatibility

- Preserve observable behavior in refactors, including validation order:
  when input is invalid in two ways, the first error is part of the contract.
- Review intentional behavior changes explicitly. Update the contract and its
  tests together, and record a reviewed divergence from the reference in the
  [known-difference inventory](../../parity/known-differences.md) when applicable.

## Crates

- Follow the [crate boundaries](MAP.md#crates). Keep shared dependency edges
  one-way: from link and base toward interface, contract and JS helpers, not
  from those foundations back into a server role.
- Keep the executable entry points thin. Controller policy, executor host
  operations and provider-specific behavior have separate owners. Route
  Local and remote execution through the same capability interfaces.
- Expose only modules and types needed across crate boundaries. Check changes
  to the dependency graph with the workspace structure tests.

## Errors

- Return recoverable failures as `Err`. Preserve the contract fields of
  `DomainError` and `AgentCallError` (code, message, status, retryable, kind).
- Error codes and published error text are contract. Preserve them exactly
  unless the behavior change is intentional.
- No `unwrap`, `expect`, or `panic!` for recoverable failures. For a genuinely
  impossible state, write `// INFALLIBLE: <why>` on the line above.
- No `todo!` or `unimplemented!` on production paths.
- Silence a lint with `#[expect(lint, reason = "...")]`, not `#[allow]`.
- No `unsafe` without a `// SAFETY:` comment, and only where no safe API
  exists.
- `hasNodeErrorCode` and `diagnosticErrorCode` read `.code` and `.name` off
  any thrown value; `garcon_base::errors` can only see what it is told about.
  A new error type that carries a code or its own JavaScript class name
  implements `garcon_base::errors::DiagnosticError` and reaches those
  functions as `ErrorInput::Diagnostic(&error)` before it is erased to
  `dyn Error`; a type that is routinely erased first gets a downcast in that
  module and a test through the erased path. Test with the concrete error a
  real failing call produces (`std::io::Error` from the file system), never
  only with a stand-in built for the test.
- A subclass in the original is a struct of its own in the port, so
  `downcast_ref::<Base>()` does not see it. Wherever the original tests
  `instanceof` a base class (`DomainError`, `AgentCallError`), use the
  helper that accepts every subclass (`garcon_base::domain_error::as_domain_error`,
  `garcon_base::executor_disconnect::as_agent_call_error`), and test the
  site with each subclass through the erased path.
- The erased error type stays `Box<dyn Error>`; do not add a global error
  registry or diagnostic trait object. `garcon_base::errors` recognizes OS
  errors through erasure.
  Higher-level crates downcast their own diagnostic error types before
  populating a public `errorCode`, with a test of the erased path.
- Lone surrogates (standing compatibility decision). The JSON boundary
  replaces an unpaired surrogate with U+FFFD. A recorded case in which the
  original rejects or treats specially a string only because of an unpaired
  surrogate, and Rust accepts the replaced text, is listed in the case's
  `known-differences.jsonl` with the reason "lone surrogate replaced at the
  JSON boundary" and the port's exact result; it needs no further approval.
  Never make a validator reject a genuine U+FFFD, and never add a lossless
  string type to carry surrogates. A function whose original works on UTF-16
  code units is still ported and tested on code units. The same holds for a
  result: where slicing by code units leaves an unpaired surrogate in what the
  original returns, the port returns U+FFFD in its place and the case is
  listed with the reason "unpaired surrogate in a result".
  Exception, before a durable write: where the original refuses an
  ill-formed string before it writes (creating the account, changing the
  username, a ticket mutation, a chat row, a stored path), the port refuses
  too, and decides per field, never from the body as a whole: a surrogate in
  another field, or in a duplicate key that a later one overwrites, must not
  change the answer. `garcon_js::json::parse_with_unpaired_surrogate_fields`
  reports it for named top-level strings, and
  `parse_replacing_unpaired_surrogate_values` marks ill-formed string values
  at any depth so the ordinary validation then rejects them as the original
  does, in its order and with its message. The validator itself is unchanged
  and a genuine U+FFFD still passes. A boundary replacement must never turn
  a refused input into a stored file. Review new durable text validation
  against these invariants.
  Shell has the same exception before execution. The controller retains a
  lone escape in the literal command's JSON token and sends it in the existing
  launch prompt field; Local and workers reject it at Shell admission. Do not
  send a separate surrogate flag on the executor link.
  Keep the original refusal for scheduled-prompt names and title templates,
  ticket refinement drafts, and validated text in embedded command JSON.
- Prototype lookups (standing compatibility decision). Where the
  original indexes a plain object with an untrusted key and so returns an
  inherited member (`table["__proto__"]`, `"constructor"`, `"toString"`),
  or assigns through such a key and changes a prototype instead of adding an
  entry, Rust looks up and stores own keys only and takes the original's
  normal path for a missing or present key. Each recorded case that differs
  is listed in the case's `known-differences.jsonl` with the reason
  "prototype lookup in the original" and the exact Rust result; it needs
  no further approval. Rust never emulates a prototype.
- A request header is read as Fetch's `headers.get()` returns it: every field
  of that name, each trimmed, joined with `", "`. Reading only the first
  field accepts requests the original refuses.

## JSON

- `serde_json` is built with `preserve_order`. Declare struct fields in the
  order the original writes its object literal.
- A property the original leaves `undefined` is absent:
  `#[serde(skip_serializing_if = "Option::is_none")]`. A property it sets to
  `null` is `null`. Where the original distinguishes the two on input, keep
  both states; do not collapse them into one `Option`.
- A parser of untrusted input takes `&serde_json::Value` and validates as the
  original does, in the same order. Do not replace it with a derived
  `Deserialize`, which reports different errors and accepts different input.
- Numbers: a JavaScript `number` is an `f64`. A value the original checks
  with `Number.isSafeInteger` (or a narrower range) is the Rust integer type
  that covers the range. A value it checks only with `Number.isInteger` is a
  `garcon_js::Number` validated with `garcon_js::is_integer`: the original
  accepts 1e21 there and echoes it as `1e+21`, and no Rust integer type does
  both. Do not pick a wider integer type to make such a case pass.
- Negative zero: an integer type has none. The original keeps `-0` where a
  client sends it and prints it as `0` on every output path, so a port holds
  the value in a plain integer type, and the replay matches a recorded `-0`
  against an integer zero. Do not model a signed zero around an integer.
  `serde_json` writes the `f64` 1.0 as `1.0`, where JavaScript writes `1`: a
  value that can be fractional and
  reaches output is written through `garcon_js::Number`.
- Read JSON text that comes from outside (files, sockets, child processes,
  HTTP bodies) with `garcon_js::json::from_str` and `from_slice`, not
  `serde_json`'s. They replace a lone surrogate escape, which a JavaScript
  string can hold and a Rust `String` cannot, with U+FFFD instead of failing
  the whole document.
- A number beyond the double range (`1e400`, which the original reads as
  infinity and prints as `null`) is a parse error. Record such cases in
  `known-differences.jsonl` with the reason "number beyond the double range
  is a parse error at the JSON boundary".
- The parser bounds container depth before allocating a recursive value.
  `garcon_js::json::MAX_JSON_DEPTH` is below Bun 1.4.3's measured
  40,000-container round-trip limit so Rust worker stacks can drop parsed
  values safely. The stored ledger row counts toward that limit; validate it
  before append. Decoders for transcript transport or archive envelopes use
  the named `TRANSCRIPT_ENVELOPE_DEPTH_MARGIN` for their outer containers,
  not to admit deeper stored rows. Use the shared JSON writers and
  `Opaque::from_ref` on arbitrary nested transcript, history, and wire
  payloads. Keep deep values in `Opaque` or release raw trees through
  `garcon_js::json::drop_value` so an async caller's stack need not hold
  recursive destruction.
- Opaque JSON, a value that came from outside and is written out again (tool
  input, provider payloads, stored rows), is a `garcon_js::json::Opaque`, not
  a bare `serde_json::Value`. `Opaque` reads numbers as JavaScript doubles and
  prints them as JavaScript does; a `Value` prints `1.0` where the original
  prints `1` and keeps integers beyond 2^53 that the original rounds.
- Serialize a type that holds a `Number` or an `Opaque` to text (`to_string`,
  `to_vec`, `to_writer`). `serde_json::to_value` reparses the tokens and loses
  their formatting.
- `JSON.stringify(value, null, 2)` is `serde_json::to_string_pretty`. Add a
  trailing newline only where the original does.
- A message type has one field order in the port, the shared parser's
  (`contract/chat-message-coercion.ts`), also where a provider converter of the
  original writes the same keys in another order (the Claude and opencode
  converters write `allowMultiple` before `header` in an ask-user-question
  prompt). Every reader re-parses a message with the shared parser
  (`legacy/server/remote/client/remote-agent-integration.ts`,
  `legacy/server/controller/ledger/codec.ts`, the web projection), so the
  converter's order is never read. The converter's replay names that subtree,
  and only it, in a `ResultOrderException` with the reason. The contract type
  does not change and gains no order switch.
- A converter of the original that hands a raw array from the model to a
  message (`changes`, `allowedPrompts`) becomes a call of the contract's
  coercion for that field (`as_optional_changes`, `as_allowed_prompts`), the
  function the shared parser applies on every read, never a normalization of
  the converter's own. A recorded case whose raw array holds members that
  function drops is listed in `known-differences.jsonl` with the reason "raw
  array read as the shared parser reads it". Provisional until the user
  confirms it (MAP.md, open questions).

## Strings

- JavaScript measures strings in UTF-16 code units. Every limit, truncation,
  offset, cursor, or index that comes from `.length`, `.slice`, `.substring`,
  `.charCodeAt`, or a regex match index uses `garcon_js::utf16`, never
  `str::len` or byte slicing. `Buffer.byteLength` and `TextEncoder` are UTF-8
  bytes, which is `str::len`.
- A JavaScript string can hold a lone surrogate and a Rust `String` cannot.
  Use the [boundary rules](#errors) when adding a recorded case with one.
- `Array.prototype.sort` is stable and, without a comparator, compares string
  forms by UTF-16 code unit. Use a stable sort (`sort_by`), never
  `sort_unstable`, and compare by UTF-16 units where the original does;
  `str::cmp` orders astral characters differently. `localeCompare` and `Intl`
  depend on ICU: record cases with accented, CJK, and emoji input before
  choosing a crate.
- `Map`, `Set`, and object keys iterate in insertion order: `IndexMap` and
  `IndexSet`, with `shift_remove` for `delete`. Integer-like object keys come
  first in numeric order.
- Regular expressions are translated one pattern at a time, with recorded trap
  inputs (Turkish dotless i, the Kelvin sign, non-ASCII digits, no-break
  space). Without the `u` flag, `\w`, `\d`, and `\b` are ASCII-only in
  JavaScript and Unicode-aware in the `regex` crate; `\s` in JavaScript
  includes U+FEFF and U+00A0. Lookaround and backreferences need
  `fancy-regex`. Compile each pattern once in a `LazyLock`.
- `parseInt` reads a numeric prefix, `Number()` does not, `Math.round` rounds
  half toward positive infinity, and `toFixed` does not round half to even.
  Use the helpers in `garcon_js`, and add one with recorded cases when
  it is missing.

## Time and identity

- The clock is injected: a `Clock` passed to whatever calls `Date.now()` or
  `new Date()`, so tests control it. `toISOString()` has exactly three
  fractional digits and a `Z`.
- `crypto.randomUUID()` is a lowercase version 4 UUID. Identifier generators
  are injected like the clock.

## Concurrency (ADR-017)

- Logic runs on one single-threaded runtime. Share state with `Rc`, `Cell`,
  and `RefCell`, not `Arc<Mutex<_>>`. Never hold a `RefCell` borrow across an
  `.await`; the workspace denies `clippy::await_holding_refcell_ref`.
- [EVENT-LOOP.md](EVENT-LOOP.md) says what may run on that thread and which
  off-loop primitive owns the rest. Before the workspace lease is released,
  every SQLite writer, read-only worker and checkpoint connection is
  physically closed and joined; on Windows the same join precedes any rename
  or removal of a chat or session directory, which fails while a handle in it
  is open. On Windows the server threads also hold `HighResolutionTimerGuard`,
  the 1 ms timer period.
- Keep an operation synchronous where its contract requires it to run without
  yielding. Do not split a section that must run to completion for
  correctness, or remove a deliberate yield used for fairness or bounded work
  (`EventLoopSteps`) merely because the awaited work is ready.
- An inline poll (`now_or_never`, `poll_once`, `spawn_started`, or its tracked
  variant) preserves the original's first `await`, including inside an
  awaited future, where a caller or client depends on it under
  [ADR-033](DECISIONS.md#adr-033-match-contract-order-not-scheduler-order).
  Match client-dependent per-chat order, payloads, statuses and required
  delivery, without loss or changes to data. If a ready Rust operand would
  cross a required boundary in the caller's poll, keep it with `microtask_hop`
  or an equivalent explicit boundary. Check the call chain before removing
  an existing hop. Elsewhere prefer the simplest correct form; do not add
  hops to reproduce independent interleavings.
  After a primary `rows` or `run-ended` notification the Noise receive drive
  gives runnable fanout one `yield_to_event_loop` before the next message.
  Do not add per-site hops for that ordering; other traffic keeps its hop.
- A contract that the original expresses as an interface with async methods
  and that is used through a reference to the interface is a trait with
  `#[async_trait(?Send)]`, held as `Rc<dyn Trait>`.
- An abort that can surface its caller's reason uses
  `garcon_interface::abort_signal::AbortSignal` (also re-exported by
  `garcon-base`). `signal.throw_if_aborted()` returns that reason; a
  `CancellationToken` alone carries no reason. Do not put a reason on the
  wire where the original transports only cancellation.
- `KeyedPromiseLock` is `garcon_base::KeyedLock`: first in, first out among
  waiters per key. Rust need not make concurrent requests reach the lock
  in the same order as Bun.
- Listener sets are called synchronously in registration order, and a
  listener that fails is handled as the original handles it.
- `Promise.all` starts its operations in argument order and reports the first
  rejection; `Promise.allSettled` collects every outcome; `Promise.race`
  becomes a `select!` biased in argument order.
- A Bun `Worker` becomes a thread with channels, with message order kept.
  Blocking or transcript-sized work never runs on the core thread.
- Child processes use `tokio::process` with the original's arguments,
  environment, working directory, process group, and termination sequence
  (signal, grace period, kill).
- Timers use `tokio::time`, so tests run with paused time.
- Rust has no process-wide unhandled-rejection event. A task that nothing
  awaits reports its terminal error to
  `garcon_base::unhandled_rejection_policy`; dropping its `JoinHandle`
  reports nothing and never turns a failure into process termination. A task
  whose owner awaits the result propagates as usual and is not reported twice.
- A write that must outlive its request (the original keeps running after
  the client disconnects) is spawned on a `TaskTracker` owned by its service,
  never with a bare `spawn_local`. The service exposes `drain`, and the
  controller's shared teardown closes admission and drains the service.
  A bounded shutdown phase may cancel queued lock waits; work that owns
  persistence must settle before the workspace lease is released, even if
  the phase times out. The same applies to writes from timer and cron callbacks.
- A listener registration returns `garcon_base::Subscription`, and whoever
  registers holds it until teardown. Binding it to `_` or to an `_off` name
  that is never run leaks the listener and whatever it captures.

## Files and SQLite

- Formats on disk are contract: both implementations read each other's files.
  Keep file names, modes (0600 files, 0700 directories), the temporary-name
  and rename sequence of atomic writes, and the JSON layout.
- The current workspace version is 10 (`workspace/workspace-version.json`,
  `{"version": 10}`), the only one the native server opens (ADR-014). A seeded
  test workspace carries that file and `workspace/api-provider-assignments.json`;
  without them the original runs its migration ladder over the seeds or fails
  to start.
- SQLite schema text, `user_version`, statement text and stored formats are
  contract and stay exact, as both implementations read each other's files.
  A cold open keeps the pragma order `busy_timeout`, `journal_mode`,
  `synchronous`, `foreign_keys`. Connection residency and the pragmas of an
  installed writer follow
  [ADR-035](DECISIONS.md#adr-035-bounded-synchronous-controller-storage) and
  [EVENT-LOOP.md](EVENT-LOOP.md): the managed per-chat ledger
  (`TranscriptLedgerStore::new_managed`) keeps warm `WAL`/`NORMAL` commits and
  bounded reads on the loop with `busy_timeout = 0` and
  `wal_autocheckpoint = 0`, and runs its cold open, close, background
  `PASSIVE` checkpoints and handoff `FULL` checkpoint off the loop.
  `tickets.sqlite`, pull-request reviews, `garcon-search` and
  `ShellNativeStore` run on off-loop workers.
- Node's `path.resolve`, `join`, `normalize`, and `relative` normalize `.` and
  `..` lexically; `std::path` does not. Use `garcon_js::path`, which mirrors
  the POSIX functions.

## Output

- Lines that tests or tools parse are contract: `Started at <url>` and
  the executor's JSON frames (`executor-listening`,
  `executor-connected`, and the rest). Other log lines keep their level and
  message where that costs nothing.

## Tests

- Recorded unit cases must match N of N (ADR-020). Regenerate recordings from
  the reference; never hand-edit a case or write a recorded result into code.
- Preserve tests that pin observable behavior. Give equivalent Rust tests
  the same names in snake case. Do not reproduce mocks of the reference's
  implementation details. Never weaken or delete a test to make it pass.
- A replay dispatcher is a thin adapter. It converts the recorded arguments
  to native parameter types, calls the implementation, and converts its
  value or error to the recorded form. It builds a result or an error only
  from what the implementation returned: it never validates on its own,
  never copies a recorded argument into the result, and never treats one
  function name specially to make a case match. A dispatcher that does can
  hide a regression.
- The replay compares a result as it would cross the JSON boundary, because
  that is the only way the result leaves the process: a property the original
  returns as `undefined` matches an absent property, `undefined` inside an
  array matches `null`, and `-0` matches an integer zero. A dispatcher does not
  rebuild such values from the recorded arguments to make a case match.
- For new or changed behavior, plant a bug and confirm the test or replay
  fails on the expected field. Rebuild after restoring the source and confirm
  the same check passes; a reused artifact is not evidence of either result.
- A replay dispatcher reads a recorded argument as the JSON it round-trips to:
  a property that is `undefined` is absent, and `undefined` in an array is
  `null`. A function that takes a JavaScript number gets the exact recorded
  number, negative zero, NaN, and the infinities included. A function that
  takes a JSON value gets negative zero as `-0.0`. Every recorded case can be
  delivered, so N of N has no exceptions: the recorder generates NaN and
  infinity traps only for an argument that is itself a number, and with
  `--guard` it keeps a trap variant of a typed argument only when the
  original's own parser for that type accepts it. A dispatcher never skips a
  case.
- A result with a wildcard is opted into by number:
  `replay_with_expected_wildcards(dir, count, dispatch)`, with a comment
  naming each one. Plain `replay` fails on any wildcard, so a nondeterministic
  recording cannot pass unnoticed. Prefer removing the randomness from the
  input.
- Register provider integrations in the worker roster, preserving the
  reference order. Run the provider's SACS and scripted-model suites.
  When comparing worker behavior, hold the controller fixed and run each
  worker in both dial directions on the same machine. Local is not evidence
  for a standalone worker. Keep credential-backed live tests out of parity runs.
- Only a test that a lane runs is named `*.test.ts` or `*.spec.ts`. A fixture
  suite, a recorder input, or an oracle script under `crates/` or `parity/` gets another
  suffix: `scripts/__tests__/test-inventory.test.js` fails the server lane
  on any test-named file that no lane discovers, and it is part of the gate.

- Layout of new tests: unit tests that reach private items live in `src/`
  (an inline `tests` module or `src/<module>/tests.rs`), never reached through
  a `#[path]` into `tests/`. Integration tests go into at most two binaries per
  crate, `tests/<suite>/main.rs` with one module per subject, because each
  `tests/*.rs` file links the whole crate graph again. Assets that are not
  Rust live under `tests/cases`, `tests/inputs`, `tests/oracles` or
  `tests/fixtures`, and `tests/unit-coverage.md` is the crate's only coverage
  table. Consolidate existing files crate by crate and update workflows,
  rerun commands, and coverage citations in the same change. Filter by the
  module prefix after `--` to preserve a former target's test selection;
  selecting the consolidated binary alone runs its other modules too.
- A disposition row states what is true, and `parity/src/unit-coverage.ts`
  checks it. `tests`, `recording` and `suite` mean every original title is
  covered and every cited Rust test, case directory and suite file exists.
  A row that still names an open title is `partial`. A title that cannot be
  covered is exempted one clause at a time, in exactly this form, and only for
  one of four reasons:
  ``Not applicable: KIND `TITLE` [reason: EVIDENCE]`` with KIND
  `injection-only` (the original test injects a failure no production path
  produces; the evidence is the probe of both stacks), `no production caller`
  (the original unit has no caller on a reachable path; the evidence names the
  search and the boundary that replaced it), or `unit stays JavaScript` (a
  shipped JavaScript asset; the evidence is the asset path and the
  test that still covers it), or
  `input not representable` (the Rust type or signature excludes the input;
  the evidence names that type and the test at the entry point where the
  untyped value arrives, if there is one).
  A title reachable in production is never exempted: cover it or document
  the reviewed difference.

## Build

- Use the Rust toolchain pinned in `rust-toolchain.toml`.
- From the repository root, run `cargo fmt -p <crate>`, then `cargo clippy -p <crate> --all-targets --
  -D warnings`, then `cargo test -p <crate>`.
- The reference runtime of the original is the Bun that CI and the release
  build pin, 1.4.3 (ADR-026). Record, replay, and run oracles with that Bun,
  not with a newer one on the machine: the original itself behaves differently
  on a newer Bun in places (a project path ending in a backslash; twelve
  `bun:sqlite` behaviors in `research/sqlite.md`).
- Inherit versions from `[workspace.dependencies]` where available. Declare
  crate-specific dependencies in the owning crate's manifest.
- For reference tests that use the checkout itself as a project, scope
  `GARCON_PROJECT_BASE_DIR` to the repository root in the test command.
- From the repository root, run `cargo test -p garcon-server --test workspace_structure`
  for manifest changes, and run the tests of affected dependents for shared
  code changes.

## Corrections

- Pi RPC formats an actual broken stdin pipe as `EPIPE: broken pipe, write`.
  A successful write followed by the child's exit still reports the exit code;
  the original's failed-start fixture can produce either outcome.
- Shell native SQLite records keep the field order written by the original
  provider, not the normalized chat message order. A process result writes
  `cwd` before `capture`; fallback and reconciliation write `capture` first.
  Keep this distinction in the store serializer, not the wire type.
- 2026-11-27, number formatting. A hand-written shortest-digits routine
  picked the wrong digit when two shortest forms tie (the original prints
  `1695883772318900.2` for the bits `0x43181996d75152d1`; the routine printed
  `...900.3`). A JavaScript number is formatted with the `ryu-js` crate and
  written as a raw JSON token (`serde_json` feature `raw_value`). Do not write
  a number-formatting algorithm, and take recorded samples from the original
  as the test.
- 2026-11-27, cargo features. `serde_json` features are set once, in
  `[workspace.dependencies]`, and never in a crate: cargo unifies features
  across the workspace, so one crate's feature changes how every crate parses
  and prints. The set is `preserve_order`, `raw_value`, `float_roundtrip`,
  and `unbounded_depth`. Without `float_roundtrip`, `serde_json` parses
  27.7% of random decimal literals one unit in the last place away from
  `JSON.parse`. Only the shared parser disables serde's recursion limit,
  after validating its own bound. `arbitrary_precision` is never enabled.
