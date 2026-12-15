# Rust Engineering Rules

Read these with the [workspace guide](README.md) and the relevant product
contract before changing Rust code. Rust is the behavioral authority.
Implement features and fixes in `crates/`, with
`contract/` and `web/` changes for shared DTOs and UI. References to
original behavior below describe existing boundaries, not a requirement
to maintain a second implementation or to keep unobservable JS quirks.

## Compatibility

- Preserve observable behavior in refactors, including validation order:
  when input is invalid in two ways, the first error is part of the contract.
  Request bodies are the exception (see [JSON](#json)).
- Review intentional behavior changes explicitly. Update the contract and
  native tests together.

## Crates

- Follow the [crate boundaries](MAP.md#crates). Keep shared dependency edges
  one-way: from link and interface toward base, contract and JS helpers, not
  from those foundations back into a server role.
- Keep the executable entry points thin. Controller policy, executor host
  operations and provider-specific behavior have separate owners. Route
  Local and remote execution through the same capability interfaces.
- Expose only modules and types needed across crate boundaries. The workspace
  denies `unreachable_pub`. Check dependency graph changes with the workspace
  structure tests.
- Keep `garcon-base` together: shared primitives and common errors do not
  form independent product roles, and splitting them would add crate edges
  for the same consumers. Keep `garcon-contract` flat: shared wire vocabulary
  has one owner, and moving files behind re-exports adds indirection without
  improving the dependency graph.

## Errors

- Return recoverable failures as `Err`. Preserve the contract fields of
  `DomainError` and `AgentCallError` (code, message, status, retryable, kind).
- Error codes and published error text are contract. Preserve them exactly
  unless the behavior change is intentional.
- No `unwrap`, `expect`, or `panic!` for recoverable failures. A genuinely
  impossible state is counted in `PANIC_SITES`; where a reason is wanted, it
  goes in the `expect("...")` message.
- No `todo!` or `unimplemented!` on production paths.
- Silence a lint with `#[expect(lint, reason = "...")]`, not `#[allow]`.
- No `unsafe` without a `// SAFETY:` comment, and only where no safe API
  exists.
- `hasNodeErrorCode` and `diagnosticErrorCode` read `.code` and `.name` off
  any thrown value; `garcon_interface::diagnostics` can only see what it is
  told about. A new error type that carries a code or its own JavaScript
  class name implements `garcon_base::errors::DiagnosticError` and reaches
  those functions as `ErrorInput::Diagnostic(&error)` before it is erased to
  `dyn Error`; a type that is routinely erased first gets a downcast in its
  crate's resolver (`base_error_metadata` in `garcon_base::errors`,
  `interface_error_metadata` in `garcon_interface::diagnostics`) and a test
  through the erased path. Test with the concrete error a
  real failing call produces (`std::io::Error` from the file system), never
  only with a stand-in built for the test.
- A subclass in the original is a struct of its own in the port, so
  `downcast_ref::<Base>()` does not see it. Wherever the original tests
  `instanceof` a base class (`DomainError`, `AgentCallError`), use the
  helper that accepts every subclass (`garcon_interface::domain_error::as_domain_error`,
  `garcon_interface::errors::executor_disconnect::as_agent_call_error`), and test the
  site with each subclass through the erased path.
- The erased error type stays `Box<dyn Error>`; do not add a global error
  registry or diagnostic trait object. `garcon_base::errors` recognizes OS
  errors through erasure.
  Higher-level crates downcast their own diagnostic error types before
  populating a public `errorCode`, with a test of the erased path.
- Lone surrogates (standing decision). JSON is decoded in one of two ways.
  Text that a client writes for Garcon to store or run is read with
  `garcon_js::json::parse_well_formed`: every HTTP request body (browser,
  controller CLI listener, executor CLI gateway) through
  `garcon_base::http_body::parse_request_json`, the CLI's own JSON
  arguments, Garcon command markup, and each line of a direct-session JSONL
  file. A lone surrogate escape anywhere in it refuses the whole text, and
  a direct-session line holding one fails as malformed. A request body gets
  400 `VALIDATION_FAILED` "Request body is not well-formed Unicode." on
  every route, and the gateway refuses it with the same reply before
  forwarding. Everything else (provider streams and replies, native
  histories, executor link frames, WebSocket client messages, other
  files) is read with `from_str` and `from_slice`, which replace a lone
  surrogate escape with U+FFFD; nothing downstream learns that a
  replacement happened, except that a stored scheduled prompt whose text
  held a lone surrogate escape or invalid UTF-8 loads disabled, so a stored
  command never runs altered.
  Never carry the original token past the boundary, never make a validator
  reject a genuine U+FFFD, and never add a lossless string type to carry
  surrogates. Functions that work on UTF-16 code units are tested on those
  units. `garcon_js::utf16`
  slicing drops the half of a surrogate pair that a boundary splits, so the
  result keeps whole characters and is never longer than the JavaScript
  result. Where the original's lone half reached output through a JSON
  boundary (a truncated title, preview, or seed), the caller writes U+FFFD
  in its place, as that boundary would.
- Object key order (standing decision). JSON that Garcon writes lists
  array-index keys first, in numeric order, as JavaScript does: `Opaque`,
  `garcon_js::json::parse`, and `stringify` keep that order, and recorded
  Bun expectations pin it as an independent check.
- Prototype lookups (standing compatibility decision). Where the
  original indexes a plain object with an untrusted key and so returns an
  inherited member (`table["__proto__"]`, `"constructor"`, `"toString"`),
  or assigns through such a key and changes a prototype instead of adding an
  entry, Rust looks up and stores own keys only. Record the native result
  directly. Rust never emulates a prototype.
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
- An HTTP request body is a derived `Deserialize` type built from validated
  newtypes (such as `NonEmptyTrimmedString`, `SafeId` and
  `garcon_js::OptionalNullable`), read through the one reader,
  `read_json_request` in `garcon-http/src/json_route.rs`. It reads
  well-formed JSON only, keeps the last of duplicate keys, ignores unknown
  fields unless the type denies them, and reads every value through an
  entry point that names the one JSON kind it accepts: a struct or map an
  object, a sequence or tuple an array, an integer or float a number, a
  string or character a string, a boolean a boolean, a unit null, a unit
  enum variant only its name string (any object form is refused), and a
  variant with data a one-key object, though no request type has one
  today. Raw JSON in a request is a `RequestJson`, never a
  `serde_json::Value`. A type that needs a self-describing value
  (`serde_json::Value`, an internally tagged or untagged enum, a flattened
  field) reaches `deserialize_any`, which the reader treats as a server
  defect: the request answers 500 and the log names the request type and
  field path. The reader meets such a value only when a body reaches it: an
  optional field that is absent or null, or a flattened field the body
  leaves out, never visits `deserialize_any`, so a happy-path pass is not a
  schema check. An adjacently
  tagged enum is read directly when its tag comes first and answers 500
  when its content does, so a request type does not use one; express a
  tagged request as a struct with an explicit kind field and a `TryFrom`. `crates/garcon-contract/src/strict_json/tests.rs`
  pins the kinds each entry point accepts. A refused body answers 400 with
  the route family's error code, a named constant in its contract module. The status and the code are the
  contract; the message names the field path (declared field names and
  array indexes, never a map key) and the expected type, but its wording and
  which of several errors is reported first are not. A message never
  contains a value from the request, so a validator's own error does not
  quote what it refused. A rule spanning fields is a `TryFrom` or
  `deserialize_with` on the type.
- Other untrusted input that may hold older shapes (files on disk, provider
  wire formats) is read from `&serde_json::Value` and validated as the
  original does, in the same order.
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
- Read JSON text that comes from outside (files, sockets, child processes)
  with `garcon_js::json::from_str` and `from_slice`, not `serde_json`'s. They
  replace a lone surrogate escape, which a JavaScript string can hold and a
  Rust `String` cannot, with U+FFFD instead of failing the whole document.
  Request bodies are the exception: see the [boundary rules](#errors).
- A number beyond the double range (such as `1e400`) is a parse error.
  Assert the native boundary error in the case itself.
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
  prompt). Readers use canonical message shapes at the remote and storage
  boundaries (`crates/garcon-remote-client/src/remote_client/remote_agent_integration.rs`,
  `crates/garcon-ledger/src/codec.rs`) and in the web projection, so the
  former converter's field order does not define the contract. Record the
  native serialization order in converter tests. Do not add an order switch
  to the contract type.
- A provider converter applies the contract's coercion for untrusted array
  fields (`as_optional_changes`, `as_allowed_prompts`), not a normalization
  of its own. Early typed validation is canonical under ADR-036.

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
  `garcon_base::detached_failures`; dropping its `JoinHandle`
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

- Formats on disk are contract.
  Keep file names, modes (0600 files, 0700 directories), the temporary-name
  and rename sequence of atomic writes, and the JSON layout.
- The current workspace version is 10 (`workspace/workspace-version.json`,
  `{"version": 10}`), the only one the native server opens (ADR-014). A seeded
  test workspace carries that file and `workspace/api-provider-assignments.json`.
- SQLite schema text, `user_version`, statement text and stored formats are
  covered by native storage tests. Change the durable contract deliberately.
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

- Use `cargo test` for native unit and `garcon-cases` table tests. Edit
  `cases.jsonl` with independent expected values, outcomes, and deterministic
  field order. Store corpora over 1,000,000 bytes as `cases.jsonl.gz`.
  Use `gzip -d cases.jsonl.gz` to edit and `gzip -n -9 cases.jsonl` to
  recompress. Keep one file per directory and update the decoded byte
  witness in `scripts/__tests__/compressed-cases.test.ts` after intentional
  edits. The runner rejects an empty corpus, duplicate
  IDs, and unhandled cases. Never write an expected result into a dispatcher.
- Preserve tests that pin observable behavior. Do not reproduce mocks of the
  reference's implementation details or weaken a test to make it pass.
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
  takes a JSON value gets negative zero as `-0.0`. NaN and infinity traps
  belong only in arguments that can receive those values. A dispatcher never
  skips a case.
- A result with a wildcard is opted into by number:
  `replay_with_expected_wildcards(dir, count, dispatch)`, and the pull
  request that adds one names it. Plain `replay` fails on any wildcard, so a nondeterministic
  recording cannot pass unnoticed. Prefer removing the randomness from the
  input.
- Run `bun run parity:replay:native` for affected public HTTP, WebSocket and
  disk scenarios. Use native integration tests for behavior across roles,
  including live ADR-033 order checks and both remote dial directions where
  applicable. Local is not evidence for a standalone worker.
- Register provider integrations in the worker roster and run the provider's
  SACS and scripted-model suites where available. Credential-backed live
  tests are a separate tier.
- Only a test that a lane runs is named `*.test.ts` or `*.spec.ts`. A fixture
  suite, a recorder input, or an oracle script under `crates/` or `parity/` gets another
  suffix: `scripts/__tests__/test-inventory.test.js` fails the server lane
  on any test-named file that no lane discovers, and it is part of the gate.

- Layout of new tests: unit tests that reach private items live in `src/`
  (an inline `tests` module of at most 400 lines, otherwise
  `src/<module>/tests.rs` with its submodules in `src/<module>/tests/`), never
  reached through a `#[path]` into `tests/`. The one exception is a crate's
  property-test module, which stays a crate-level module named by subject (see
  the next item). Integration tests go into at most two binaries per
  crate, `tests/<suite>/main.rs` with one module per subject, because each
  `tests/*.rs` file links the whole crate graph again. Assets that are not
  Rust live under `tests/cases`, `tests/inputs`, `tests/oracles` or
  `tests/fixtures`. `workspace_structure` enforces the limit; only `garcon-cli`
  (`http_policy` replaces the libtest harness) keeps a third binary. A test that
  needs a process of its own reruns its binary with its full module path after
  `--exact` and requires exactly one passing test
  (`garcon_cases::child_test::assert_one_passing_test`). When a module moves,
  update those selectors, workflow filters, rerun commands, and coverage
  citations in the same change.
- Property tests (`proptest`) live in `src/` in a module whose name ends in
  `properties`. The gating workflows set `PROPTEST_RNG_SEED`, so a pull
  request fails only on a property its change breaks, and the failure
  reproduces locally with the same variable. Local runs draw fresh seeds. The
  nightly Rust Property Exploration workflow reruns every `properties` module
  with fresh seeds, fails when a crate that depends on `proptest` has no such
  module, and uploads the `proptest-regressions` files of a failure; commit
  such a file in the crate together with the fix, so that every later run
  replays the counterexample first.
- A collaborator injected through an Options struct with a production default
  is the sanctioned replacement for a `cfg(test)` hook: tests set the field,
  and the shipped binary uses the default. Such a field must have a production
  meaning, a default the binary really uses, such as the system clock or the
  standard shutdown timeout, and leaving it unset must not change behavior.
  `TEST_SEAMS` in `workspace_structure` counts only code compiled differently
  for tests (`cfg(test)`, `cfg(not(test))` and the `test-support` feature), so
  moving a hook into such a field lowers the count without removing the hook.

## Build

- Use the Rust toolchain pinned in `rust-toolchain.toml`.
- From the repository root, run `cargo fmt -p <crate>`, then `cargo clippy -p <crate> --all-targets --
  -D warnings`, then `cargo test -p <crate>`.
- Use Bun for test tooling, native scenario replay, and external client or
  wire peers. Keep pure compatibility assertions in Rust rather than
  depending on a particular Bun release at test runtime.
- Inherit versions from `[workspace.dependencies]` where available. Declare
  crate-specific dependencies in the owning crate's manifest.
- For reference tests that use the checkout itself as a project, scope
  `GARCON_PROJECT_BASE_DIR` to the repository root in the test command.
- From the repository root, run `cargo test -p garcon-composition-tests --test composition workspace_structure`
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
