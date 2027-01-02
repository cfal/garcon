# Garcon Transcript Ledger V5: Core-Owned Append-Only Authority

Browser run, queue and steer requests save missing `addPreambleIds` under the
selection lock before dispatch. A refusal leaves the selection in place.
Only queue creation writes `Preambles updated`. The next input that consumes
the boundary records `Preambles applied`, including a browser steer.
Failed prefixed steers restore a pending boundary at a new revision.
Submitted steers count as delivered. Reload and fork accept missing native
steer occurrences. Reload retains unmatched receipts for later imports.

Legacy adoption amendment (2026-12-09): genesis adoption no longer imports
history. A registered chat without a ledger is seeded with its registry session
fact and one `history-not-imported` notice, or with nothing when it records no
session; explicit Reload imports its native history. A chat whose registry still
holds carryover segments or a migration quarantine is refused with a typed
transcript-unavailable error (history error code `CARRYOVER_NOT_IMPORTED`) that
names Garcon 0.4.2, the last release that imports it, and its segment files are
left untouched; an ownership transfer keeps those registry references, so
nothing erases the pointer to them. The `legacyHistoryImport` facet, the frozen
carryover segment store and its collector are removed. Section 11.1 is authoritative; older
references to the legacy facet, frozen-prefix loading, and adoption source
failures elsewhere in this document describe the removed design.

Chat-list activity amendment: list entries and chat snapshots carry nullable
`activityStatus` (`working`, `complete`, `error`, or `pending-user-action`). This
is presentation only and never an execution-admission predicate. Working uses
the existing processing projection. Pending action requires both processing
and an actionable control in the controller's ephemeral transient feed; settled,
retired, replaced, and restarted controls cannot keep a yellow indicator alive.
Idle success and failure derive from the latest ledger `run-ended`; interrupted
or unfinished input has no completion indicator. New accepted input clears the
previous result at queue or direct admission, including inputs waiting in a
paused queue. A process-only outcome owner remains independent of preview
validation, so a pre-run failure is visible even while startup repair is pending.
Captured transcript-view and attempt-generation identities fence delayed failure
settlement and repair; a committed terminal for that run takes precedence over
later preparation or working-directory settlement errors. A late failure cannot
replace a successor's result. Run outcomes are excluded from persisted metadata;
startup and replacement reconstruct ledger-backed results without recovering
failed execution attempts. Claimed permission controls become non-actionable
immediately and return only after definite non-dispatch while their original
view, run, and occurrence remain valid. List hydration merges per-chat activity
events received during that request instead of retrying the whole list; deletions
during the request also fence stale list entries.
Startup and replacement repair use one lazy read-only ledger-activity TaskWorker
to inspect ledger kinds, provider message discriminators and terminal outcomes.
SQLite JSON inspection, including a single large provider payload, stays off the
controller loop; only the captured database path, view and high watermark cross
to the Worker, and only the small outcome returns. The Worker uses a read
transaction and a newest-first cursor. The store rechecks its captured lifetime
and view before returning; metadata publication additionally fences the captured
entry. Closing the ledger retires the Worker. Compiled builds embed its entrypoint.
Closing or deleting one chat aborts its pending activity work and advances the
existing chat-generation fence, so a late read cannot reopen deleted storage.
Genuine SQLite or malformed-row failures retain the ledger's read/write failure
fence while that captured view remains current; cancellation, capacity failures
and retired operations do not fence healthy storage.
Ordinary list reads remain memory-only. Typed `chat-activity-updated` broadcasts
use the existing per-chat task queue after committed transcript fanout; processing
and actionable-control transitions update background chats without publishing an
extra status event for every streamed content batch. This controller/browser
contract preserves native-history authority. The executor protocol revision
also changes because CLI list and snapshot replies cross its existing gateway.

Ledger-only Clear amendment: the confirmed, controller-owned `/clear` action is
an additional explicit view-replacement path. Earlier Reload-only statements
remain applicable to native-history replacement, not this ledger-only action.
Admission is limited to literal-execution agents (currently Shell); other or
unknown execution policies reject the app command without provider dispatch.
Clear requires exclusive transcript ownership and no queued user/control input.
The request pins the confirmed view and high watermark; both are checked again
immediately before cutover. Core closes the old producer, flushes consumed
preamble-boundary state, and stages only the current session (or an empty view
when no session exists), with `content_start_ordinal = 1`. The existing atomic
promotion and replacement fanout invalidate paging, caches, previews and search.
Failures before promotion retain the old view and reopen its producer.
Persisted list previews are qualified by transcript view and withheld until
paced startup repair validates them. Replacement invalidates previews
synchronously; ordinary list reads remain memory-only.
Repair yields between bounded per-chat reads and visits the complete startup
inventory unless shutdown cancels it. An empty preview stores no first-message
text; display fallbacks are not persisted as transcript content, so the first
post-Clear input becomes the new preview and derived title. Cold reconstruction
uses assistant-only history for the last preview, never the first user prompt.
Repair completion publishes one workspace-wide list invalidation so clients
that loaded before validation refresh their previews.
Persisted empty-first-message previews are reconstructed from bounded ledger
candidates even when their view matches, covering the first-input crash gap.
Live appends validate cold cached previews through the same bounded repair before
using the appended suffix. Unavailable previews remain hidden and eligible for
repair rather than certifying a later input as the first message.
Clear rechecks pending user/control input under the execution-control lock
around the final watermark check and synchronous promotion.
The chat must exist and have no durable pending ownership decision before
adoption or reservation under the chat mutation lock. Evidence collection reads
bounded pages of the current binding only, retaining receipts rather than prompt
or output rows. Failures after promotion, including producer reopening and
reservation release, report an unknown outcome rather than a definite rejection.
The client validates the returned chat and replacement view. An uncertain reply
disarms confirmation and preserves the draft, then checks the current view and
recovers an observed replacement without resubmitting or retargeting Clear.

Clear never mutates native history, session identity, cwd, settings or provider
context. It removes the frozen prefix and all visible ledger rows. Inherited
context not yet sent to an agent is therefore lost; already-established native
context remains intact. Reload can reconstruct native history but is not an
undo of Garcon-only rows. Previously published shares and exports are unchanged.
The replacement session's controller-owned `providerMeta.garconPreambleHistory`
retains validated ordered preamble sanitation receipts, boundary identities,
immutable title references and native-occurrence requirements, without source
text or preamble bodies. Evidence collection reads these alongside later input
pairs across the current binding. Subsequent session facts do not copy the array;
the retained session row remains in the binding until replacement. Repeated Clear
consolidates evidence once; native Reload reconstructs ordinary pairs and drops
the retained field, preventing double-counting.

Assistant progress amendment: a provider-neutral `assistant-progress`
provider row (`AssistantProgressMessage`, wire fields `timestamp` and
Markdown `content`) holds a note the assistant wrote to the user during a
turn and that the provider returned in condensed form. The Claude
integration classifies a thinking block as one when, on the same stream
frame or native row, the thinking display is `updates`, the request ID
starts with `req_`, the model name starts with `claude-`, and the
signature and text are nonblank. One function serves both paths, and
both use the same row identity, so Reload, import and forks reproduce
the live rows. Every other thinking block stays a thinking row: routed
providers are unchanged, and so are Amazon Bedrock and gateways that drop
the request ID. A gateway that rewrites requests to ask for thinking
summaries can make those summaries appear as progress updates. The row
is conversation. It has the `conversation` transcript category, which
`read_chat` returns by default and export cannot exclude; search indexes
it and preview selects it like assistant text; it counts as a
combined-history anchor; and the frozen projection, carried context and
handoff artifacts carry it as an `<assistant-progress>` element ranked
directly below assistant text. Shares and exports render it as the
assistant's words under its own label and tag. Because it is condensed,
it is never a source of Garcon commands, scripts, signals or questions,
never a turn's final answer and never a child's result, and notification
excerpts do not quote it. A Claude turn whose only response since the
last result was progress updates completes normally instead of failing
as completed without a response, and its empty result string is no final
response. Every other turn keeps an empty result string as a final
response with empty text, as before. The executor protocol revision also
changes because rendered messages cross the link.

Status: revision 42 integrated design. Supersedes
`AGENT_OWNED_TRANSCRIPT_PROJECTION_DESIGN.md`
(V4, SHA-256 `12e6efbcbd30419c0b4580d8159f60e2b1948d8dd790857a070dee5b3f6873cf`),
which remains untouched as the historical record of the reconciliation-based
architecture and its implementation through commit `f029424c`.

Revision 42 distinguishes raw history from combined anchor paging. Raw history
keeps its one-query raw-row budget. Combined history completes one anchor demand
in one HTTP response, including full public non-anchor payloads, with no raw-row
or payload-byte response cutoff. Its SQLite scan uses bounded synchronous batches
and named event-loop steps; fixed watermarks and ownership are revalidated across
yields. The browser targets 100 anchors (API maximum 200) and measured coverage
owns further demands. This removes avoidable round trips, not a demonstrated
persistent-underfill defect. Anchor-only/lazy-payload responses remain deferred.

Revision 41 lets remote producer bindings survive an executor disconnect
and bounds whole-history work. The worker's process-level producer relay
numbers each binding's events, retains them until the controller acknowledges
receiving them, and replays the unacknowledged suffix when a replacement
session resumes the binding within a three-hour reconnect grace, matching VS
Code Remote. A controller resumes every binding it still holds while
installing a session, so bindings a newer session has not resumed expire
within five minutes of its start, as VS Code shortens its grace once another
client connects. The relay offers events to the session only as fast as its
bounded queue drains, so a replay of any size, or output behind a slow link,
streams through one session. Its 32 MiB per-executor retention budget drops
the oldest row batches first and never session, permission, or run facts; the
controller detects the skipped numbers and records one notice on the active
run. During the grace the executor is
`reconnecting`: runs stay active in that processing phase, pending permissions
remain answerable once the executor is ready again, and Stop is delivered after
resume. A start, resume, or compaction whose reply is lost with its session
leaves its run active; the resumed binding reports whether the worker is
executing it, so Stop can reach it, or never received it, so it is sent again
once. A turn still in setup when the link drops holds for the replacement
session instead of failing.
After the grace, after a worker restart, or for a binding the worker no
longer holds, the revision 40 loss path below applies unchanged. Staging,
seeding, copying, and deleting whole views now run in bounded transactions
separated by event-loop turns; a view becomes current only in one promoting
transaction, so readers still observe atomic replacement. Manual Reload
reports its phase and row count while it runs and can be cancelled while it
reads native history.

Revision 40 makes the complete provider integration an executor boundary.
Core retains synchronous ledger acceptance and durable-before-visible ordering.
Provider emission captures an instance-scoped producer binding, not a callback
to a remote ledger. Core installs that binding's route to the exact producer
lease before registering it with the integration; no event resolves the current
sink by chat ID. Closing the original lease rejects late/replayed events even
before worker cleanup. Run completion does not close its binding.
Closing a binding cancels admission and best-effort aborts its active native
operation, including a session established after closure. A pending start
rejects with `STALE_RESOURCE`; completed operations are never aborted.

Local dispatch may reach the sink synchronously. Remote emission snapshots and
hands normalized events to bounded, ordered socket delivery; its return does
not promise ledger acceptance. Connection loss terminates the session without
replay or automatic mutation retry. A surviving worker keeps its integrations
and native turns alive, detaches old producer bindings, drops their later output,
and denies their pending permissions. New work for the same chat on that
integration is rejected until the detached turn ends. Either side may establish
a fresh session without a coordinated restart. A surviving controller reports
lost worker execution with a manual Reload warning and releases the
affected ownership; controller startup still synthesizes no run endings and
starts execution state empty. Residual native work and missing final rows are
accepted losses. The existing transcript-may-have-changed warning remains
advisory, and native-history Reload remains exclusively manual. Neither a
disconnect nor restart initiates native import or transcript replacement.
Earlier statements about
unbuffered synchronous publication and object-only capabilities describe the
controller ledger boundary, not executor-link delivery.

Permission occurrences carry scoped response references. Native closures stay
on the executor and each response is single-flight. Confirmed success
permits a resolved row; definite non-dispatch may release a claim; uncertainty
or an expired resource retires actionability without recording success. Targets
are captured asynchronously against an expected Garcon run. Controller ownership
is rechecked before delivery; worker native-target checks remain immediately
before native writes. Authorization already sent cannot be synchronously revoked.
Goal behavior is removed from the product, including goal commands, automatic
continuation, and goal-run handoff. Execution handles remain scoped to one
operation. Ordinary steering, interruption, compaction, cross-provider handoff,
and existing transcript rows are unchanged.
Project-path preparations are compensation, not distributed transactions:
expiry never rolls back potentially authoritative artifacts after a lost reply.

Revision 39 keeps a bounded in-memory transcript window for recently inactive
chat surfaces when combined tool use is enabled. A warm return restores the
loaded interval and reading target without fetching that history again. At
most four inactive windows share limits of 8,000 messages and 24 MiB of
estimated payload; an oversized or evicted window falls back to the existing
bounded recent cache. Parked windows receive committed background and replay
updates, while view replacement, stale continuity, deletion, and browser
reload invalidate them. Cold combined feeds may request larger logical pages
only while measured content remains underfilled; non-combined paging and
switch-time restoration keep their previous behavior. Tool grouping remains
a client-only projection: each member keeps its ledger address and order.

Revision 38 limits catalog `enabled` to automatic new-chat defaults.
Project limits also apply only to automatic selection. A manually selected
preamble works in every project. Missing IDs remain selected but are skipped.

Revision 37 reconciles Direct history with the implementation shipped in
[PR #549, commit `61ebb144a`](https://github.com/cfal/garcon/commit/61ebb144a68a64e5a446fea14b61e2aae2caf962).
All three Direct integrations persist provider-owned native JSONL sessions,
resume from that history, and expose native-session access and manual Reload.
Their legacy-import, native-fork, and native-activity facets are null. Core
still owns the sole serving ledger and supplies ledger-derived carried context
when starting a new session, not prior context on every resumed turn. Direct
Responses sessions also persist upstream response checkpoints. This revision
corrects documentation only; it introduces no runtime or storage migration.

Revision 36 adds ordered per-chat preamble selection while retaining the
workspace catalog as the body, enablement, and project-scope authority. Every
chat stores an explicit revisioned ID list in `chats.json`. New independent chats use
server-resolved defaults when the creation request omits the list, while an
explicit empty list means none. Forks and continuations copy the source's
current list at revision zero, and in-place agent switches preserve the list
and revision. Application order is the chat's saved order.

Catalog IDs are server-generated canonical lowercase UUID v4 values.
Version 4 of `preambles.json` stores optional script short names. On upgrade
from version 3, installation or restoration of a deleted script, Garcon assigns
its shipped name only if no snippet or preamble uses it. Changes to built-in
scripts preserve the stored name, including an empty choice.

`preambles.json` permanently records deleted IDs in a bounded
tombstone set, so an unavailable saved reference can never resolve to a new
definition. Active and retired IDs are disjoint, never reused, and protected by
phase-aware atomic persistence: a renamed catalog candidate remains installed
and later mutations fence when directory-sync durability is unknown.

An existing-chat selection Save is intentionally lean and registry-first. It
persists selection plus a revision-qualified `selection-change` boundary,
then appends an idempotent title-only `Preambles updated` notice. Save never
starts, steers, interrupts, or changes admitted provider work; the next
ordinary direct or queued input applies the then-current eligible selection.
Save and admission share a narrow per-chat lock. A process failure between the
registry decision and notice commit may permanently omit that update notice;
the authoritative selection and the later atomic `Preambles applied`/input
pair remain correct. Typed REST, WebSocket, and browser contracts expose only
IDs, titles, revisions, and eligibility reasons, never bodies or scopes.

Revision 35 makes automatic compaction boundaries visible as best-effort live
provider rows. Claude and Codex retain their existing conversion. OpenCode
publishes from the successfully completed summary assistant already correlated
to the owning operation; Pi publishes from a successful structured
`compaction_end`. These informational rows add no session-latest routing,
durable provider correlation, or native-history reconstruction. They survive
ordinary restart once committed to the ledger, while explicit native Reload
may omit them or lose trigger provenance. The bounded scope and provider
evidence are recorded in `docs/provider-compaction-rows-design.md`.

Revision 34 prevents native-history persistence lag from deleting the only
receipt evidence for a completed preamble turn. A provider-origin `run-ended`
after the application input and before the next ordinary non-steer input makes
one native occurrence of that receipt signature mandatory; intervening steers
remain part of the same turn. If the normalized native history has fewer
matching occurrences than completed applications, Reload fails retryably with
`HISTORY_LOAD_FAILED` before cutover and native-fidelity target creation
aborts. Evidence without provider-completion proof remains valid for the
commit-before-dispatch crash window. Identical prefixes remain intentionally
indistinguishable and are counted by receipt signature.

Revision 33 defines preamble receipt SHA-256 over the exact JavaScript UTF-16
code units of the complete prefix, serialized as unsigned 16-bit little-endian
values. Receipt creation and native sanitation use one shared helper. This
prevents UTF-8 encoding from replacing lone surrogates with U+FFFD and making
distinct same-length prefixes share a receipt; the frame and receipt shape
remain version one.

Revision 32 adds target-chat substitution to preamble bodies. At boundary
composition, core expands the shared `{{chat_id}}` token to the target chat's
16-digit ID, turns `\{{chat_id}}` into the literal token, and leaves unsupported
variables unchanged. Catalog validation renders every candidate with a fixed
16-digit sample before enforcing the combined limit. The catalog retains the
authored template, the receipt covers the exact expanded prefix, and neither
form enters the ledger. The preamble editor documents the supported token in
an accessible legend below its text composer.

Revision 31 removes the per-application identifier from the version-one
preamble frame and its private receipt. Exact `codeUnitLength` and SHA-256
remain sufficient proof of the complete prefix. Native sanitation matches
each framed message to the sole matching receipt signature and then the
earliest unused exact receipt in ledger order;
identical prefixes are intentionally indistinguishable and consume identical
evidence in that order. At that revision, missing native occurrences remained
valid crash-window evidence, while a malformed frame, an unmatched exact
prefix, more native
occurrences than matching receipts, or more than one distinct matching
receipt signature fails closed.

Revision 30 adds provider-neutral preamble applications. A durable pending
boundary on a new chat, fork, continuation, or in-place agent switch is
consumed by the first ordinary input. When enabled catalog entries match,
core commits one typed title-only application notice immediately before the
visible user input in the same SQLite transaction, keeps the rendered body
only in the transient provider prompt, and stores a private exact prefix
receipt on the input. Reload and native-fidelity fork sanitize the normalized
native history by that authoritative receipt and reconstruct the notice;
unknown or changed recognizable frames fail closed. Provider integrations
still receive one opaque prompt and require no preamble-specific contract or
implementation.

Revision 29 removes completed-attempt deduplication by emitting run from
chat-ID discovery. A later request becomes eligible after the prior delivery
settles even when both markers belong to one long-lived provider turn, as can
happen across multiple compactions. Run identity remains delivery-routing
correlation, not request identity; only the per-chat in-flight gate and the
view-scoped control-turn recursion fence suppress markers. Request storage,
delivery routing, and outcome semantics otherwise remain unchanged.

Revision 28 keeps revision 27's single visible discovery outcome while
restoring the request marker as one ledger-private hidden notice. The cleaned
assistant remainder, when present, and `{type: 'chat-id-request'}` support row
commit atomically at the marker timestamp before delivery starts. The shared
presentation boundary drops that row, and every conversational fold already
excludes notices; native import reconstructs it without redispatching. It is
therefore durable provider evidence without becoming a second visible row,
model input, queue entry, share/export entry, or public message contract. The
native-activity predicate returns exactly to revision 26: request, disclosure,
and disabled notices qualify while generic delivery failures do not; probe
scheduling remains activation-only and is unchanged.

Control delivery now captures only the emitting run, steers it once, and
falls back only after definitive non-delivery and settlement of that exact
attempt. Fallback makes one direct server-control reservation and sends the
disclosure envelope without admitting a user input. Ambiguous delivery is
terminal because it cannot authorize duplication. There is no retry,
successor retarget, route watcher, priority queue, or discovery-specific
execution notification. The visible success notice is the sole transcript
representation of accepted disclosure; the control turn's processing and
provider output retain ordinary lifecycle behavior. Unsupported steering is a
fallback trigger rather than a terminal discovery outcome.

Revision 27 collapses chat-ID discovery into one outcome notice and adds a
hidden new-turn fallback. Core still strips the exact assistant marker before
storage, but stores no request notice. Delivery first targets the active turn;
definitive steering state changes fall back to a direct turn carrying only the
disclosure envelope, using the same three-attempt run/steer alternation as
`garcon-cli resume-async --allow-steer`. Server control accepts a deliberately
wider set of definitive non-delivery outcomes because it has no committed user
row to reuse. A definitive steer rejection waits for
that captured execution attempt to settle before selecting the next route.
Neither route creates a `user-input` row
or queue entry. Acceptance of either route immediately appends one success
notice and returns; later turn failure remains ordinary provider/run history.
Disabled, unsupported, and unavailable-route outcomes each append one typed
error notice. Native import drops request markers and reconstructs an exact
hidden disclosure input as the single success notice.
The hidden turn's identity remains a recursion fence for its view: its own
markers are suppressed until conversational user input commits after its
reservation. Later markers with no active-run attribution remain suppressed
until view replacement or deletion. When no discovery delivery is pending,
markers correlated to a different run remain eligible.

Revision 26 adds provider-neutral chat-ID auto-discovery as a core
canonicalization and control-steering rule. An assistant message beginning
exactly with `<garcon-get-chat-id />` has that prefix removed before storage;
the cleaned provider row and a typed request notice commit together. When the
default-enabled remote setting is enabled, core synchronously captures the
emitting run's active steering target and starts one provider-only steer carrying
`<garcon-chat-id>{chatId}</garcon-chat-id>`. This control creates no
`user-input`, queue entry, next-turn latch, or prompt decoration. Delivery
completion appends a typed success or failure notice, and repeated requests in
one run dispatch only once. Disabled requests still remove the marker and append
a typed error notice but dispatch nothing. Native import canonicalizes request
markers and exact synthetic disclosure inputs back into notices so Reload and
native forks never expose server control as user-authored conversation.

Revision 25 makes enabled transcript search a second explicit genesis-adoption
occasion alongside first open. Search maintenance probes current-view
existence without creating ledger files, adopts registered legacy chats
sequentially through the sole `TranscriptAdoptionService` owner under the
existing 50% ingest duty cycle, and never adopts or probes missing views from a
query request. Status distinguishes the total registry population from
indexed, pending, failed, and still-unindexed chats, so partial coverage cannot
look complete. Cancellation and deadlines close the request's reply channel.
A SQLite progress handler checks for channel closure and worker retirement.
After finishing a cancelled request, a healthy reader accepts another with a fresh channel.
If the worker has not finished after one second, the service quarantines it
and starts its replacement after the old thread exits.
Searches in up to eight chats restrict candidates to indexed ranges.
For wide ranges the reader probes for 128 FTS hits before staging chunk
IDs, allowlist row numbers and ordinals from the covering index. It clears
these rows after matching. For fewer hits or more than 250,000 chunks,
it skips staging and searches the original ranges.
FTS ranking still uses global statistics. Each structured query clause
materializes at most 10,000 newest matching derived rows and sets
`resultsTruncated` when a successor exists. The 3.5-second scan budget starts
before reader acquisition. Staging gets at most one third of the time left and
falls back to the ordinary ranges when interrupted. Once its probe succeeds,
the staging write runs with only cancellation able to interrupt it, so a budget
interrupt cannot roll back the read snapshot. Each clause is scanned once. Its
deadline is the time left minus a reserve for every later clause, capped at
350 ms per clause, the total budget divided by twice the clause count, and the
remaining time divided by the clauses still to scan. No clause is scanned twice.
Literal verification runs in the same row loop and share. Snippet hydration has
a separate 4.5-second ceiling and omits only unfinished snippets, never the
rest of the selected chats. Caller cancellation and worker retirement still
fail the request rather than converting it to a partial result. The bounded
recent sample makes its result semantics visible instead of widening the
five-second controller deadline.

Revision 24 makes ordinary export artifacts transcript-first. Both renderers
retain durable ordinals and the role or typed entry shape, but omit repeated
per-entry timestamps and semantic categories because ordinal order and the
heading or XML tag already carry the information needed to follow the chat.
Markdown uses one compact identity line and, only when rows were removed, one
omission summary. XML keeps minimal chat identity, omits capture and requested
exclusion metadata, and includes one compact `<omitted .../>` element with
positive counts in canonical category order only when rows were removed. The
revision supersedes revision 23's artifact-level disclosure: the authenticated
typed response remains the machine contract for the pinned view, canonical
exclusions, and omitted counts. Transport-only user message identity and
CLI-row provenance are not rendered; compact CLI-authored presentation labels
remain because they distinguish operator notices and errors from ordinary
prompts.

Revision 23 adds an authenticated ordinary user-export surface over the
authoritative ledger. Export captures one pinned current-view watermark,
projects every row required by the section 9 Export column, preserves durable
ordinals, excludes support-only `session` rows and `providerMeta` by
construction, and renders Markdown or XML on the server. Optional semantic
filters may remove tool calls, tool results, reasoning, permissions,
diagnostics, or handoffs; user and assistant content, compaction summaries,
and carryover-quarantine disclosures form a non-excludable spine. Every
artifact records its canonical exclusions and omitted counts. The bounded
`status --messages` operational snapshot and the persisted public Share
artifact remain separate surfaces.

Revision 22 reconciles presentation-only transcript rows across core,
integrations, and shared rendering. The already-shipped `add-row` surface
appends a durable core-owned notice or error without creating agent work; both
forms, plus integration-emitted `ErrorMessage` rows, render and enter share
snapshots and export but never search, preview, model context, resend
boundaries, carryover, or fork seeds. An integration may also publish one
narrow advisory: a nonblank `notice` for its active `runId`. Core drops
stale-run and blank events, strips the ephemeral correlation, and commits an
ordinary durable `notice` row. This reports a provider-owned wait; it is not a
retry, status, acknowledgement, or control protocol. OpenCode uses it to
surface each distinct upstream retry schedule while the owning turn remains
active. Rendered notices and errors now carry their optional title in one
top-level `title` field; CLI detail is provenance only.

Revision 21 adds OpenCode to the native-fidelity fork providers. Upstream V1
forks a session server-side at an exclusive message boundary, so the facet
resolves the anchor row's `providerMeta` identity to the first message to
exclude and forks the tip when the anchor message is last; an identity the
provider has not persisted refuses with the standard not-settled error, and
discard deletes the forked provider session. The boundary is
message-granular: a mid-message anchor includes the anchor message's
trailing parts, and the fork's feed is the forked session's native record,
as section 12.3 already requires.

Revision 20 corrects two OpenCode notes against shipped behavior. Legacy
absence: a chat that records no native session is the only positive legacy
absence; a recorded session the provider cannot return within scope — missing
or outside the recorded directory — fails genesis adoption with the ordinary
retryable typed error and creates no view, because a production store
replacement showed the previous scoped-NotFound-is-absence rule committing a
permanent false-empty view, the outcome Decision 11 forbids. Restoring the
source lets a later open import the real history. Compaction: the repair
landed as #529 supersedes revision 19's disable — pinned V1 automatic
compaction runs with marker-part routing that adopts OpenCode's marked
control and continuation parts into the owning turn's route, and a
successful overflow summary continues the turn; session-latest routing
remains deleted.

Revision 19 makes native drift detection activation-only and transient. A
successful active newest-history load returns before scheduling one bounded
probe. Older pages, replay continuations, background reads, provider dispatch,
timers, and startup never schedule it. Equal in-flight checks coalesce; a
changed agent, view, session row, native reference, or provider watermark
aborts and supersedes the pending check, and every result revalidates that
exact key plus execution ownership. A newer native tail emits only a
process-lifetime `chat-operational-notice`. The durable drift notice, its
Reload action and warning watermark, completed-result policy, and ineffective
pre-resume hook are deleted. Explicit manual Reload remains the sole
reconciliation path.

Revision 18 records the final stabilization corrections. Permission history
has one integration-generated occurrence UUID, named
`permissionOccurrenceId` at every live/shared boundary; provider-native
request IDs remain integration-private, and possession of the exact live
response capability is the authority. Ledger schema version 1 keeps its
durable JSON key `incarnation`; the ledger codec alone translates that key,
so existing rows require no rewrite. A permission event without its concrete
operation is logged and dropped rather than assigned synthetic correlation.

Pre-V5 history migration is now a distinct nullable
`legacyHistoryImport` capability, explicitly declared by every integration
and consumed only by genesis adoption. It never falls back to or grants
`nativeHistoryImport`, which remains the native-session import capability for
explicit Reload and a successfully materialized native-fidelity fork. At
revision 18, Direct used the former to read released Garcon JSONL once, kept
the latter null, and reconstructed provider requests from the ledger. PR #549
superseded that Direct-specific model; revision 37 records the current native
session behavior in section 13. Adoption
commits no current view unless every required source was either read
successfully or positively determined absent. An already-recorded carryover
migration quarantine is known prior loss rather than an unknown read failure:
adoption creates a usable view with an explicit durable warning, while the
quarantined artifact remains available for support.

Raw HTTP history reads perform one bounded raw-row scan and return an ordinal
continuation even when that scan renders no messages; the client requests
further ranges. This preserves the existing `(transcriptViewId, ordinal)`
addressing and adds no opaque cursor. Expanded browser history is never
trimmed under a reader; revision 39 supersedes the original switch-time
discard policy with bounded inactive windows for combined tool use. The
three-minute live-edge prune timer is deleted. Pinned
OpenCode V1 automatic compaction is disabled because its continuation has no
immutable operation carrier; session-latest routing is deleted, context
exhaustion fails visibly, and V2/improved compaction support is deferred.

Revision 17 states how a producer reaches its sink. The sink was always
the fence, but nothing said how a runtime obtains one, and the adapter
resolved it from a chat-keyed map as each event arrived - capability
ceremony with global-lookup semantics, which let a trailing event from a
replaced generation publish into the view that replaced it. Section 5.1
now carries the publisher rule, its provenance requirement, and its
retirement boundary.

Revision 16 records what revision 15 read like once built: which fork
requests reach the facet at all, and what a native-seeded feed contains
while the provider's record still trails the live one.

Revision 15 settles how a fork that cannot be native is handled. Revision
14 refused outright, which reversed a deliberate V5 choice: a fork seeded
from the frozen conversation is a good outcome, and only its silence was
wrong. The refusal now serves as a probe the client turns into a
confirmation, the fallback is named a handoff fork after the shape it
produces, and a fork that does produce a native session seeds its feed
from that session rather than from the source rows.

Revision 14 moved the fork-point decision behind the `forking` facet.
Core had been reading `providerMeta` to decide whether a row was
forkable and, finding none, quietly produced a session-less fork; the
integration's typed refusal was then discarded on the way back. Core now
delegates unread and propagates the refusal. Section 12.3 carries the
rule and section 15 the failure semantics.

Revision 13 added the durable `agent-switch` row. V4 synthesized the
handoff boundary at read time from carryover segments, so it disappeared
whenever the composite was rebuilt - on chat switch or reload. Storing it
makes the boundary as durable as the conversation it separates: handoff
writes the row past the captured watermark and advances
`content_start_ordinal` past it, so the marker closes the outgoing
owner's history, and the frozen projection carries it through reload,
continuation, and fork. Roll-forward adopts an existing marker rather
than appending a second one when it reruns after a crash.

Revision 12 reconciled the document with the implementation after
review. Three points changed. Producers must absorb sink rejections
where provider events are dispatched, because a rejection escaping that
boundary could fail another session in the same runtime or another chat
sharing the provider stream, breaking the per-chat fencing L11 promises.
Permission facts with no correlated run were assigned a fresh correlation
ID rather than degrading into conversational rows; revision 18 deletes that
synthetic-correlation path
and applies section 5.1's log-and-drop rule. Roll-forward discharges the
ownership-journal entry before reopening the target's producer, since
that entry is the pending-ownership fence and would otherwise fence its
own last step. The permission `requested` shape now names the normalized
`requestedTool` message the tool-use contract requires, the surviving
`attachNativeMessageSource` carrier is described where §18 previously
claimed it was deleted, and the passive checkpoint on connection close
is named as housekeeping.

Revision 11 was the final deletion-and-fix pass, jointly reviewed and
user-approved. `publish()` now commits synchronously, deleting the
producer FIFO, `flush()`, close-and-drain, the publish/close race
protocol, and the queue's `sending` state. The sink is a capability
object closed by core; `agentOwnershipToken` is deleted, leaving transcript
addressing with exactly two identities. Shares are self-contained
snapshots (verified against the existing product implementation),
deleting the L8 exception; the reload cutover atomically deletes the old
view (user choice), deleting the `retained` status, retained reads, disk
reporting, and all GC policy. `binding_json` dissolves: the latest
`session` ledger row at or after `content_start_ordinal` is the durable
session authority and the registry becomes a repairable cache. Event
correlation rules make `runId` mandatory on `run-ended` and permission
lifecycle events and absent on rows and session facts, fixing the late-end
contradiction; revision 22 extends that ephemeral correlation to producer
notice events without storing it. `run-ended: failed` may carry optional
sanitized error detail (user choice); duplicate-submission retries never re-dispatch;
handoff staging is an in-memory plan with a self-contained decision
record and verified checkpoint; export privacy is split; dark validation
is deleted.

The central simplification:

> Core owns one durable serving ledger. Integrations translate provider
> events into rows and publish them once through one fenced sink. Normal
> history only grows. One explicit manual native reload atomically
> replaces the complete transcript view and is the only reason its view
> ID changes.

## 1. Decision Record

V4 kept two durable stores per chat (a normalized projection journal and
the provider's native history) and reconciled them by identity: canonical
source IDs on every live row, a native audit at open/idle/terminal,
settlement proofs gating turn success, positional matching for rows
without identity, and epoch/reset protocols for every case where the two
stores could disagree. Implementation falsified the premise that
cross-store identity is cheaply available: Pi emits `message_end` before
persisting; Codex's real-time stream and its rollout representation do
not match row-for-row; Amp, Factory, and Cursor expose weak or absent
live identities. The defect class was structural: reconciliation demands
identity the providers do not owe us. V5 removed the reconciliation;
later revisions removed the remaining exactly-once ceremonies, because
the pipeline they decorated is at-most-once by decision.

The decisions:

1. **Store what you showed.** The normalized stream each integration
   emits is the display truth. Core durably stores that stream in
   observed order — physically, one SQLite database per chat — and
   serves exactly it back, byte-identical. Provider-native history and
   integration-private storage are never serving authorities; core never
   reads them for ordinary history.
2. **Simplicity over crash-perfect attribution.** Small crash losses,
   delayed output, overlapping output after interruption, and slight
   native-history desynchronization are accepted. Drift detection and
   manual native reload mitigate them; protocol machinery does not try
   to eliminate them. There is no retry protocol, no producer event
   identity, no delivery evidence, and no durable run attribution on
   content rows.
3. **Core owns the one ledger; integrations own one producing path.**
   Each active integration translates provider events into normalized
   rows and publishes them, in the order observed, through a core-issued
   sink. The sink is a capability object: possession is the fence, and
   core closes it at handoff, reload, deletion, and shutdown.
   `publish()` validates, canonicalizes, and commits synchronously —
   acceptance and durability are the same point. That, plus a narrow
   active-run display-only notice event, a session-ref codec, separate
   nullable legacy-migration and Reload history imports, an optional tail
   probe, and an optional native fork, is the entire provider surface.
4. **Strictly append-only normal operation.** No revert, truncation,
   reconciliation, automatic reload, or generalized reset. No
   modification, removal, reordering, or ordinal reuse. Equal-content
   occurrences remain distinct. Ordinary appends never rotate a
   generation, never invalidate a cursor, and never change the
   transcript view.
5. **Durable before provider dispatch.** An immediate input is appended
   and committed before dispatch; a steer before delivery is attempted;
   a dequeued entry before its dispatch. A future-turn queued input
   remains only in the process-ephemeral queue, and restart loses it by
   design. Submission is idempotent by the client's `clientMessageId`,
   and a retry that finds its row already committed never re-dispatches.
6. **Resend is a backward scan, not a protocol.** A turn-starting
   dispatch initializes its prompt with the current input and scans
   preceding rows newest-first, collecting user inputs, skipping over
   interruption `run-ended` rows, notices, and presentation-only provider
   errors, and stopping at conversational provider output, any permission
   request, or any other `run-ended` row. Opting out is ephemeral composer
   state. There are no markers, no retraction rows, and no delivery evidence
   of any kind.
7. **One manual exception.** The explicit user action "Reload from
   native history" is the sole full-transcript replacement path. It
   rotates a narrow `transcriptViewId`; nothing else does. It is never
   automatic, exists only for chats whose current binding has a native
   source and a non-null `nativeHistoryImport`, preserves the frozen
   prefix before the current binding while importing exactly that one
   source through its tail, and atomically retires the replaced view in
   the cutover transaction before deleting its rows in bounded steps.
8. **Runs are ephemeral correlation.** Active execution holds an
   in-memory `runId`. `runId` is mandatory on `run-ended`, permission
   lifecycle, and producer notice events — the events that touch run or
   actionability state or authorize a run-scoped advisory — and absent from
   stored content, notice, and session rows. A user interrupt
   immediately marks the run stopped and appends
   `run-ended: interrupted`; provider abort is best-effort; a duplicate
   or stale end signal is ignored and never stored; an interrupt with no
   active run is an idle no-op. Late provider content and session facts always
   commit while the sink is open; producer notices do not outlive their run.
9. **The session row is the session authority.** The latest `session`
   ledger row at or after the view's `content_start_ordinal` is the
   durable authority for the current `agentSessionId`, native ref, and
   seed receipt; absence means no current native session. A later
   `session` row for the same `agentSessionId` that carries no seed
   receipt keeps the receipt already recorded for it. Registry
   session fields are an execution/listing cache repaired from the
   authoritative row at open. Handoff advances `content_start_ordinal`
   behind a durable decision written after the sink is closed and a
   verified checkpoint; it never deletes a native session.
10. **Concurrent-exclusive native ownership, advisory detection.** While
    Garcon is actively executing or importing a native session, nothing
    else may write it concurrently. Non-concurrent external use is
    expected — it is the manual-reload product case. After a successful active
    newest-history load, the native drift check may probe only the current
    binding and compare against integration-emitted history. A newer tail
    sends a transient operational warning recommending manual reload; it
    appends no ledger row and never blocks anything.
11. **Migration is not native-session import.** Genesis adoption reads pre-V5
    integration-owned history only through `legacyHistoryImport`; manual
    Reload and native-fidelity fork seeding read their concrete native session
    only through `nativeHistoryImport`. Every integration declares both
    nullable facets explicitly. Core never infers one capability from the
    other, and a migration failure never creates a false-empty current view.
    Adoption occurs either when the chat is first opened or when enabled
    transcript-search maintenance reaches the chat. Search maintenance is
    paced, invokes the same sole adoption owner, and never runs from a query.

## 2. Invariants

- **L1 Single serving authority.** One core-owned ledger per chat defines
  rendered history. Paging, reconnect, search, preview, context seeding,
  carryover, export, fork lookup, and command attribution consume its
  stored envelopes through the specified read folds (section 9); shares
  copy their content at publish time and never read the ledger again. No
  ordinary core transcript read surface touches provider-native storage or any
  integration-private storage. Integrations own their native execution history
  and may read it to resume provider work; that is not transcript serving.
- **L2 Append-only view.** Within a transcript view, stored rows are
  never modified, removed, reordered, or re-addressed. The view-wide
  ordinal is dense and never reused. Equal-content rows are distinct by
  address. Ordinary appends preserve `transcriptViewId`, rotate no
  generation, and invalidate no cursor. Physical re-encoding is not a
  modification: sealing hot-tail rows into compressed blocks, vacuuming
  freed pages, and the one-time rewrite of a legacy `ledger.sqlite` as
  `ledger-v4.sqlite` may change how rows sit on disk, provided every row
  decodes to exactly the stored bytes it was appended with, under the same
  `transcriptViewId` and ordinal, in the same order, with the same public
  events.
- **L3 Durable before visible.** `publish()` and every core-originated
  append validate, canonicalize, and commit synchronously before
  returning; acceptance and durability are the same point. Broadcast
  happens after commit, through the existing per-chat server-event
  queue, preserving the established chat-messages-before-terminal-derived
  broadcast contract; a crash before broadcast is harmless because
  reconnect reads the committed rows. Committed means durable across
  process crash; durability across OS or power failure follows the
  configured `synchronous` level and the accepted-loss posture (4.3).
  Everything tentative, including the future-turn queue and resend
  opt-out state, is process-ephemeral overlay and dies on restart. A matched
  preamble application is one core-originated row group: its typed notice and
  boundary input commit atomically at adjacent ordinals and broadcast as one
  ordered batch. A preamble selection Save is a separate cross-store operation:
  `chats.json` commits first and its update notice follows. The documented
  crash window may lose only that presentation notice, never the registry
  decision or a later application row group.
- **L4 Durable before dispatch, idempotent by message identity.** An
  immediate input is appended and committed before provider dispatch; a
  steer before delivery is attempted; a dequeued queued entry before its
  dispatch. A future-turn queued input is not a transcript row.
  Submission is idempotent by `(chatId, transcriptViewId,
  clientMessageId)`: the same ID with identical content and attachments
  returns the existing queue disposition or ledger row and never
  re-dispatches; the same ID with different content is a typed conflict;
  a submission qualified by a stale view after manual reload is
  rejected, never deduplicated into the replacement. A presentation-only chat
  row uses the same view-local identity and conflict boundary over its type,
  title, and content, but never dispatches agent work.
  A pending preamble boundary is consumed only by the committed input's
  private boundary proof. Lifecycle proofs retain `{kind, ownershipEpoch}`;
  repeatable `selection-change` proofs additionally include the selection
  revision, and proof lookup and compare-and-clear use the complete identity.
  A matching application's body-free prefix receipt
  covers the exact target-chat-expanded prefix, is server-derived, and is
  excluded from the submission fingerprint, so an
  identical retry returns the original input without another notice, prefix,
  or dispatch.
- **L5 At-most-once, observed order.** Every accepted event is committed
  at acceptance or the chat fences; there is no retry protocol and no
  producer event identity. Late provider content and session facts —
  received after an interruption or another run's start — always commit in
  observed order while the sink is open. Conversational output participates
  in every read fold; presentation-only errors render but enter no
  conversational fold. Neither can change processing state or make an old
  permission actionable. Producer notices are run-scoped advisories rather
  than content: only a nonblank event for the active run commits, and a stale
  event is dropped. A duplicate or stale `run-ended` is ignored and never
  becomes a row. Across a crash, events the provider emitted but core had not
  yet handled are lost, accepted.
- **L6 Run lifecycle.** Core applies each chat's events in the order
  their synchronous appends begin on the event loop; no ledger
  transaction spans an `await`. A session event is required only before
  provider output that depends on a newly established native session;
  a resumed turn creates a session row only when the provider reports a
  changed native session for the same agent session, or repeats the current
  native session as Shell and Notes do on resume. `run-ended` is a
  durable lifecycle row (`outcome: finished | failed | interrupted`,
  `origin: provider | core`, optional sanitized `error`); run
  correlation is an ephemeral in-memory `runId`, mandatory on `run-ended`,
  permission lifecycle, and producer notice events and absent from stored
  content, notice, and session rows: a user interrupt immediately marks the run
  stopped and appends `run-ended: interrupted`; a later end signal for a
  stopped or unknown run is ignored; an interrupt with no active run is
  an idle no-op. The prior run's rows and its `run-ended` are committed
  before the scheduler starts the next queued turn. A crashed process
  leaves no `run-ended`; restart synthesizes nothing. A nonblank producer
  notice is accepted only for the current active run and stored as an ordinary
  notice without `runId`; stale-run and blank notices are ignored.
- **L7 The sink is a capability.** Producers publish only through the
  chat's single active sink object, issued by core and bound to the
  current view. Possession is the fence: core closes the sink at
  handoff, reload, deletion, and shutdown, a closed sink rejects
  synchronously, and a stale callback holds only a closed object — no
  token exists. `publish()` validates closure and event shape, then
  canonicalizes into a core-owned immutable envelope and commits before
  returning; core never backpressures provider callbacks, and commit
  latency is an accepted operational stall, never a buffering
  justification. A durable handoff decision immediately fences command
  admission and producer publication; transcript, search, and other read
  surfaces remain available throughout. The browser never trims either edge
  of the active interval while a user reads or a page/scroll mutation is in
  flight. With combined tool use enabled, a bounded inactive window may keep
  the loaded interval and reading target across chat switches. A browser
  reload, an evicted window, or a non-combined switch uses the bounded recent
  cache instead; a replaced transcript view requires its new snapshot.
  Desktop fullscreen may retain healthy, already-attached active Chat panels
  in their original windows. Hidden panels retain committed data but suspend
  presentation work; they do not own commands or the composer. This fast path
  is bounded by the workspace window ceiling and is distinct from inactive
  transcript parking. Disconnect, uncertain continuity, view replacement,
  deletion, and host or active-surface changes discard hidden panels; reveal
  uses ordinary snapshot recovery. Background reconnect remains bounded,
  and any cache not authoritatively reconciled stays stale.
  Section 4.4 defines that lifecycle. No live-edge timer participates in
  correctness, and memory eviction never truncates the ledger.
- **L8 View stability.** `transcriptViewId` changes only through manual
  full reload. Every page, event, search result, and cursor is qualified
  by it; requests qualified by a replaced view receive a typed
  stale-view error whether or not its rows still exist. There are no
  exceptions: shares are snapshot artifacts, not ledger readers.
- **L9 Advisory drift detection.** A successful active newest-history load
  returns before scheduling one point-in-time bounded tail read of the chat's
  current binding. Older pages, replay continuations, background reads,
  provider dispatch, timers, and startup never schedule it. The probe
  obligation: the reported relevant-entry timestamp must be no later than
  core's append time for any entry Garcon observed; a provider that cannot
  guarantee this returns `unavailable`. Equal pending work coalesces; changed
  eligibility supersedes it; every result revalidates the exact agent, view,
  session row and native reference, provider ordinal/timestamp, and execution
  ownership. A strictly newer tail may send a transient operational warning.
  The check appends no ledger row, stores no warning state, and never blocks
  the chat, gates resume, requires acknowledgement, or disables submission.
- **L10 Explicit history imports.** Core imports integration-owned history
  only at genesis adoption through `legacyHistoryImport`, explicit
  manual Reload through `nativeHistoryImport`, and native-fidelity target
  seeding through that same native-session facet after the integration has
  materialized a fork. The two nullable facets are declared independently and
  core never substitutes one for the other. Reload imports exactly one native
  source — the current binding through its tail — while preserving the frozen
  prefix before it. The cutover transaction retires the replaced view, and its
  rows are deleted in bounded transactions afterwards. A
  chat whose current binding has no native source or whose integration has a
  null `nativeHistoryImport` has no Reload action. Genesis adoption is invoked
  only by first-open activation or paced search maintenance; a search request
  never probes for or adopts a missing view. Adoption initializes no current
  view if a required prefix or legacy import fails, so a later open or search
  maintenance pass can retry. A durable carryover migration quarantine is the
  sole exception:
  the failed conversion and preserved artifact are already known, so adoption
  proceeds with an empty frozen prefix and a durable warning instead of
  permanently fencing the chat. Before Reload or native-fidelity fork turns
  normalized native history into rows, core strips only exact leading
  preamble prefixes proven by receipts collected from the selected ledger
  binding. A recognizable malformed, unmatched, or multi-signature prefix, or
  an excess native occurrence without matching evidence, fails before cutover or target
  publication. Receipt evidence absent from native history is allowed only
  without provider-completion proof. A provider-origin `run-ended` after the
  application input and before the next ordinary non-steer input requires one
  native occurrence of that receipt signature; a missing required occurrence
  fails retryably with `HISTORY_LOAD_FAILED` before Reload cutover or
  native-fidelity target publication.
- **L11 Fail closed, per chat.** A commit failure or unknown commit
  outcome fences the chat's ledger for writes; `SQLITE_CORRUPT` or any
  other ledger failure on open or query fences that chat with a typed
  error, and only that chat — per-chat databases make the fencing unit
  and the corruption blast radius the same boundary. There is no silent
  rebuild from native history or from any integration-private storage,
  and no retry protocol.
- **L12 Provider neutrality.** Core never branches on provider ID or
  parses provider formats; each history import source is read by its
  owning integration. Translation, native parsing, probes, and fork
  mechanics stay behind `garcon-interface` in
  each owning `crates/garcon-agent-<id>/` crate. Capabilities
  are nullable facets, never optional methods or boolean flags. Preamble
  selection, target-chat template expansion, ordered per-chat resolution,
  framing, prompt concatenation,
  receipt validation, and normalized-history sanitation remain in
  provider-neutral core. Integrations receive the existing single opaque
  prompt and expose the existing normalized import stream unchanged.

## 3. Data Model

### 3.1 Addressing

```
chat ──> current transcript view (transcriptViewId)
           ──> rows (ordinal 1..n, view-wide, dense, monotonic)

address = (chatId, transcriptViewId, ordinal)
```

That address is the canonical durable row identity; no other row
identity exists. Handoff, continuation, and fork watermarks are
`(transcriptViewId, ordinal)`. The visible transcript is the ordinal
order of the current view; the browser sequence is the ordinal. Transcript
addressing and submission idempotency have exactly two identities —
`transcriptViewId` and `clientMessageId` — and zero tokens. The
`permissionOccurrenceId` UUID identifies one permission fact across its
specialized lifecycle; it is neither a row address nor a submission identity
and confers no authority. Chat, native-session, journal-operation, and durable
ownership identities exist elsewhere in the system and are not part of
transcript addressing.

### 3.2 Batches

The atomic append unit is the batch: exactly one producer event or one
core-originated row group, committed as one SQLite transaction inside
the synchronous append call, with ordinals assigned by core. One
provider occurrence that expands into several rendered rows (an item
with tool call and result subrows, a message with several parts) is one
batch: it commits atomically or not at all. Batches carry no identity;
there is nothing to retry (L5). A matched preamble boundary is one
core-originated batch containing exactly the `preamble-application` notice and
its user input at adjacent ordinals. A zero-match boundary stores only the
input with its private boundary proof.

### 3.3 Rows and writers

The row contract is a discriminated union over `kind`, so kind, message
presence, and detail shape co-vary at the type level; the fields common
to every variant are:

```ts
interface LedgerRowBase {
  readonly ordinal: number;                // view-wide, dense
  readonly at: string;
  readonly providerMeta: JsonObject | null;// opaque, owner-provider-private
}
```

Rows carry no durable run or attempt attribution and no row-level UUID.
`runId` is ephemeral event metadata where present; core strips it before
storing rows. `providerMeta` is optional metadata written by the
emitting integration and read back only by that integration (native
resume/fork positions, edge-dedup residue); core stores it blindly and
never compares it; stable provider-native row IDs are never required.

The ledger has two normal writers, plus the staging importer role used
by reload, continuation/fork seeding, and adoption.

| Kind | Writer | Rendered |
| --- | --- | --- |
| `user-input` | core | yes |
| `notice` | core, including `add-row`, chat-ID discovery, script evidence, and accepted producer advisories | yes, except the ledger-private chat-ID request row |
| `agent-switch` | core | yes |
| `permission-resolved` | core | specialized |
| `provider-row` | integration | yes |
| `session` | integration | no |
| `run-ended` | integration, or core (`origin: 'core'`) | turn state only |
| `permission-requested` | integration | specialized |
| `permission-cancelled` | integration | specialized |
| `permission-expired` (optional) | integration | specialized |

Kind semantics:

- `user-input`: appended when the input becomes outbound (7.1). `detail`
  records the `clientMessageId`, the attachment manifest, whether the input
  was a steer (display styling), and two server-private nullable preamble
  fields. New writes omit the serialized attachment manifest only when it
  can be reconstructed exactly, in order, from the message images. Migration
  preserves the original payload bytes, including inline manifests.
  `preambleBoundary` is `{kind, ownershipEpoch}` and proves that this
  input consumed the binding's pending boundary, including when zero entries
  matched. `preamblePrefixReceipt` is
  `{format: 'preamble-v1', codeUnitLength, sha256}` and proves
  the exact leading prefix for native sanitation without storing its authored
  body template or target-chat-expanded body. The digest covers the prefix's
  exact JavaScript UTF-16 code units serialized as unsigned 16-bit
  little-endian values, so lone surrogates remain distinct from U+FFFD.
- `notice`: durable advisory. An accepted active-run producer advisory is an
  ordinary notice; its optional title is presentation metadata, and its
  `runId` is never stored. Native drift is not represented by this row; its
  warning is a process-lifetime operational event outside the ledger. The
  carryover quarantine notice's message is "Some earlier chat history could not
  be migrated. Quarantine reference: {artifactId}." Its `detail` records the
  same opaque `artifactId` plus `errorCode` under
  `{type: 'carryover-migration-quarantine', artifactId, errorCode}`; it has no
  action. The typed detail is how the frozen projection preserves this notice
  while dropping ordinary notices, because the loss cannot be repaired by
  Reload. Every chat-ID request also creates the ledger-private support detail
  `{type: 'chat-id-request'}` at the marker timestamp. It is dropped by the
  server presentation boundary and enters no public or conversational fold,
  but remains native-activity evidence. Accepted disclosure uses the shared
  `{type: 'chat-id-disclosure'}` detail; disabled or failed delivery uses
  `{type: 'chat-id-discovery-failure', reason}`. Those outcome notices are
  presentation-only diagnostics: they render, replay, share, and export, but
  do not enter search, preview, model context, resend, carryover, or fork seeds. Rendered
  `TranscriptNoticeMessage` and `ErrorMessage` instances own
  their optional top-level `title`; a rendered CLI row's detail is only the
  `{type: 'cli-row'}` provenance marker. Garcon Script request, outcome and
  update evidence uses the private typed notices in 3.3.2.
  A preamble application uses the fixed message `Preambles applied` and exact
  public detail `{type: 'preamble-application', preambles: [{id, title}, ...]}`.
  The ID/title pairs are immutable snapshots; no body, scope, path, catalog
  revision, or receipt is present. A configuration change uses the distinct
  fixed message `Preambles updated`. Its private ledger detail is
  `{type: 'preamble-selection-change', clientMessageId, requestFingerprint,
  selectionRevision, preambles}` for view-local idempotency; presentation
  exposes only `{type: 'preamble-selection-changed', preambles}`. The list may
  be empty and renders as `None applicable`. It never participates in application
  evidence or native prefix sanitation.
- `agent-switch`: the durable ownership boundary written at in-place
  handoff, carrying `{fromAgentId, toAgentId, fromModel, toModel}` and
  rendered as the shared `AgentSwitchMessage`. V4 synthesized this
  marker at read time from a carryover segment's trailing handoff, so it
  vanished whenever the composite was rebuilt - on chat switch or
  reload. Storing it makes the boundary as durable as the conversation
  around it. Handoff writes it past the captured watermark and advances
  `content_start_ordinal` past the marker, so it closes the outgoing
  owner's history rather than opening the successor's, and the frozen
  projection carries it through reload, continuation, and fork.
- `provider-row`: one finalized normalized output row (assistant, thinking,
  every tool-use/result family, compaction summary, provider error, and every
  explicit provider-specific message type from `contract/chat-types.ts`). An
  `ErrorMessage` is presentation-only even though its integration provenance
  keeps it in this row kind; every other provider row is conversational.
  Streaming deltas are overlay, never rows. Core recognizes only an assistant
  message beginning exactly with `<garcon-get-chat-id />`, removes that prefix
  and leading remainder whitespace before append, and omits the provider row
  when no non-whitespace remainder exists. The original `providerMeta` remains
  attached to a cleaned row. Each marker appends a ledger-private
  `chat-id-request` notice after its cleaned remainder in the same batch.
  Marker recognition invokes discovery delivery only after that batch commits.
- `session`: a newly established native session for this chat. `detail`
  holds `agentSessionId`, encoded native-session ref, seed receipt. The
  latest session row at or after the view's `content_start_ordinal` is
  the durable authority for the current native session (3.4); older
  session rows are history. Emitted when a native session is
  established and when a provider reports a changed native-session ref
  for the same agent session, as Claude does when its CLI reports where
  it stores the session file. A resumed turn may also repeat the current
  native-session ref, as Shell and Notes do; Claude emits a resumed row
  only for a changed ref. A row for
  the same `agentSessionId` that carries no seed receipt keeps the
  recorded one. Session facts are ownership-scoped, not run-scoped: they
  carry no `runId` and commit in
  observed order while the sink is open, so a session established just
  before an interrupt still lands.
- `run-ended`: the durable lifecycle row
  `{ outcome: 'finished' | 'failed' | 'interrupted',
     origin: 'provider' | 'core',
     error?: { code: string, message?: string } }`.
  Provider-origin rows record the outcome the integration observed;
  core-origin rows record a user interrupt or a core-observed dispatch
  failure, and `failed` rows may carry the optional sanitized error
  detail so restart preserves why, not just that, a run failed. It
  carries no delivery claims and no durable run identity. A crashed
  process leaves no `run-ended` row.
- permission rows: durable typed permission lifecycle (section 8);
  `permission-resolved` is core-authored after a successful
  `respondToPermission()`, the others integration-emitted.

Read-fold membership is server-owned by row kind plus the presentation-only
`ErrorMessage` subtype. Clients receive normalized messages and own only their
rendering. Section 9 specifies every fold.

### 3.3.1 Presentation-only chat rows

The view-qualified HTTP surface and `garcon-cli add-row` append one durable
notice or error without starting, steering, stopping, or otherwise mutating
agent execution. Both presentations are stored as `notice` rows and broadcast
through the ordinary committed-row path. They persist across restart and
replay, update active and background transcript caches, and enter share
snapshots, but never preview metadata or a conversational fold.

The target read returns the current `transcriptViewId`; the mutation repeats
that view plus `clientRequestId` and `clientMessageId`, runs under the shared
chat-mutation lock and pending-ownership fence, and rejects a stale view. The
ledger's existing view-local submission index makes an identical retry return
the same ordinal and makes any changed payload or collision with a user input
a typed conflict. Content is retained byte-for-byte after enforcing nonblank,
well-formed UTF-8 up to 64 KiB. An optional title is normalized to one nonblank
line of at most 120 Unicode code points.

The ledger-private detail
`{type: 'cli-row', clientMessageId, presentation, title}` preserves durable
idempotency and rendering metadata. Presentation maps its title to the shared
message's top-level `title` and exposes only `{type: 'cli-row'}` as provenance;
private submission and presentation fields never cross the ledger boundary.

### 3.3.2 Garcon Script rows

Live agent replies omit request identifiers. Imported echoes mark activity only.
The reader still accepts earlier JSON envelopes with `chatDataStatus`.

A committed assistant script frame becomes one ledger-private `script-request`
notice in the same batch, with surrounding prose retained as separate rows in
the order written: text before the block, the script notice, then text after it. The controller allocates a UUID `invocationId` once at
publication or import and records the committed notice row's ordinal as
`requestOrdinal`. Provider-supplied script tool identities, result tags,
updates and nested script permission tools are rejected at publication and
import trust boundaries. A Markdown example stays ordinary assistant text.

The private detail is `{type: 'script-request', invocationId, source, kind}`.
`kind` is `ordinary` or `signal`. The validated `source` arm is `{code}` with
at most 65,536 UTF-8 bytes. Malformed, mixed, empty or oversized frames store
`{unavailable: 'rejected', code?}` with the parser's `INVALID_SCRIPT_FRAME`,
`MIXED_SCRIPT_COMMANDS` or `SCRIPT_TOO_LARGE` code and never retain the raw
frame. Legacy source-free rows parse as `{type: 'script-request'}` and project
with `{unavailable: 'unavailable'}`.

Each live completion appends one `script-outcome` notice with `invocationId`,
`requestViewId`, `requestOrdinal`, `status`, `returnKind`, `effectCount`, and
optional bounded `code`, `line`, `denialCause`, `executorId`, error `message` and
`effects`. The ledger keeps effect receipts and the bounded error message,
never the return value. Earlier rows may have only the count. `status` is
`ok`, `error` or `unknown`. `returnKind` is `silent`, `value` or `none`, and
older rows without `returnKind` project as `historical`. `denialCause` appears
only on a proven policy denial and is one of `workspace-disabled`,
`executor-limit`, `turn-profile` or `rule`. A request refused before execution
commits one guarded error outcome with `code: 'PERMISSION_DENIED'`, the proven
cause and no executor ID, without executing script code or dispatching a
provider turn. Child and watch completions append distinct `script-update`
notices with `invocationId`, `requestViewId`, `requestOrdinal`, stable
`updateId` (`child:<call index>` or `watch:<call index>`), `kind` (`child` or
`watch`), `status`, `count` and optional `code`. Updates attach to the command
as secondary information and never form another completion or enter action
counts.

Imported native control echoes become `script-outcome` or `script-update`
notices marked `nativeResultInput: true`. They preserve native activity
evidence and never execute imported code, create a second terminal, append a
duplicate completion or dispatch control input. Local updates carry no such
marker and never advance native activity. Hot, sealed and legacy activity
watermarks treat both notice types alike. Native reload reconstructs an
assistant script frame as a `script-request` with a fresh invocation ID. A
reconstructed request without a provable result has no paired outcome. No
history rewrite, automatic retry or synthesized user input occurs.

Presentation projects these typed details before the private-marker filter into
`garcon-script-tool-use`, `tool-result` carrying `garcon-script-result`
content, and `garcon-script-update` messages. `toolId` is
`garcon-script:<invocationId>` for current rows and
`garcon-script:legacy:<requestViewId>:<requestOrdinal>` for legacy rows.
Requests are `tool-calls` entries, and outcomes and updates are `tool-results`
entries. Projection is read-only.

`PresentationAudience` defaults to `Redacted`. Redacted projection replaces
every script source with `{unavailable: 'redacted'}` and omits `executorId`, `message` and `effects` from script outcomes,
including nested script permission request tools. Only authenticated
interactive browser reads, live broadcasts, reload and reconnect replay use
`InteractiveBrowser` projection. Private CLI, delegated CLI, read-window,
shares, exports, handoff artifacts, previews and search use redacted
projection or omit script evidence. Search omits all three script message
forms. Seed tool summaries use the fixed `Garcon Script` text. Preview selects
conversational rows only. Shares apply `withhold_execution_context` again to
already presented messages.

### 3.4 Session authority and the content-start boundary

Each transcript view records one normalized ledger-owned field:
`content_start_ordinal`, the boundary where the current binding's rows
begin. Rows before it are the frozen prefix — prior ownership's history,
continuation/fork seed, or adoption baseline — display truth that is
never re-imported (L10).

There is no stored binding object. The current native session derives
from the ledger: **the latest `session` row at or after
`content_start_ordinal` is the durable authority** for the current
`agentSessionId`, native-session ref, and seed receipt; absence of such
a row means the chat has no current native session. A provider may
publish the same `agentSessionId` again with a changed native-session
ref; that row keeps the seed receipt recorded for the agent session when
it carries none. Registry session fields are an execution/listing cache:
a session publish commits the row, updates the in-memory cache, and
schedules the registry file flush;
opening a chat repairs the cache from the authoritative row, which
closes the crash window between the synchronous row commit and the
asynchronous registry flush.

Handoff advances `content_start_ordinal`; until the new owner emits a
session row past the boundary, the chat's current native session is
null. Old session rows remain readable history — handoff never deletes a
native session, and prior refs stay recorded for any future product
flow. Reusing an old session never inserts rows before
`content_start_ordinal`.

### 3.5 Per-chat preamble selection authority

`chats.json` owns each chat's fixed-size configuration:

```ts
interface ChatPreambleSelection {
  readonly revision: number;
  readonly orderedPreambleIds: readonly string[];
}
```

The list contains at most 100 unique canonical UUID-v4 IDs and is cloned on
every registry ingress and egress. Missing persisted selection means revision
zero and an empty list; a present malformed selection fails registry loading.
Selection bodies, titles, scopes, paths, and catalog snapshots never enter the
registry. A `selection-change` pending boundary stores the current ownership
epoch and selection revision; every registry mutation verifies that binding.

The workspace catalog stores ordered definitions and permanently retired IDs.
Project limits and `enabled` govern automatic selection for new chats only.
Resolution looks up each ID in chat order. A manually selected entry applies
in every chat, even when automatic selection is off.
Unavailable IDs remain in the list and contribute no prefix, application
notice, or slash-command block. Filtering the catalog through a selection set
is forbidden because it would restore catalog order instead of chat order.

## 4. Storage: One SQLite Database Per Chat

### 4.1 Authority and physical scope

The Rust ledger uses SQLite through `rusqlite`. One database per chat
contains that chat's current view and, transiently,
`staging` views: a view being built by reload or large seeding, and a
replaced view whose rows are still being deleted after reload cutover:

```
<ledger-root>/<chatId>/
  ledger-v4.sqlite
  ledger-v4.sqlite-wal
  ledger-v4.sqlite-shm
```

The file name selects the storage format (`crates/garcon-ledger/src/directories.rs`).
A chat created by this server gets `ledger-v4.sqlite`. A non-empty
`ledger-v4.sqlite` is authoritative whenever it exists. A chat that only has
a non-empty legacy `ledger.sqlite` (schema versions 1 to 3, section 4.2.1) is
served read-only. Ordinary reads of a clean version 3 ledger preserve the
file, its permissions and committed WAL frames. They change no persistent
settings, clean up no staging views and do not checkpoint on close. A hot
rollback journal or the index upgrade from version 1 or 2 requires a short
writable connection before serving reads. Migration preparation can also
repair permissions and checkpoint the WAL. None of these paths writes
transcript rows or views to the legacy ledger.

Mutating workflows first ask the installed `LegacyLedgerUpgrade` to migrate
the chat. Handoff does this before closing its producer. Without an installed
upgrade, writes fail with `422 TRANSCRIPT_UNAVAILABLE` caused by
`LegacyLedgerReadOnly`, leaving reads unfenced. There is no dual writing.

Per-chat databases align corruption and fencing with the chat boundary
(L11), avoid cross-chat writer contention and make deletion, export, and
support per-file operations.
Deleting a chat closes its LRU-held connection, then removes the
directory. Connection-cache sizing is an implementation detail, not
protocol. The storage-boundary paragraphs of both `AGENTS.md` and
`CLAUDE.md` update in the same implementation change; provider-neutral
transcript search stays in `crates/garcon-search/` and consumes the
ledger through a read port.

### 4.2 Schema

`ledger-v4.sqlite` (`PRAGMA user_version = 4`) stores every row exactly as its
canonical `payload_json` bytes, either in an uncompressed hot tail or inside
an immutable zstd block, and keeps narrow lookup tables so that no query has
to decompress arbitrary blocks. A new file sets `page_size = 4096` and
`auto_vacuum = INCREMENTAL` before `journal_mode = WAL`, so freed pages can be
returned to the file system. The schema text is
`crates/garcon-ledger/src/ledger_v4/schema.sql`:

```sql
CREATE TABLE transcript_views (
  view_seq                       INTEGER PRIMARY KEY AUTOINCREMENT,
  view_id                        TEXT NOT NULL UNIQUE,
  status                         TEXT NOT NULL CHECK (status IN ('current', 'staging')),
  created_at                     TEXT NOT NULL,
  content_start_ordinal          INTEGER NOT NULL,
  last_provider_activity_ordinal INTEGER,
  last_provider_activity_at      TEXT
) STRICT;
CREATE UNIQUE INDEX transcript_one_current ON transcript_views(status)
  WHERE status = 'current';

-- id = (view_seq << 32) | ordinal
CREATE TABLE transcript_rows (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL, at TEXT NOT NULL,
  client_message_id TEXT, payload_bytes INTEGER NOT NULL, payload_json TEXT NOT NULL
) STRICT;

-- id = (view_seq << 32) | start_ordinal
CREATE TABLE transcript_blocks (
  id INTEGER PRIMARY KEY, end_ordinal INTEGER NOT NULL, raw_bytes INTEGER NOT NULL,
  max_row_bytes INTEGER NOT NULL, payload_zstd BLOB NOT NULL
) STRICT;

CREATE TABLE transcript_submissions (view_seq, ordinal, client_message_id,
  PRIMARY KEY (view_seq, ordinal)) WITHOUT ROWID, STRICT;
CREATE UNIQUE INDEX transcript_submission
  ON transcript_submissions(view_seq, client_message_id);
CREATE TABLE transcript_sessions (view_seq, ordinal, ...) WITHOUT ROWID, STRICT;
CREATE TABLE transcript_ticket_outcomes (view_seq, request_view_id, request_ordinal,
  ordinal, ...) WITHOUT ROWID, STRICT;
CREATE TABLE transcript_preamble_boundaries (view_seq, boundary_kind, ownership_epoch,
  ordinal, selection_revision, ...) WITHOUT ROWID, STRICT;
CREATE TABLE transcript_activity_markers (view_seq, ordinal, outcome, ...)
  WITHOUT ROWID, STRICT;
CREATE TABLE ledger_migration_receipt (...) STRICT;
CREATE TRIGGER transcript_view_storage_cleanup AFTER DELETE ON transcript_views ...;
```

- `transcript_views` is the sole current-view authority: the partial unique
  index permits at most one `current` view. An established database has
  exactly one; a brand-new empty database is the sole zero-current case.
  There is no `meta` or pointer table, no pointer file, and no `retained`
  status — the reload cutover demotes the replaced view to `staging`, and its
  rows are then deleted in bounded transactions (section 11). `view_seq` is an
  `AUTOINCREMENT` key, so a new view never reuses the row ID range of a
  deleted one.
- For each view, sealed blocks partition `[1 ..= sealed_through]` with no gap
  or overlap and the hot tail holds the rest, so the newest rows are always in
  the tail. A block holds at most 64 rows or 512 KiB of encoded rows (kind,
  timestamp, client message ID, payload and their length prefixes); a single
  larger row seals alone. Its payload is one self-contained zstd level 3 frame
  with a checksum, its content size and no dictionary, wrapping a versioned
  layout of length-prefixed kind, timestamp, client message ID and payload
  bytes per row (`crates/garcon-ledger/src/blocks.rs`). Before allocating, a
  read refuses a frame that does not record its content size, a recorded
  `raw_bytes` that differs from it, and a `raw_bytes` no valid block can have
  (512 KiB plus the layout header for several rows, SQLite's 1 GB value limit
  for one). A damaged block, a size or range mismatch, and any gap or overlap
  between blocks, between blocks and the tail, or inside the tail fail as an
  undecodable row and fence reads, in either scan direction, including a
  bounded scan whose range ends before rows that exist above it. A cold open,
  and the end of every staging pass before its view can be promoted, validate
  the layout once off the loop: one ordered pass over the view's block extents
  (metadata only, so its cost grows with the number of blocks, never with
  payloads) rejects any gap or overlap, the final block's frame must hold
  exactly the rows its extent claims, and the hot tail must start immediately
  after the sealed prefix and contain exactly one row per remaining ordinal.
  An invalid layout is refused before any page or point read and before
  the append head is seeded, so a sealed ordinal is
  never reissued. Warm reads and appends keep the cheap head check and never
  decompress for it. Block reads select extent metadata first and fetch a block's
  payload only when the request needs its rows; a skipped single-row block's
  kind is read through an incremental blob read capped at one zstd block of
  compressed input (128 KiB plus the frame and block headers) with the
  writer's 2 MiB window limit, and fails closed when the kind is not within
  that budget.
- The lookup tables are written in the transaction that appends the row:
  every client message ID (submission idempotency, with the same
  `SQLITE_CONSTRAINT_UNIQUE` on a duplicate), every `session` row, every
  ticket-command outcome with a string request view and an integral request
  ordinal, every preamble boundary proof, and a run-outcome marker for every
  `user-input`, provider `user-message` and `run-ended` row. The view's
  `last_provider_activity_*` columns record the newest provider-activity row.
  Facts are derived from the typed row data with the same predicates the
  version 3 `json_extract` queries used, and a parity test checks each query
  against that SQL on the same rows. The current session, a submission, a
  ticket outcome and a boundary proof use indexed lookups and decode at
  most one block to validate a hit. Selection revisions are filtered within
  the ownership epoch. The provider watermark is a column read, and
  `last_run_outcome` is one indexed marker query at any watermark.
- Deleting a view row deletes the view's remaining rows and blocks through the
  trigger. Every such delete either runs off the loop (open-time and
  close-time abandoned-staging cleanup) or follows bounded batch deletes that
  leave nothing for the trigger (the staging discard of a replaced view).
- `PRAGMA user_version` is set at creation and validated at every open;
  schema migrations run lazily and transactionally at open.
- The canonical durable row address is `(transcriptViewId, ordinal)`;
  there is no `rowUuid` and no imported-row origin provenance. If future
  diagnostics ever need origin provenance, its only valid
  non-load-bearing form is `{sourceChatId, sourceViewId, ordinal}` — it
  may never become a lookup dependency or second identity.
- `next_ordinal` is not persisted. A cold open seeds the serialized append
  path's in-memory next ordinal from the validated layout: off the loop, it
  scans every block extent of the current view, peeks at the final block's
  frame and counts the hot tail, then the append path advances the ordinal
  in memory. The tail aggregate also seeds idle maintenance. Layout validation
  scales with block count and hot-tail length. A pending dual-file migration
  can additionally require a full view scan (section 4.2.2).
  A durable counter would be a second source of truth and
  is added only if measurement ever justifies it.
- Creating a staging view refuses, in the transaction that creates it, a view
  sequence whose packed row or block range is already occupied, and the last
  staging batch requires the validated head to end exactly where its batches
  did, so a seed or replacement never publishes rows it was not given.
- Work proportional to a whole view never runs as one synchronous pass.
  Managed staging and seeding batches stop at 500 rows or 2 MiB of UTF-8
  payload, and whole-view read pages at 1,000 rows or 4 MiB. A single larger
  row travels alone to guarantee progress. Deletion removes at most
  2,000 tail rows and 32 blocks per transaction, with an
  event-loop turn between steps. Only a view's promotion to `current` is the
  atomic step readers observe. A generation counter fences each multi-step
  operation, so one abandoned by chat close or deletion cannot recreate the
  chat directory or promote its view.

#### 4.2.1 Legacy version 3 schema

A legacy `ledger.sqlite` keeps one uncompressed `WITHOUT ROWID`
`transcript_rows (view_id, ordinal, kind, at, client_message_id,
payload_json)` table with a partial unique submission index, a session index
and a `json_extract` ticket-outcome index. It is read through the same
read folds with its original SQL: paged scans, the `INDEXED BY` session
lookup, and the paged backward `last_run_outcome` scan on the read-only
activity worker. It is never appended to.

#### 4.2.2 Legacy migration

`LedgerMigration` (`crates/garcon-ledger/src/migration.rs`) is the installed
`LegacyLedgerUpgrade`. It rewrites each legacy chat as `ledger-v4.sqlite` and
removes `ledger.sqlite` only after a verified, durable replacement exists. It
uses the chat's `Migrate` checkout to recover the source, run any necessary
index upgrade and perform a `wal_checkpoint(TRUNCATE)` that must report no
busy frames, so the rows it reads include every committed WAL frame.
Migration never edits legacy rows or views.

Migration and recovery remove redundant legacy ledgers with their sidecars
and generated temporaries. Cutover can withdraw its own unconfirmed link
after checking its identity. It never deletes, replaces or overwrites a
pre-existing non-empty `ledger-v4.sqlite`. It can clear a zero-byte
`ledger-v4.sqlite` with an empty WAL and rollback
journal, which dispatch already treats as absent; under the `Migrate`
checkout, sidecar removal is synced before the placeholder is unlinked, and
the directory is synced again. Publication needs a clean final name: no main
file other than that placeholder, and no WAL, SHM or rollback journal even
when the main file is absent. Unexplained files there are kept, the legacy file stays, and the
chat is reported as a destination conflict. Every destructive decision is made
and carried out inside one `Migrate` custody section, from evidence gathered
in that section. The threat model is a crash or power loss at any point, this
process's own concurrent work, state left by earlier crashes or steps, and
corruption a cheap check can detect; another process writing ledger files
while the controller holds the workspace lease is out of scope beyond the
generation checks.

1. **Prepare**, under the `Migrate` checkout, which retires the chat's passive
   checkpoints, activity readers and cached connection, and refuses while the
   opener still holds a connection that failed to close. A reservation still
   waiting behind a pin or an open is cancelled and unwound when migration is
   cancelled or closed. Prepare sweeps stale temporaries whose names match the
   generated `ledger-v4.sqlite.tmp.<uuid>` grammar, with their sidecars,
   recovers the WAL, and records the source
   generation: directory and file identity, size, modification time when
   available and up to 100 header bytes. Unix uses device and inode and
   additionally records change time. Windows uses volume serial and file
   index. In both cases the WAL and rollback journal must be empty.
2. **Build and verify** on the `ledger-migration` thread with no controller
   lock: reject a legacy file whose rows belong to no recorded view, or that
   has rows other than those of recorded staging views but no current view.
   A current view's content start must be between 1 and its physical head
   plus one, including an empty current view. Then
   stream the current view through `LegacyLedgerReader` into an
   exclusively created temporary file in the existing chat directory with
   `LedgerV4BulkWriter`, copying every stored row byte for byte; write
   `ledger_migration_receipt` (view, row count, SHA-256 over stored bytes and
   decoded rows); checkpoint, close and fsync; then verify through new
   read-only connections that never checkpoint on close: `integrity_check`,
   the receipt, contiguous ordinals, the digest, exact equality of the
   session, provider-activity, submission, ticket-outcome, preamble-boundary
   and activity-marker sets in both directions, and the run outcome after each
   marker. Rows the v4 reader cannot read back, such as an ordinal hole, are a
   parity mismatch. An empty legacy file migrates the same way, to a ledger
   with no view and a receipt with an empty view id. The thread records a
   SHA-256 of the temporary file once its connections are closed, and it never
   links or unlinks a published name, nor removes a temporary name whose
   exclusive creation failed. Background work keeps its duty cycle and pauses
   for live turns through every verification step and the file hash, which is
   cancellable between chunks; on-demand work is unpaced.
3. **Cutover**, under the `Migrate` checkout again: rehash the temporary file,
   confirm the source generation, claim a clean final name, and publish by
   hard-linking the file to `ledger-v4.sqlite`, which fails rather than
   replace an existing file. Then fsync the directory. A real sync error
   withdraws the link and fails the attempt with the legacy file still
   authoritative. Only `EINVAL`, `ENOTSUP` and `EOPNOTSUPP` on Unix, and
   invalid-function, not-supported and access denied while flushing an
   already open directory handle on Windows, mean directory sync is
   unsupported; that is logged once per process and treated as durable.
   Reject a nonempty WAL or rollback journal at the final name. Open the
   published file on a fresh read-only connection and confirm the verified
   receipt, view layout and row count. Rehash the published file against
   the verified SHA-256. On mismatch keep the legacy ledger, report the
   chat and withdraw the link only if its identity and sidecars allow it.
   Remove the temporary name. Immediately before retiring the legacy ledger,
   re-stat the published file's identity and
   the legacy generation: a replaced publication is reported and nothing is
   unlinked, and a changed legacy file withdraws the publication and counts as
   a source change. If the temporary name could not be removed, keep the
   legacy ledger so recovery can sweep the alias. Otherwise remove the legacy
   WAL, SHM, rollback journal and database, then fsync the directory. A failed
   legacy removal leaves both files;
   `ledger-v4.sqlite` is already authoritative and recovery finishes the job.
   Every other cutover outcome removes the temporary file.

A startup scan, after a grace delay and on a blocking thread, unlinks nothing:
it sorts and deduplicates the chats holding both files (recovery first) and the
rest (largest first), and the loop admits them in batches of 256 and walks busy
candidates in batches of 256 per turn. Recovery runs entirely under custody
and syncs the directory before validating the files. It removes
`ledger.sqlite` only when `ledger-v4.sqlite` passes `quick_check`
and carries a receipt, the legacy row digest recomputed now (with the same row
ownership rules as the build) equals the receipt's, and the published current
view passes the managed cold-open layout validation and is either a different,
replaced view or the receipt's view whose first receipt-count rows hash to
the same digest. The receipt view's content boundary cannot regress.
Lookup facts and the provider watermark must match the entire current view,
including later appends or a replacement view. If the receipt names a view
but there is no current view, recovery keeps both files. Recovery rechecks
the published file's identity and the legacy generation before unlinking
the source.

Before cleaning up staging views or admitting reads and writes, cold open
rejects an invalid boundary or a missing current view when the receipt
names one, even without a legacy copy. With both files present, it checks
the same-view prefix and the full current view's facts and watermark
without waiting for the startup scan. Valid later appends and view
replacements remain usable.

Only an observed divergence between source and target is a parity mismatch,
which halts all migration for the process; a parity result while the source
moved is a source change, and so is apparent source corruption while the legacy
generation moved. Source corruption and destination conflicts skip that chat.
`SQLITE_FULL` and
`ENOSPC` pause migration for low disk. Every other SQLite or I/O error, a
failed `integrity_check` on the built file included, is transient: a source
change or transient failure is retried once in the background and then left
for an explicit request, which can always try again. A failed
`integrity_check` also logs a distinct storage alert. An on-demand request
moves its chat ahead of background work and logs a line with the chat id and
size when the legacy ledger is 128 MiB or larger. A write that needs a legacy
ledger upgraded when the upgrade cannot run fails as `TRANSCRIPT_UNAVAILABLE`
without fencing reads: permanent refusals return a non-retryable `422` and
temporary refusals return a retryable `503`. Releasing a chat for deletion
never requeues it, and its release resolves only after the current item has
returned, or in close after the driver and worker are joined. Progress totals
equal migrated plus skipped plus failed. A parity halt counts abandoned
migrations as skipped and does not announce completion. Closing the migration is the first
step of ledger retirement on every exit path.
Migration publishes no rows or views, so commit consumers, including the
derived search index, see no change.

### 4.3 Writes, durability, and paging

- One producer event or core-originated row group is one SQLite
  transaction, executed synchronously inside the append call; no ledger
  transaction spans an `await`. Acceptance and durability are the same
  point (L3); broadcast follows commit through the per-chat server-event
  queue.
- Commit an immediate input or steer before provider dispatch/delivery,
  and a dequeued input before its dispatch (L4).
- WAL with `synchronous=NORMAL` is the default; `FULL` may be deployment
  configuration. NORMAL preserves complete process-crash recovery —
  commits reach the OS regardless of fsync — but recent commits may be
  lost on OS or power failure. That window is within the accepted-loss
  posture (section 16). Commit latency is rationale-level fast, but WAL
  auto-checkpoints or a slow filesystem can occasionally stall a
  callback; that is an accepted operational stall, not a buffering
  justification.
- A warm append inserts its rows into the hot tail and its lookup facts in the
  same transaction and does no compression on the loop. Sealing and space
  reclamation run as idle maintenance off the loop: once a chat has had no
  pin for five seconds, counted from the later of its last use and the drop of
  its last pin, and its tail holds 64 rows or 512 KiB, or its freelist exceeds
  64 pages, a `Maintain` checkout moves the writer to the blocking pool. The
  step runs with the off-loop busy timeout, plans from a bounded prefix of the
  tail (at most 8 blocks of rows plus one row of lookahead), seals at most 8
  complete blocks, runs `PRAGMA incremental_vacuum(1024)` while any page is
  free, updates the tail figures by the rows and bytes it sealed, restores the
  warm pragmas and returns the writer with its resend cache unchanged. Off-loop
  staging batches refresh only the freelist, promotions recompute the new
  view's bounded tail, so a deleted view makes its chat due without a separate
  signal, and a step that started above 1,024 free pages asks for another step
  even when the remainder is below the threshold. Steps repeat while the chat
  stays idle, and every cold open recomputes the tail and freelist, so
  reclamation converges after a restart or eviction. A step that rolls back
  cleanly (for example on a busy lock or a full disk) suspends maintenance for
  that writer until it reopens instead of fencing the chat; only corruption, a
  rollback failure, a panic, an open transaction or a failed pragma restore
  fences it. A step that seals and frees nothing while still due, which happens
  on a file not in incremental auto-vacuum mode (reported at open), is logged
  once and suspended the same way. One predicate decides whether a chat is
  maintainable for the candidate, the checkout and idle eviction, and excludes
  write-fenced and open-failed chats; every idle writer counts toward the
  cache size, and eviction takes the oldest idle writer without due
  maintenance before the oldest due one. A pinned chat, including one with an
  active run, is never maintained, and a synchronous publish that finds the
  writer checked out takes the same cold path as during idle eviction.
- The WAL of a chat that stays resident is reclaimed by the same checkout:
  after the seal transaction and the vacuum step, when the WAL file is larger
  than 4 MiB, the step attempts one `PRAGMA wal_checkpoint(TRUNCATE)` with
  `busy_timeout = 0`. A reader holding a snapshot makes it report busy, the
  WAL stays as it is and the checkout returns the writer without waiting; a
  failure is logged and does not fence the chat. A completed truncation resets
  the passive-checkpoint counters. No serving writer sets
  `journal_size_limit`: the WAL-restart commit would truncate the file
  synchronously on the loop, which a one-row append measured at 53 ms while
  shrinking a 272 MB WAL. Idle eviction runs the same truncate
  (`try_truncate_wal`) at close, so a chat evicted while its maintenance is due
  still has its WAL emptied; the two never overlap because each holds the
  chat's exclusive checkout.
- Discarding a staged or replaced view deletes its tail rows, blocks and
  lookup facts in bounded batches (2,000 rows, 32 blocks and 2,000 facts per
  transaction) before the view row, so the final delete cascades nothing. The
  same bounded drain runs for abandoned staging views at cold open and on a
  discarding close.
- A read on the loop decodes only the blocks its range overlaps: a point lookup
  decodes at most one block, and a page of up to 1,000 rows decodes its own
  rows plus at most one partial block (63 rows or 512 KiB) at each end. An
  anchor batch stops as soon as it accepts its last row, before opening the
  next block. Preview edges filter tail payloads by size in SQL, read only the
  row kind from a single-row block whose recorded row size exceeds the preview
  limit (to keep the first omitted ordinal), and scan overlapping head and
  tail ranges once.
- Exactly one `wal_checkpoint(FULL)` is protocol-significant: after the
  outgoing sink is closed, immediately before fsyncing the separate
  ownership-journal handoff decision (12.1). Handoff must verify the
  checkpoint completed — zero busy frames, all frames checkpointed —
  before writing the decision; an incomplete checkpoint leaves the
  operation pre-decision. It protects the sole cross-store dependency:
  the fsynced decision must not survive a power loss that the ledger
  prefix it depends on does not. No other checkpoint is protocol; the
  passive checkpoints and best-effort truncation on eviction are
  housekeeping to limit WAL growth.
- Raw HTTP history paging (`GET /api/v1/chats/messages`) reads one bounded
  raw-ordinal page per request. V4 traverses the hot tail and sealed blocks;
  legacy uses the `(view_id, ordinal)` primary key. There is no offset,
  presentation-sized scan loop, or sidecar index. The request `limit` is a
  raw-row budget, not a promise to return that many rendered messages. The
  newest legacy page is
  `SELECT ... WHERE view_id = ? ORDER BY ordinal DESC LIMIT ?`; older pages
  are `SELECT ... WHERE view_id = ? AND ordinal < ? ORDER BY ordinal DESC
  LIMIT ?`. An expected `transcriptViewId` is checked before the high-watermark
  read or query.
- Define `effectiveBefore = min(request.beforeOrdinal ?? lastOrdinal + 1,
  lastOrdinal + 1)`. The query reads rows with `ordinal < effectiveBefore`.
  `pageNewestOrdinal` is the inclusive raw interval ceiling,
  `effectiveBefore - 1` (zero for an empty interval), even when no message is
  presented. `pageOldestOrdinal` is the first presented ordinal in ascending
  response order, or zero when none are presented. `nextBeforeOrdinal` equals
  the oldest raw ordinal returned when that ordinal is greater than one;
  otherwise it is null. Dense ordinals make that continuation derivable from
  the same query, so no second existence query is allowed.
- Presentation filters that one raw batch once. A lifecycle-only batch may
  therefore return zero messages and a non-null `nextBeforeOrdinal`. `hasMore`
  is true exactly when that continuation is non-null. The client validates
  strict progress and follows the raw ordinal until it has enough visible rows
  or reaches null; a hidden run may require several bounded requests. This
  keeps all addressing in the existing `(transcriptViewId, ordinal)` space and
  bounds server work independently of transcript length. The backward resend
  scan (7.2) walks the same key order.
- Combined history (`POST /api/v1/chats/combined-messages`) counts individual
  user/assistant anchors, with a normal browser target of 100 and maximum request
  budget of 200. A response includes all public rows through the next excluded
  anchor or the captured history edge, not server-created groups. Neither raw
  rows nor payload bytes impose a response cutoff. Synchronous primary-key
  batches admit at most 200 raw rows, checking `EventLoopSteps.due` after each
  row; `next()` runs outside the read fence. Internal boundaries never produce
  HTTP `partial`. The producer returns `complete` at an excluded anchor or
  `exhausted` at the fixed edge. Generic partial-contract support is retained.
  Queries keep the original watermark; returned `lastOrdinal` keeps the
  pre-scan head. Each batch reacquires and checks the current view without
  recreating deleted storage. Chat/store close, shutdown and abort abandon the
  read outside the corruption fence. Decode, adjacency and query failures fence
  only that chat and never return a collected prefix. Projection and JSON
  serialization remain synchronous; response memory and latency are accepted
  interval-sized costs. Anchor-only/lazy payloads require workload evidence.
- Submission idempotency uses the `transcript_submission` unique index on
  `transcript_submissions` (a partial index on legacy rows) plus canonical
  payload comparison on conflict: an insert that
  conflicts re-reads the existing row; an identical user submission returns
  and never re-dispatches, while an identical presentation-only chat row
  returns the same ordinal and broadcasts nothing. A changed payload or a
  cross-kind ID collision is the typed conflict. There is no index rebuild at
  open.

### 4.4 Execution model, operations, and failure handling

- The Rust ledger keeps bounded reads and committed warm writes on the
  controller loop. Cold opens, cleanup, sealing, checkpoints, migration and
  close run off the loop. See [the storage boundaries](rust/EVENT-LOOP.md).
- SQLite WAL recovery is normal startup behavior. There are no
  clean-shutdown markers and no routine `quick_check`; corruption
  surfaces lazily as `SQLITE_CORRUPT` (or another ledger failure) on
  open or query and fences that chat only (L11). Migration verifies a newly
  built ledger with `integrity_check`; dual-file recovery uses `quick_check`.
- A commit failure or unknown commit outcome means no broadcast and the
  chat's ledger fences for writes; the producer holds nothing, and
  whatever the fence loses falls under accepted loss 1 (section 16).
  If a producer publication or terminal write fails during a run, core closes
  that producer, aborts its execution best-effort, and reports a process-only
  storage failure through the ordered chat lifecycle path. This releases
  execution ownership and pending permission controls without claiming a
  committed terminal row. The write fence remains; neither later input nor
  queued work may dispatch through it. No terminal row is synthesized on restart.
- Live backups use SQLite's backup API or `VACUUM INTO`; copying only
  `ledger-v4.sqlite` while the WAL may contain commits is not a valid
  backup.
- The durable ledger is paged from disk. The selected chat may hold an
  expanded active interval without mutation-time trimming. With combined tool
  use enabled, the browser parks the transcript data and semantic reading
  target for a recently inactive `(surfaceId, chatId)` window, not its panel,
  DOM, or virtual measurements. Up to four parked windows share limits of
  8,000 messages and 24 MiB of estimated payload. Whole-window eviction does
  not trim a retained interval down to a misleading tool-only tail. Collapsing
  a tool run changes only presentation; each member retains its distinct
  view-qualified ordinal address and returns as an individual row on expansion.
  Parked windows receive background commits and ordered reconnect replay.
  Activation validates the chat, view, and cached frontier before restoring
  the loaded interval. Disabling combination, view replacement, stale
  continuity, chat deletion, permanent surface removal, and root teardown
  discard parked state.
  A manual transcript Reload has no old parked state to restore. With
  combination disabled, or after a cache miss, switch-time restoration still
  uses the bounded recent cache.
  That cache persists the raw earlier-page continuation independently of its
  oldest visible ordinal, so an all-hidden page remains resumable. Evicting
  memory never truncates the ledger: older rows remain pageable.
- One browser loader plans pages for both display modes. With tool grouping
  off, it normally follows raw history pages until it has 50 visible messages
  or reaches the history edge. With grouping on, it normally requests 100
  anchors in one response. An initially underfilled feed with collapsed tool
  groups starts measured refill after its activation snapshot settles.
  There is no automatic-demand counter. Measured coverage, user intent, native scrolling,
  visibility and operation ownership gate further demands and publication.
  Recent raw-cache restoration may seed an anchor top-up; that is separate from
  an HTTP continuation.

## 5. Producer Boundary

### 5.1 The sink

Core owns one producer sink per active chat, bound to its current view.
An integration captures an instance-scoped binding routed to this exact object:

```ts
interface AgentProducerSink {
  // Synchronously validates closure state and event shape,
  // canonicalizes the event into a core-owned immutable envelope,
  // assigns ordinals, and commits the transaction before returning.
  // Broadcast follows commit through the per-chat server-event queue.
  // Throws SinkClosedError once closed.
  publish(event: ProducerEvent): void;
}
```

The open sink is the controller fence. The transport binding is an ephemeral
capability scoped to executor, runtime and integration, not another ledger identity. Core
closes the sink at in-place handoff, manual reload, chat deletion, and
shutdown; a closed sink rejects synchronously, and core may additionally
verify object identity against the chat's single active sink. Old-owner
or pre-reload callbacks hold only a closed object. Sinks do not survive
restart. `runId` is ephemeral correlation metadata on `run-ended`, permission,
and producer notice events only — never ledger identity and never present on
stored content, notice, or session rows.

A runtime never looks a sink up. Its integration hands it a publisher closing
over one registered binding. Transport notifications carry that binding, not
a chat ID used to discover the latest sink. An operation that
outlives the transcript it was started against keeps publishing at its
own closed sink and has no mechanism to discover the replacement, which
is what makes possession the fence rather than a claim about it.

The publisher is captured on the concrete turn, request, or callback
object when that object is created, never resolved when an event
arrives. A runtime whose provider multiplexes one process-wide stream -
OpenCode's global event stream - demultiplexes on the provider's own
immutable operation identity. A runtime whose provider gives each operation
its own client and process - Codex's app-server wiring - applies the same rule
at its runtime dispatch boundary: the operation's immutable identity selects
only its captured publisher. In both topologies that identity is a turn id
rather than a session id, because a session id survives the reload that
replaces the view and would reintroduce the same overwrite one layer down.
Deriving a publisher from the current chat, the current session, or the
operation that happens to be latest is the defect this rule exists to prevent,
so an event the provider does not name is logged and dropped rather than
attributed. Content flushed after a turn ends is named too: section 6 admits
it, and the provider knows which turn produced it even when Garcon's own run
has ended. Where a provider drops that name on the way out - Codex's turn-item
ledger did - the fix belongs at that emitter, not in a fallback that guesses.
A name is meaningful only inside the chat that issued it, so a route resolves
only when the name and the emitting chat agree.

The one display-only exception does not relax content routing: an integration
may attach a provider's session-scoped advisory to that session's sole active
turn and publish only a `notice` through the turn's captured publisher. Core's
active-`runId` check drops it after the turn ends, and the notice row enters no
conversational fold. The advisory cannot publish output, session state,
permissions, or a terminal on behalf of an unnamed operation.

A route retires when its provider event source can no longer emit, not
when its run ends: section 6 admits content after the terminal while the
sink is open, and discarding the route at `run-ended` would lose it.
Retirement is therefore an event, never a capacity limit - evicting a
route because newer ones exist would discard one whose source is still
live and whose sink is still open. A fresh session supersedes whatever
produced the chat before it, which is the observable point its routes
retire. State that outlives a single operation, such as the session
already published, belongs to the sink rather than to the operation, and
is read only while a publisher is being constructed.

```ts
interface AgentHistoryImport {
  load(request: {
    readonly chat: AgentChatReference;
    readonly signal: AbortSignal;
  }): AsyncIterable<readonly AgentImportedTranscriptRow[]>;
}

interface AgentIntegrationV5 {
  descriptor; settings; catalog; lifecycle; migration;   // unchanged
  execution: AgentExecution;    // start/steer/abort + admission;
                                  // failures are plain errors;
                                  // start() returns an opaque handle
  legacyHistoryImport: AgentHistoryImport | null;
                                  // pre-V5 history -> rows; adoption only
  nativeHistoryImport: AgentHistoryImport | null;
                                  // concrete native session -> rows; Reload and
                                  // materialized native-fork seed only;
                                  // null = no Reload
  nativeSessions: codec;          // encode/decode session refs
  nativeActivity: AgentNativeActivityProbe | null;  // drift check (10.2)
  forking: AgentNativeForkV5 | null;  // native-fidelity fork (12.3)
  steering;                      // unchanged nullable facet
}

interface AgentPermissionResponseCapability {
  readonly permissionOccurrenceId: string;
  respond(decision: PermissionDecisionPayload): Promise<void>;
}

type ProducerEvent =
  | { type: 'rows'; rows: ProducedRow[] }
  | { type: 'session'; session: EstablishedSession }
  | { type: 'notice'; runId: string; content: string; title?: string }
  | { type: 'permission'; runId: string;
      lifecycle: Extract<PermissionLifecycle, { kind: 'requested' }>;
      decision: AgentPermissionResponseCapability }
  | { type: 'permission'; runId: string;
      lifecycle: Exclude<PermissionLifecycle, { kind: 'requested' | 'resolved' }>;
      decision?: never }
  | { type: 'run-ended'; runId: string;
      outcome: 'finished' | 'failed' | 'interrupted';
      error?: { code: string; message?: string } };

interface ProducedRow {
  readonly message: ChatMessage;
  readonly providerMeta?: JsonObject;
}
```

Every integration declares both history-import facets explicitly; there is no
`legacyHistoryImport ?? nativeHistoryImport` fallback. Both emit the same
normalized row stream, but each facet carries its own invocation occasion. The
facet objects may be thin wrappers over one provider-owned source and
translation implementation; reference equality is not a contract. For
`legacyHistoryImport`, completing normally with no rows means the supported
migration source was positively determined absent or validly contained no
importable rows; inability to discover, open, read, parse, convert, sanitize,
or finish iterating a possible supported source throws. Genesis adoption propagates that
failure and creates no current view. A later open retries. For
`nativeHistoryImport`, the concrete session selected by Reload or a
native-fidelity target seed is required: missing or NotFound, unreadable,
unparseable, unconvertible, unsanitizable, or incomplete native evidence
throws. Only a
successfully opened native session that validly contains no importable rows may
complete empty. Reload then preserves its current view on failure, and a failed
native-fidelity seed remains fatal to the target fork.

This is the entire provider surface for transcripts: translate what the
provider did into rows, optionally surface a nonblank active-run display-only
advisory, and publish in observation order. The notice arm is not a generic
provider-status or retry-control protocol. There is no producer-event identity,
no ordering obligation beyond observation order, no provider durability
obligation, no delivery claim, and no producer acceptance-capacity protocol.
HTTP pages and WebSocket replay frames have independent bounded transport
contracts.
Provider-level redelivery may be deduplicated at the adapter edge when a
real provider identity exists (Claude uuids, Codex item ids, OpenCode
part ids); otherwise a duplicate is an honest additional immutable
occurrence.

### 5.2 Acceptance semantics

Controller sink `publish()` is the event's acceptance point, and acceptance
is durability. Worker emission is only transport handoff:

- Validation is synchronous: closure state and event shape. An event
  offered to a closed sink rejects synchronously, and so does an event
  offered while the chat's ledger is fenced. Producers must absorb both
  rejections at the boundary where provider events are dispatched. A
  rejection that escapes that boundary can fail another session in the same
  runtime or another chat sharing the provider stream, breaking the per-chat
  fencing L11 promises. The dropped event is the accepted at-most-once loss,
  logged and not retried.
- Acceptance snapshots: core canonicalizes the event into a core-owned
  immutable envelope; later mutation of the caller's object has no
  effect.
- The commit executes inside `publish()` before it returns; observed
  order is the order synchronous mutation calls begin on the event loop,
  and no ledger transaction spans an `await`, so no lock or race
  protocol exists between publishes, core appends, and `close()`.
- Broadcast is not part of `publish()`: after commit, the row broadcast
  enters the existing per-chat server-event queue, preserving commit
  order and the established chat-messages-before-terminal-derived-state
  contract. A crash before broadcast is harmless; reconnect reads the
  committed rows.
- The controller ledger does not buffer. A remote worker's producer relay
  retains the events it emitted until the controller acknowledges
  receiving them, and replays the unacknowledged suffix, paced by the
  session queue, to a replacement session that resumes the binding within
  the reconnect grace; the
  controller deduplicates replays by per-binding sequence number. Retained
  events are not ledger-accepted. Under the relay's retention budget the
  oldest row batches are dropped and reported as one gap notice (section
  16), and events still retained when the grace ends are discarded. There
  is no ledger flush or distributed publish/close protocol. The loss window
  is events the provider emitted that core had not yet handled at crash,
  plus the NORMAL power-loss window (4.3); a later active history load may
  surface newer native evidence where the provider persisted it, and manual
  reload is the remediation.
- Ordinary request validation (for example rejecting an absurdly
  oversized submission) may remain at the API boundary; it is not a
  transcript protocol.

### 5.3 Sink teardown

Ending a sink is one ordinary synchronous operation — `sink.close()` —
after which later publishes reject. There is nothing to drain and
nothing to flush. The flows differ only in their preconditions and
continuations:

- **In-place handoff** (12.1): acquire the existing per-chat execution
  reservation; require no active run with its `run-ended` committed and
  an empty future-turn queue for a promptless command, or the same unpaused
  queue head for a native queued handoff. Close the sink, run the verified
  checkpoint, then write the durable ownership decision.
- **Manual reload** (11): acquire the reservation; require no active run
  with its `run-ended` committed and an empty future-turn queue; close
  the sink; then stage. A staging failure issues a fresh sink bound to
  the unchanged current view.
- **Deletion of a live chat**: abort best-effort, close the sink, write
  the durable deletion decision, then clean up; queued entries are
  cleared, the connection is closed, and the chat directory is removed.
- **Shutdown**: close sinks; everything accepted is already committed.

The UI directs the user to run or remove queued entries before reload.
A busy composer pick waits for a message to carry it. Nothing is silently
cleared or retargeted.

## 6. Ordering and the Run Lifecycle

### 6.1 Synchronous application and runs

Core applies each chat's events in the order their synchronous appends
begin on the event loop. Session ordering is exactly this: a `session`
event is required before any provider output that depends on a newly
established native session, and nothing else. User input is accepted
before a new session may exist. A resumed turn may repeat the current
session row, as Shell and Notes do; Claude creates one only when it
reports a changed native session for the same agent session.

Run correlation is ordinary in-memory execution state — an ephemeral `runId`
held by the active execution, mandatory on `run-ended`, permission lifecycle,
and producer notice events and absent from stored rows:

- An accepted user interrupt immediately marks the current run stopped
  and appends `run-ended: interrupted` (`origin: 'core'`). Provider
  abort/kill is best-effort: core does not require confirmed process
  death and does not fence the chat when confirmation is unavailable.
- A `run-ended` whose `runId` names a stopped or unknown run is ignored
  and never stored; the current run cannot be stopped by a delayed old
  signal, and a new user dispatch creates a new `runId`.
- If the provider had already ended before the interrupt is processed,
  the interrupt is an idle no-op.
- A core-observed dispatch failure appends `run-ended: failed`
  (`origin: 'core'`), carrying the optional sanitized error detail so
  the reason survives restart.
- A nonblank producer notice commits only when its `runId` is still active.
  Core stores an ordinary display-only notice without run correlation; a blank
  or stale-run notice is ignored.
- Session facts carry no `runId` and are never rejected as stale-run
  lifecycle: a session established just before an interrupt still
  commits when its callback arrives, preserving the native ref that
  resume, the drift probe, and reload depend on. The closed sink is the
  only fence on session facts.

Late provider rows and session facts received after an interruption or after
another run began commit normally in observed order. Conversational provider
rows participate in every conversational fold and may interleave with later
output; provider errors remain presentation-only, and session facts remain
hidden authority. That is accepted. Late events cannot change processing state
(the `runId` rule) or make an old permission actionable (section 8).

The prior run's rows and its `run-ended` are committed before the
scheduler starts the next queued turn — with synchronous appends this is
the natural order, not a watermark protocol. If a commit fails, the chat
fences (L11). A crashed process leaves no `run-ended`; restart
synthesizes nothing, and the next submission simply starts a new run.

### 6.2 Session row as sole writer

`execution.start()` returns only an opaque execution handle for abort
routing; session metadata has exactly one durable source: the `session`
row (3.4). Applying a session event commits the row, updates the
in-memory registry cache, schedules the asynchronous registry file
flush, and broadcasts `ChatSessionCreatedMessage`. Opening a chat
repairs the registry cache from the authoritative row, closing the
commit-versus-flush crash window. There is no second value to validate
for agreement. [Runtime launch](../crates/garcon-execution/src/runtime_router/launch.rs)
does not write a second session-metadata record on start return. Startup fences
orphan provider processes.

## 7. Inputs and Resend

### 7.1 The queue/transcript boundary

The guarantee is durable before provider dispatch, not durable at send:

- An **immediate input** (starting a turn now) is validated under the
  ownership and pending-ownership fences, appended, and committed before
  provider dispatch. If its binding has a pending preamble boundary, core
  resolves the chat's saved selection against one current catalog snapshot
  in chat order, skipping unavailable references. It uses the canonical
  project path to expand `{{project_path}}`. It validates the exact composition,
  including target-chat expansion, size, and reserved-separator safety. A
  nonempty eligible set plus an otherwise-unhandled slash-leading input is rejected
  before admission and leaves the boundary armed; otherwise the input commits
  the boundary proof and consumes it exactly once. Each matched body expands
  the shared `{{chat_id}}` token to this target chat ID before prefix framing;
  `\{{chat_id}}` becomes literal and unsupported variables remain unchanged.
- A **steer** is appended and committed before delivery to the running
  provider is attempted. A steer initially sends only its own content;
  it is an ordinary prior `user-input` if a later turn performs the
  fold. A turn whose provider cannot take steering input yet, because it
  has not started the turn's input, refuses a steer before it is appended.
- A **pending steer** is a steer the running turn cannot take yet, held as a
  queue entry of kind `steer` instead of being refused. The browser asks for
  this; the CLI's `--allow-steer` does not. Pending steers precede future-turn
  entries and keep their order, and a new steer waits behind earlier ones.
  While a turn is active and the queue is not paused, the steer at the head is
  delivered into that turn as soon as its run reports that it can take
  steering input, and is appended then like any steer. With no turn running,
  the drain dequeues it as the next turn's ordinary input. A queued message's
  Steer action can select any queued text message by ID, guarded by its content
  and queue-order revisions. It consumes only the selected message on delivery;
  other future-turn entries retain their relative order. When the turn cannot
  take it yet, or another steer is pending, the selected message becomes a
  pending steer after the last existing pending steer, or before future-turn
  entries when no steer is pending. Dragged guidance retains its queue position
  when newer guidance is added.
  Repositioning it increments the queue-order revision. Automatic delivery still
  reserves only the queue head. An agent known to lack steering refuses a pending steer. While the
  chat's executor has not reported the agent, as before a remote executor
  first connects, the steer waits instead, and it runs as the next turn if the
  agent turns out to lack steering. Like the rest of the queue, pending steers
  are not rows, and restart loses them.
- A **chat-ID discovery control input** is server-originated rather than a user
  submission. It creates no `user-input` row and does not participate in resend,
  queueing, or command idempotency. Core captures a steering target once and
  uses it only when its turn identity equals the marker's emitting run. It
  attempts that steer once. Accepted delivery finishes; ambiguous delivery and
  unexpected failures stop without fallback. A definitive unavailable,
  changed, non-steerable, unsupported, or confirmed-not-sent result waits for
  that exact attempt to settle, then makes one direct server-control
  reservation. A missing or mismatched emitting target goes directly to that
  reservation without steering a successor. The direct route uses ordinary
  execution ownership, deletion/drain/queue/pause checks, and background
  lifecycle, but sends only the disclosure envelope and admits no transcript
  input. Contention fails immediately: there is no retry, route watch,
  successor retarget, or queue entry. Acceptance of either route immediately
  appends one outcome notice; provider completion is not part of discovery and
  any later failure uses the ordinary provider/run error path.
  The direct route registers its control-turn identity before provider
  dispatch. A conversational `user-input` committed after that reservation
  lifts suppression for markers correlated to that turn; uncorrelated markers
  remain suppressed until view replacement or deletion. Outside the per-chat
  in-flight delivery gate, a marker correlated to a different run remains eligible. This
  conservative recursion fence may drop an independent uncorrelated request
  rather than recursively dispatching a control turn's late output. After a
  delivery settles, a later marker from the same emitting run is eligible
  again; run identity is not a request-deduplication key.
- A **future-turn queued input** remains only in the process-ephemeral
  queue, indexed by `clientMessageId`. It is not a transcript row.
  Dequeue is one synchronous block: commit the `user-input` row (the
  submission unique index is part of the same transaction), remove the
  queue entry, then dispatch — nothing can interleave between those
  steps, so a retry can never observe neither or both identities. On
  commit failure the entry stays queued while the chat fences. Removing
  a still-queued entry only removes it from the queue. Restart
  intentionally loses queued entries and does not reconstruct them or
  mark them.
- A queued input may carry attachments. Their payloads stay with the
  process-ephemeral entry and become the `user-input` row's attachments
  at dequeue; public queue state carries only their names and MIME
  types. Replacement edits text only, and a queued entry with
  attachments cannot steer. Enqueue checks attachment support against
  the chat's current selection, and dequeue checks it again inside the
  admission block. A rejected check aborts the dequeue uncommitted and
  pauses the queue on that entry, so the attachments are never dropped
  or sent to a selection that cannot accept them.

Direct admission and queued dequeue share the selection/admission lock with
selection Save. A direct input observes either the old selection before Save or
the new selection after the update-notice attempt. Queue draining takes the
same lock around dequeue plus synchronous admission, so a queued entry waits
rather than disappearing or being permanently paused. A slash-blocked or
composition-invalid queued entry is consumed with its typed actionable turn
failure, leaves the boundary armed, and allows later entries to drain.

Submission is idempotent by `(chatId, transcriptViewId,
clientMessageId)`. The client generates `clientMessageId` once per
logical message and reuses it on retry. While the message is queued, the
queue index answers retries with the existing disposition; once it is a
ledger row, the submission unique index answers with the existing row.
The same ID with identical content and attachments is an idempotent
retry that returns the existing row and **never re-dispatches**: the
UUID deduplicates both the row and the command. A crash between commit
and dispatch is an accepted loss — the committed row renders with the
ordinary will-send-with-your-next-message affordance, and the next fresh
input's backward scan is the recovery path. The same ID with different
content is a typed conflict; a stale-view submission after manual reload
is rejected. `clientRequestId` remains process-ephemeral command
correlation. None of this is delivery tracking.

What the client shows beside its own optimistic row is not delivery
tracking either. The submitting request is in flight or it is not, and
that distinction lives entirely in the tab that made the call: it is
never sent, never stored, and gone on reload. It is worth showing because
losing connectivity mid-submit is otherwise indistinguishable from a slow
server, and the row it decorates is already ephemeral for the same
reason. The ledger keeps no counterpart, and an unanswered request stays
marked in flight rather than claiming an outcome nobody observed.

An immediate or dequeued dispatch is composed by one synchronous method
that commits the input row and computes the backward scan before
returning; no provider callback can interleave between insert and scan,
and dispatch consumes the returned immutable composition. For a matched
preamble boundary, that immutable composition also carries the rendered
private prefix. Core expands chat-ID tokens in matched catalog bodies, then
frames and receipts the exact result. Core resolves file mentions in visible authored input first,
then prepends the receipt-covered prefix once to the complete turn prompt.
The provider integration still receives one ordinary opaque prompt string;
the body never enters the ledger or any ledger-derived context fold. The
provider may retain that opaque prompt in its native execution history.

V4's prepare/commit/promotion admission transaction, active-lifetime
entries, and `input-not-sent` reset are deleted.

### 7.2 The resend fold

There is no delivery evidence, no marker, and no stored resend state.
The fold is a literal backward scan, run only for a turn-starting
submission or a dequeued entry, after the current input's row is
committed:

```ts
const prompt = [currentInput];

for (const row of precedingRowsNewestFirst) {
  if (row.kind === 'user-input') {
    prompt.unshift(row);
    continue;
  }

  if (row.kind === 'run-ended' && row.outcome === 'interrupted') {
    continue;
  }

  if (row.kind === 'provider-row' && row.message.type === 'error') {
    continue;
  }

  if (
    row.kind === 'provider-row' ||
    row.kind === 'permission-requested' ||
    row.kind === 'run-ended'
  ) {
    break;
  }

  // Notices, presentation-only errors, session metadata, and permission
  // bookkeeping do not affect the scan.
}
```

The current input appears exactly once, as the initializer. The scan collects
unanswered inputs back through any number of interruptions, notices, and
presentation-only errors, and stops at the first conversational provider
output, any `permission-requested` row (resolution rows are ignored by the scan,
so the boundary is the request itself, not its lifecycle state), or a run that
ended without interruption — a visible finish or failure is the user's cue to
decide for themselves. Collected inputs and their
attachments are combined into one prompt; the integration receives one
prompt. When starting a new native session, rows composed into the outgoing
prompt are excluded from the ledger-derived carried context supplied with it,
so they appear exactly once across that seed and prompt (section 9). A resumed
session instead uses provider-owned history; resend can duplicate content
already present there, as accepted in section 16.

Opting out is ephemeral: the composer shows the to-be-resent rows as
removable chips; removing a chip excludes that row from this composition
only. Restart resets chips and the scan re-collects the row —
duplication over omission, the chosen bias. An input the user declines
to resend remains ledger history and eligible for future context seeding
(section 9). Opt-out also does not remove an input the provider already stored
in native history; it is not a history edit.

No interruption row is inferred or appended after a restart. Explicit
user interruptions remain durable because they were appended when
accepted. A crash with no stored conversational provider output naturally
leaves the preceding user rows eligible for the next scan; a crash after
conversational output may not. That loss is accepted (section 16).

### 7.3 Presentation

Turn state renders from `run-ended` rows and live execution state; after
a crash the transcript simply ends and the chat is idle. Rows the next
scan would collect carry a "will be sent with your next message"
affordance whose removal is composer state ("Don't resend"), never a
ledger write. Resend affordances never show while a run is active.
Presentation-only notices and errors remain visible around those rows without
changing their resend eligibility.

V4's pending-input settlement machinery (`settledInputRequests`,
`nativelyBoundInputRequests`, delivery-status tracking, stop-cohort
native-binding proof) is deleted. What survives under that last name is
only the client's in-flight marker from 7.1, which crosses no boundary.

### 7.4 Preamble selection configuration

Existing-chat configuration uses `GET /api/v1/chats/preambles?chatId=...`
and `PUT /api/v1/chats/preambles`. The GET adopts and returns one coherent
current target containing chat/view identity, the normalized selection,
canonical chat project path, catalog revision, eligible `{id,title}` snapshots,
and unavailable `{id,reason}` references. The PUT is view-qualified,
revision-checked, limited to 32 KiB before JSON decoding, and idempotent by its
client message identity. A completed duplicate is checked before the expected
selection revision; changed identity reuse conflicts. An unchanged list
returns without composition validation, persistence, notice, invalidation, or
reapplication.

A changed Save holds the chat mutation lock followed by the selection/admission
lock, captures one catalog snapshot, validates the eligible selected-order
composition, and writes selection plus pending boundary to `chats.json`. It
then appends the idempotent update notice and schedules the body-free
`chat-preambles-invalidated {chatId, revision}` event behind committed-row
fanout on the per-chat server-event queue. A pre-rename registry failure leaves
the old selection. A post-rename durability ambiguity retains the candidate,
fences another Save until explicit reconciliation, and reports commit state as
unknown. A later notice failure reports that the selection committed and never
compensates it.

Pre-creation projection uses side-effect-free
`POST /api/v1/preambles/selection-preview`. Omitted IDs request current
server defaults for the canonical project path; present IDs project the exact
draft, including explicit empty and missing references. Actual creation repeats
omitted-default resolution. Browser state keeps defaults distinct from an
explicit draft, captures `{chatId, transcriptViewId}` before opening an
existing-chat editor, preserves dirty drafts across catalog management and
invalidation, refreshes loaded selection on reconnect, and uses one gated
click/Enter/shortcut submission path.

## 8. Permission History

Permission lifecycle is durable ledger history, not a transient-only
channel. Integrations emit provider-originated `permission-requested`,
`permission-cancelled`, and `permission-expired` events — with a
mandatory ephemeral `runId` for actionability correlation — on the
ordered stream; core appends `permission-resolved` itself after
`respondToPermission()` succeeds, which removes callback-ordering
requirements from every integration. All permission lifecycle rows,
including late ones, remain durable observed history; a late fact can
never become actionable for a different or current run.

The owning integration creates one globally unique
`permissionOccurrenceId` with `crypto.randomUUID()` when it creates the
concrete native permission occurrence. It stores that UUID with the native
request object, the concrete operation and publisher, and a response closure.
Requested and terminal lifecycle events reuse exactly that UUID. A
provider-native request ID may remain inside this integration-private object
and closure, but never crosses the producer, core, API, WebSocket, or browser
boundary. An event without its owning concrete operation cannot supply a
valid publisher or `runId`; it is dropped with a structured,
transcript-content-free
warning rather than assigned synthetic correlation or degraded into a
`provider-row`.

The durable detail contract is discriminated and typed:

```ts
type PermissionLifecycle =
  | { readonly kind: 'requested';
      readonly permissionOccurrenceId: string;
      readonly requestedTool: ToolUseChatMessage;
      readonly options: readonly AgentPermissionOption[] }
  | { readonly kind: 'resolved';
      readonly permissionOccurrenceId: string;
      readonly decision: PermissionDecisionPayload }
  | { readonly kind: 'cancelled';
      readonly permissionOccurrenceId: string;
      readonly reason: string | null }
  | { readonly kind: 'expired';
      readonly permissionOccurrenceId: string };
```

- A requested producer event carries its occurrence's
  `AgentPermissionResponseCapability`; terminal producer events carry no
  capability. The sink rejects the event unless the lifecycle and capability
  `permissionOccurrenceId` values are equal, then commits the requested row and
  registers that exact capability in ephemeral active state before returning.
  Possession of the capability is the authority. `permissionOccurrenceId`
  selects the fact to claim but grants no authority by itself.
- The client renders permission rows with specialized presentation and
  action handling. After restart, historical permission rows remain
  visible but are not actionable because no response capability survives.
  The response endpoint pre-claims the occurrence by
  `permissionOccurrenceId` only after checking the current
  `serverInstanceId`, current run correlation, and unresolved lifecycle
  state. Those checks reject stale or historical controls; they are not a
  second source of authority. Core invokes only the claimed occurrence's
  capability, releases the claim only after definite non-dispatch while still
  valid, and appends `permission-resolved` only after response succeeds.
  Ambiguous delivery retires actionability without a resolved row or retry.
- Ledger schema version 1 intentionally keeps the stored lifecycle JSON key
  `incarnation`. `crates/garcon-ledger/src/codec.rs` encodes
  `permissionOccurrenceId` as `incarnation` and decodes stored `incarnation`
  as `permissionOccurrenceId`; an old extra `requestId` is ignored. No other
  layer knows the durable spelling, no dual public field exists, and no
  schema migration or payload rewrite is required.
- Streaming partial permission UI remains ephemeral overlay; finalized
  lifecycle facts are durable.

## 9. Read Folds

Every core transcript read surface consumes the ledger through one explicit
row-kind matrix. "Conversational rows" below means `user-input` rows plus non-error
`provider-row` rows, in ordinal order. A provider `ErrorMessage` remains an
integration-owned `provider-row` for provenance and native activity but is
presentation-only in every consumer fold.

| Kind | Rendering | Search | Preview | Context seeding / carryover | Share snapshot | Export |
| --- | --- | --- | --- | --- | --- | --- |
| `user-input` | yes | yes | candidate | yes, excluding current-prompt rows | yes | yes |
| conversational `provider-row` | yes | yes | candidate | yes | yes | yes |
| error `provider-row` | yes | no | no | no | yes | yes |
| ledger-private `chat-id-request` notice | no | no | no | no | no | no |
| typed `preamble-application` notice | yes | no | no | no | yes | yes |
| typed `preamble-selection-changed` notice | yes | no | no | no | yes | yes |
| every other `notice` | yes | no | no | no | yes | yes |
| `agent-switch` | yes | no | no | no | yes | yes |
| permission rows | specialized | no | no | no | specialized | yes |
| `session` | no | no | no | no | no | support export only |
| `run-ended` | turn state only | no | no | no | no | yes |

The native-drift operational warning is outside this matrix. It is a transient
server event and enters no ledger page, replay, search result, preview, share,
model context, carryover, or export.

- **Rendering** shows conversational rows, public notices, provider errors,
  and specialized permission rows; the ledger-private chat-ID request notice
  is filtered at this shared server boundary. Typed Garcon Script notices
  render as the shared script messages with the audience redaction in 3.3.2.
  Turn state derives from `run-ended` rows and live execution state. Late
  content renders in observed order.
- **Search** indexes conversational content only, keyed
  `(chatId, transcriptViewId, ordinal)` with an appended-through
  watermark; normal appends index only the suffix; nothing is ever
  de-indexed within a live view. Commit notifications and view
  replacement enter the search worker in the same per-chat order, so
  deleting a replaced view's entries cannot be followed by a delayed
  old-view insert; the derived index may delete replaced views' entries,
  and query admission is current-view-qualified regardless.
  Index status is current-view/frontier-qualified: pending until
  acknowledgement, failed after terminal indexing rejection, and indexed
  after acknowledged repair, including valid views with no searchable rows.
  Enabled search maintenance enumerates the registry, probes current-view
  existence without creating a ledger, and sequentially invokes the sole
  genesis-adoption owner for every unadopted chat under the ingest duty-cycle
  pacer. Query admission reads only the controller's maintained view cache; it
  never opens, probes, or adopts a ledger. Search status reports the registry
  total and the indexed, pending, failed, and unindexed populations so partial
  coverage cannot appear complete. Each compiled query clause materializes at
  most the 10,000 newest matching FTS rows plus one successor probe. A
  successor sets `resultsTruncated`. All clauses also share 3.5 seconds from
  before reader acquisition. Staging is capped at one third of the remaining
  time and falls back when interrupted. Successful staging probes finish their
  writes with only cancellation able to interrupt them, preserving the read
  snapshot. Every clause gets one deadline: the time left minus a reserve for
  every later clause, capped at 350 ms per clause, the total budget divided by
  twice the clause count, and the remaining time divided by the clauses still
  to scan. No clause is scanned twice. Literal verification
  stays inside those scans. Ranking, clause intersection, and result counts therefore
  describe a bounded recent sample rather than an unbounded complete match
  set, and every returned chat still intersects every retained clause sample.
  Snippet hydration stops at 4.5 seconds but retains every selected chat and
  omits only unfinished snippets. Garcon Script requests, outcomes and updates
  never enter the index.
- **Preview** selects the latest conversational row; notices, provider errors,
  and lifecycle state are separate UI signals, never preview text. Garcon
  Script notices never enter preview text.
  Cold list-cache repair is best effort: after readiness it samples bounded head
  and tail ordinal ranges rather than scanning the full ledger. Oversized tail
  payloads are skipped; an omitted head candidate defers repair unless a readable
  first user input precedes it. Missing candidates also leave cached metadata unchanged;
  live commits continue updating previews normally. Startup loads only persisted
  list metadata.
- **Context seeding and carryover** use the conversational fold. A new-session
  seed excludes rows composed into the outgoing prompt so they appear exactly
  once across that seed and prompt. A message the user declined to resend
  remains eligible for this fold. Core does not supply this fold as prior
  context on every resumed turn: integrations reconstruct execution context
  from their own native state, including Direct's persisted history (section
  13). Carryover and frozen copies also keep received chat messages
  (`inter-agent-message-received` without `fromRunId`). They start user turns
  in model context and stay out of previews. The frozen projection has one display-only exception
  to the conversational matrix: it preserves carryover-quarantine and typed
  preamble-application notices. The former keeps permanent prior loss visible;
  the latter preserves immutable title snapshots next to copied boundary
  inputs. Selection-change notices are ordinary presentation notices and are
  dropped by frozen projection and manual native Reload. None of these notices
  enters model context.
- **Shares are snapshot artifacts**: publishing a share copies its
  rendering fold into the share store ([HTTP route](../crates/garcon-http/src/routes/shares.rs),
  [store](../crates/garcon-stores/src/shares/store.rs), and `contract/share-types.ts`);
  the share never reads the ledger again and
  is unaffected by reload or deletion of views. Share revocation policy
  is unchanged. Share artifacts withhold execution context the share
  never renders: command output carries a null context and a reported
  working directory becomes `withheld`. Script requests carry the redacted
  source placeholder, and script outcomes omit `executorId`. Agent and executor
  switches retain agent and model names but omit both executor IDs. MCP,
  external and permission-request tools retain names and reasons while opaque
  arguments are replaced with empty objects. Unknown tools with the MCP name
  prefix also withhold their input. Malformed ticket notices that carry
  executor identities become generic notices.
  Codex thread IDs from receivers, thread details, status maps and older
  results (including embedded JSON) receive stable share-local agent labels.
  Publication and upgrade use those labels throughout the title, text, row
  values and keys. Thread internals are omitted.
  Each question request replaces the previous questions for its tool ID.
  Permission responses use their own occurrence ID. Empty IDs do not identify
  requests. Only an explicit `isSecret: true` marks a question secret, even
  when its prompt or ID is missing. For mixed requests, the share rebuilds
  responses and repeated results from known public selections and notes,
  substitutes `Answer withheld` for secret answers and drops the original
  payload. Recognizable answers with no matching request and ambiguous answers
  are withheld. Null permission responses remain null.
  The share index records the renderer revision of each share's artifacts, and
  a read renders older artifacts again from the stored snapshot before serving
  them.
- **Ordinary user export** captures the current view through one pinned
  watermark and folds raw ledger rows into export entries. It includes
  `user-input`, every rendered `provider-row`, every public `notice`,
  `agent-switch`, permission lifecycle, and `run-ended`; it excludes the
  ledger-private chat-ID request and support-only `session` rows. Entry objects
  contain the durable ordinal and projected message or
  sanitized terminal detail, never `providerMeta`, so storage-private metadata
  and native refs/paths are unreachable to renderers by construction. A raw
  support export for explicit diagnostics remains a separate future surface.
  Markdown and XML are rendered on the server; XML uses explicit user and
  assistant elements plus typed structural entries. Image bodies and
  structured data URLs are omitted with visible markers, while authored
  conversational text is retained. CLI-authored user presentation remains as a
  compact label or typed attributes; transport identity does not.
- **Export filtering** is a semantic fold over six closed categories:
  `tool-calls`, `tool-results`, `reasoning`, `permissions`, `diagnostics`, and
  `handoffs`. User input, assistant text, compaction summaries, and
  carryover-quarantine disclosures have the non-excludable `conversation`
  category. Garcon Script requests are `tool-calls` entries, and script
  outcomes and updates are `tool-results` entries. Export folds through the
  redacted presentation. Original ordinals are never renumbered. The typed response records
  canonical exclusions plus per-category omitted row counts; Markdown carries
  only a compact summary of nonzero omissions. XML omits requested exclusions
  but, when at least one count is positive, emits one compact `<omitted .../>`
  element immediately before `<entries>`; its positive count attributes follow
  canonical category order and zero counts are absent. Rendered entries omit
  repeated category and timestamp labels: ordinal order and the Markdown
  heading or XML tag/type define the flow. Filtering applies to top-level
  entries, so a retained permission request still contains its requested-tool
  description.
  `garcon-cli status --messages` stays a bounded, lossy operational snapshot;
  Share stays a self-contained public snapshot copied at publish and never
  enters this export path.

Because future queued inputs are not transcript rows, they cannot enter
ledger-derived context seeding or carryover. Resumed provider context is not a
second core read fold.

## 10. Native Sessions and the Native Drift Check

### 10.1 Role of native history

Native history is provider execution state plus the source for explicit Reload
and a materialized native-fidelity target. Garcon binds it via the `session`
row. Core imports one concrete native session through `nativeHistoryImport`
only for those two flows; ordinary core transcript reads never use it. Native
access also supports session resolution, source description, release, and the
drift check's bounded tail. Integrations may read and write native history for
their own execution lifecycle, including Direct resume. Pre-V5 history is a
separate migration input behind
`legacyHistoryImport`; it may be Garcon-owned legacy storage rather than
provider-native state and is unreachable after genesis adoption.
Ownership is concurrent-exclusive: while Garcon is actively executing or
importing a session, nothing else may write it concurrently.
Non-concurrent external use — the user talking to the provider CLI
outside Garcon and returning later — is expected and is the very case
manual reload exists to adopt.

### 10.2 The probe

```ts
interface AgentNativeActivityProbe {
  // Bounded, best-effort read of the native transcript's tail. Returns
  // the timestamp of the last conversation-relevant entry as recorded
  // by the native format itself, never filesystem mtime, never a full
  // parse. Each integration excludes its provider's housekeeping
  // entries from "relevant". Typed like every provider-touching read.
  lastActivity(ref: AgentNativeSessionRef, signal: AbortSignal):
    Promise<
      | { kind: 'ready'; value: { lastEntryAt: string | null } }
      | { kind: 'unavailable' }>;
}
```

The probe obligation: the reported relevant-entry timestamp must be no
later than core's append time for any entry Garcon observed. A provider
that cannot guarantee this returns `unavailable`. The obligation is
testable per provider with fixtures. One accepted limitation follows: an
entry created before core finished appending an earlier observed row can
be missed — a false negative, acceptable for an advisory check.

### 10.3 The check

The native drift check is a point-in-time comparison, not a watcher. One
successful active newest-history load returns its page before scheduling the
probe in a microtask. The read explicitly carries the sole
`purpose: 'activation'` marker; only the active transcript's newest request may
set it. Older pages, bounded replay continuations, background snapshots,
Chat-window previews, search, provider dispatch or resume, timers, and startup
never schedule a probe. A failed history read schedules nothing.

Each chat has at most one pending check. Eligibility is the exact tuple of
agent ID, transcript view ID, current session-row ordinal, structurally equal
native-session reference, and the latest integration-emitted provider
watermark `(ordinal, at)`. An equal request joins the pending work. Any changed
tuple aborts and supersedes it. Ineligible or execution-owned state aborts and
removes pending work. Completion removes only the attempt whose token still
owns the pending entry; there is no completed-result cache, cooldown,
last-warning watermark, or persisted scheduler state.

One strict rule, single mode:

> Warn when the native session's last conversation-relevant entry is strictly
> newer than the provider watermark timestamp for that session.

The provider watermark is the latest native-evidence row for that session:
`provider-row`, `session`, provider-origin `run-ended`, integration-emitted
permission rows, user inputs without a `clientMessageId`, and notices that
record native activity. These include chat-ID requests, disclosures and
disabled discovery, inter-agent sends and received messages, agent and
ticket command requests, and command rejection inputs. Start, resume,
schedule and ticket outcomes count only with `nativeResultInput: true`.
The chat-ID request carries the marker's provider timestamp; disclosure
reconstructs a provider-native control input; disabled discovery is
synchronously anchored to the same request. Other user inputs and notices,
including generic discovery failures, as well as `permission-resolved`
and core-origin `run-ended`, are excluded, so they cannot
hide missed native output behind unrelated activity. The watermark carries
both row ordinal and timestamp: timestamp remains the native comparison value,
while ordinal fences ledger changes whose timestamps collide. A version 4
ledger records the newest matching row in the view's
`last_provider_activity_ordinal` and `last_provider_activity_at` columns when
the row is appended, and the watermark exists only when that ordinal is at or
after `content_start_ordinal`, so an advanced content start hides it exactly as
the bounded scan would. A legacy ledger keeps the descending primary-key scan
bounded by `content_start_ordinal` with a `json_extract` predicate for
`run-ended` origin. Rows imported by reload carry native
timestamps and count toward the watermark, which keeps the check quiet
immediately after a reload. Under the probe obligation, a cleanly
finished run is quiet by construction; after a crash or interruption,
anything the provider persisted beyond the last integration-emitted row
is strictly newer and fires — which is the feature, since manual reload
is how the user adopts it.

The provider call has a five-second hard timeout. Before presenting its
result, core requires no execution ownership, re-derives eligibility, and
requires exact tuple equality. Timeout, failure, abort, `unavailable`, invalid
timestamp, ownership change, or tuple change produces no warning. This result
fence contains a provider that ignores abort.

On trigger, core sends the fixed warning as a process-lifetime
`chat-operational-notice`; it appends no ledger row and carries no durable
action. A later activation may probe and warn again for unchanged drift. The
check is advisory and permanently non-blocking: history delivery never awaits
it, and it never gates resume, requires acknowledgement, or disables
submission. False negatives and a client missing the transient event are
accepted; explicit manual Reload remains available and is the sole
reconciliation action.

## 11. Genesis Adoption and Manual Full Reload

### 11.1 Genesis adoption

Genesis adoption creates the first ledger view of a registered chat that has
none. It occurs on either of two explicit occasions: first open, or the enabled
transcript-search maintenance backfill. Both occasions invoke the same
`TranscriptAdoptionService` owner and are keyed only on current-view existence:
an existing current view means complete; a database with no current view
remains unadopted. Search maintenance first uses a non-materializing existence
probe, processes registered chats sequentially under the existing 50% ingest
duty-cycle pacer, and never runs on the query request path. Under the per-chat
adoption lock, core:

1. Refuses a chat whose registry entry still holds carryover segments or a
   carryover migration quarantine. The refusal is a typed transcript-unavailable
   error (HTTP 422 `TRANSCRIPT_UNAVAILABLE`, history error code
   `CARRYOVER_NOT_IMPORTED`, not retryable) whose message names Garcon 0.4.2,
   the last release that imports that history. Commands that need the
   transcript answer that 422; the read routes (`messages`, `combined-messages`,
   and the snapshot) answer HTTP 200 with the degraded history state, which
   carries the same message so the browser and `garcon read` can tell the user to
   open the chat once with Garcon 0.4.2. No view is created and the segment
   files are left untouched; nothing collects them.
2. Otherwise rechecks the chat's ownership epoch and creates the first current
   view in one initialization transaction with `content_start_ordinal` 1. When
   the registry records a session, the view holds that session fact followed by
   one notice, `{type: 'history-not-imported'}`, saying that earlier history was
   not imported and that Reload imports it; otherwise the view is empty.

Adoption reads no provider, native, or frozen history and never waits on an
executor. The notice is ordinary content after the content-start boundary, so an
explicit Reload (section 11.2) replaces it with the imported native history.
Search records a refused chat as a per-chat derived failure.

### 11.2 Manual full reload

The explicit user action "Reload from native history" exists for one
product case: the user interacted with the current native provider
session outside Garcon (or lost lines to a crash) and chooses to replace
Garcon's displayed transcript with the complete history. It exists only
for chats whose current binding has a native source and whose
integration provides a non-null `nativeHistoryImport`; a chat with no
native source, such as a chat with no session yet, has no Reload action.
Direct chats with an established native session do support Reload.
It is never automatic and is the sole full-transcript replacement path:

1. Core acquires the per-chat execution reservation, requires no active
   run with its `run-ended` committed, and requires an empty future-turn
   queue. The confirmation surfaces the rows the next scan would resend
   (7.2), since they will not exist in the replacement, and states that
   the current displayed history will be replaced.
2. Core collects preamble application evidence from the current binding's
   notice/input pairs. If the registry still carries a pending boundary that
   the ledger already proves consumed, core clears it only for the matching
   ownership epoch. Core then flushes the complete current in-memory registry
   state before any view replacement, even when no pending boundary remains in
   memory. This flush is required because cutover can delete the only
   zero-match boundary proof; a stale debounced `chats.json` write must never
   re-arm that boundary after restart.
3. Core closes the current view-bound sink (5.3).
4. Core creates a `staging` view row and inserts its rows in bounded
   transactions (4.2) from two sources: the frozen prefix — every row
   before the current binding's `content_start_ordinal`, carried through
   the frozen projection — and the single native import: the current
   binding, read by its owning integration's `nativeHistoryImport`
   through its current tail, excluding the binding's native
   seed/carryover context by seed receipt so the inherited prefix is not
   duplicated.
5. The frozen projection preserves conversational rows (`user-input` and
   non-error `provider-row`) with retained `clientMessageId`
   (covered by the staging view's submission unique index) and every
   `agent-switch` boundary, so the record of which agent produced which
   stretch of the conversation survives reload rather than being lost
   with the owner that wrote it. Frozen assistant rows retain their text but
   drop optional conversational-question data, so copies never become reply
   sources. The projection retains received chat messages without `fromRunId`.
   It also preserves the durable carryover
   quarantine and typed preamble-application notices, when present, because
   Reload cannot repair prior loss or discard immutable application title
   snapshots from earlier bindings. It preserves typed Garcon Script request,
   outcome and update notices and remaps outcome and update correlation only
   when the copied view and invocation ID prove the request copy. Orphan
   outcomes and updates keep their original view and ordinal. The
   current-session `session` row (3.4)
   is placed at the staging view's `content_start_ordinal`, so the reloaded
   view still knows its bound native session. All other sessions, `run-ended`
   rows, notices, and permission rows are not carried.
   Staged rows receive fresh dense ordinals; uniqueness and structure
   are enforced by the schema; no cross-view identity is promised.
6. Atomic cutover is one transaction in the same database: demote the
   old `current` view to `staging`, then promote the new `staging` view
   to `current`. The order satisfies the immediate one-current
   constraint, and a crash exposes a valid old or a valid new current
   view, never zero or two. The demoted view's rows are then deleted in
   bounded transactions; until they are gone they are as inert as any
   stale staging view, and a crash leaves them for lazy deletion on the
   next open. A fresh database file
   per reload is deliberately not used: it would resurrect the
   pointer-file and directory-swap ceremony SQLite eliminated. Freed
   pages are reused by future appends; an optional best-effort `VACUUM`
   after cutover is housekeeping, not protocol.
7. Core issues a sink bound to the new view; the typed full-transcript
   replacement event is a core-to-client broadcast, not a sink
   publication.
8. Search deletes the replaced view's entries and indexes the new view,
   in the same per-chat order as commits; query admission is
   current-view-qualified throughout, and a not-yet-indexed replacement
   returns absent results, never stale ones.

If staging fails before the cutover, core issues a fresh sink bound to
the unchanged current view before releasing the reservation; the chat
continues unmodified. Stale `staging` views from a crash are inert and
deleted lazily on open, except views that an operation still in progress
in the same process owns. Requests qualified by the replaced view receive
the typed stale-view error (L8) — identical behavior whether or not the
rows still exist. Concurrent external mutation of native history during
the operation is unsupported by the product precondition; there are no
provider snapshot leases, mutation gates, or generalized reset
machinery.

The requesting browser receives the reload's phase — preparing, reading
native history, or saving — and row count as soon as the request is
accepted, on each phase change, and at least once a second, so a long
reload stays distinguishable from a lost one without a fixed deadline.
Cancelling before saving begins preserves the current view; a reload that
has begun saving completes. Another client learns of the replacement
through the ordinary view-replacement broadcast even if the requester's
socket closed meanwhile.

Lossiness is per source. The native import is the provider's record: it
lacks Garcon-only rows other than receipt-backed preamble applications —
ordinary notices, permission history, and inputs the provider never received
remain absent — and inputs that were composed into one outgoing prompt
reappear merged as one user message, because that is what the provider
received. Before staging, core sanitizes the normalized native stream in two
ordered passes: exact carried-context removal, then exact preamble-prefix
removal. Preamble evidence comes only from an adjacent typed application
notice and receipt-bearing boundary input in the selected current binding.
The sanitizer hashes exactly each receipt's `codeUnitLength` using the shared
UTF-16LE code-unit helper, requires one
distinct matching length/hash signature, selects its earliest unused receipt
in ledger order, restores that private receipt
and boundary proof on the imported input, and reconstructs the immutable
title-only notice immediately before it. Identical prefixes consume identical
evidence in ledger order because the removed application identifier served
only as sanitation correlation and is no longer required. Core marks an
application as requiring a native occurrence when a provider-origin
`run-ended` follows it before the next ordinary non-steer input; intervening
steers remain part of that application turn. After sanitation, observed and
required counts are compared by receipt signature because identical prefixes
are intentionally indistinguishable. A missing required occurrence fails
retryably with `HISTORY_LOAD_FAILED`, preserving the current view on Reload and
aborting native-fidelity target creation. Evidence without provider-completion
proof may remain absent for the commit-before-dispatch crash window. A
malformed, unmatched, or multi-signature leading Garcon preamble frame, or an
excess native occurrence without matching evidence, fails with
`PREAMBLE_ENVELOPE_MISMATCH` before
cutover; raw injected text is never presented. The frozen prefix preserves the
prior conversational rows, agent-switch boundaries, carryover-quarantine
notices, and preamble-application notices while dropping other lifecycle rows.
The replaced view is deleted, and there is no undo. That lossiness is expected
and is part of why reload is manual and confirmed; shares published earlier
are unaffected because they are self-contained snapshots.

Native import treats an exact synthetic chat-ID disclosure input as server
control rather than user conversation and reconstructs a typed disclosure
notice at its provider timestamp. It applies the same assistant request-marker
canonicalization and reconstructs the ledger-private request row without
dispatching control. A marker-only native entry therefore remains hidden
provider evidence without fabricating an outcome. Assistant script frames
become `script-request` notices with fresh invocation IDs. Echoed script
result and child control inputs become `script-outcome` and `script-update`
notices marked `nativeResultInput: true` without dispatching them. A
reconstructed request without a provable result has no paired outcome.
Live success and failure notices start from the requesting provider row's
timestamp and clamp forward to the current provider watermark so asynchronous
delivery cannot regress it. A manual Reload reconstructs success from the exact
provider-native disclosure input. Disabled and failed-delivery notices are
core-only outcomes that native history cannot reconstruct and drops.

The product rule for history: external or crash-missed native activity
is adoptable only while its session is the current binding. Once
ownership moves on (handoff), the displayed prefix is frozen and final;
an activation-time operational warning is the best-effort prompt to reload
before handing off.

Continuation, fork, and genesis adoption reuse the frozen projection defined
above: a continuation/fork target's ledger begins with the frozen
projection of the source's conversational fold, agent-switch boundaries,
carryover-quarantine notice and typed Garcon Script notices at or below the
captured watermark — copied into
the target chat's database in bounded transactions under a staging view that
one transaction promotes (4.2) — followed by a fresh binding. Proven script
correlation is remapped to the copied request ordinal, and invocation IDs
remain stable across the copy.
Target-chat creation builds the target ledger completely first and registers
the chat last; startup removes unregistered target directories after the
registry loads. A native-fidelity fork that
crashes before registration may orphan a provider artifact; existing
best-effort rollback applies and the residue is a named accepted loss —
no new journal is invented for it.

Fork and continuation configuration is independent of transcript seeding. Each
target clones the source chat's current ordered preamble IDs at preparation and
starts at selection revision zero, including a historical-point fork. An
in-place agent switch preserves the current selection and revision while its
new lifecycle boundary supersedes an older selection-change boundary. A
delegated independent chat and a scheduled new chat use ordinary creation
defaults unless an explicit list is present.

## 12. Handoff, Continuation, and Fork

Three distinct product operations. None deletes a native session, and
none rewrites recorded history. "Closed" refers only to a superseded
producer binding; source sessions and source chats may continue
afterward. The canonical watermark for all of them is
`(transcriptViewId, ordinal)`.

### 12.1 In-place cross-agent handoff

Changes which agent owns an existing chat. The durable ownership
decision is written only after the outgoing producer path is closed and
the ledger checkpointed, so a crash on either side of the decision is
unambiguous:

1. Core acquires the per-chat execution reservation, requires no active
   run with its `run-ended` committed, and requires an empty future-turn
   queue for a standalone command. The native controller can instead
   hand off for the next runnable queue entry. It rechecks that exact
   entry under queue-control ownership before the durable decision.
2. Core closes the outgoing sink (5.3); everything accepted is already
   committed.
3. Core validates the handoff as an in-memory plan — target identity and
   configuration, and the captured watermark
   `(transcriptViewId, ordinal)` at the current high-water mark. Nothing
   durable is staged; carryover is recomputed from the immutable
   watermark whenever needed, including after restart.
4. Core forces `wal_checkpoint(FULL)` on the chat's ledger and verifies
   it completed — zero busy frames, all frames checkpointed — then the
   ownership journal records the durable decision (12.4), which contains
   the target identity/configuration and the captured watermark needed
   to reconstruct roll-forward. An incomplete checkpoint leaves the
   operation pre-decision. From the decision onward the pending fence
   rejects new admissions and publications.
5. Core appends the `agent-switch` boundary row past the watermark and
   advances `content_start_ordinal` past that row, issues the target's
   sink, and completes roll-forward; the chat's current native
   session is null until the new owner emits a session row past the
   boundary.

Handoff does not delete the old agent's native session, and its ref
remains recorded in the ledger's session rows (3.4); whether any future
product flow reuses it is outside this design. `transcriptViewId` does
not change; cursors remain valid; reads stay available throughout
(12.4).

Execution ownership also includes the controller-owned `executorId`; absent/null
means Local. An in-place cross-executor handoff follows 12.1 even when the agent
ID is unchanged. The destination project is inspected on its executor before the
decision. The decision records source/destination executor, destination path and
execution settings; registry roll-forward installs them together, clears native
references, and rotates the ownership epoch. Optional `fromExecutorId`/`toExecutorId`
detail on the `agent-switch` row preserves that boundary through projections
and Reload. Existing rows imply Local; no transcript rewrite is required.

The controller ledger supplies carryover to a fresh destination native session.
Native references, running tools, and project files never move between executors.
A committed decision rolls forward without either executor being reachable;
execution remains unavailable until the destination is ready and an explicit
new dispatch is admitted. Source unavailability does not prevent a ledger-based
handoff. Prepared carryover reuse is fenced by destination executor and ownership
epoch as well as the existing request and view identities.
The matching prepared result is consumed before reading the conversation fold;
only an unprepared or mismatched start materializes that fold. Cancellation is
checked before consuming prepared context and after an awaited history read.

Switches, runs, queued handoffs, settings, model and project changes apply
a requested permission mode directly, including plan-exit runs. This covers
mode increases, leaving Plan Mode, entering or retaining Manual Bypass or
Bypass Permissions, and carrying bypass to a changed agent, executor, project
folder or provider route. A run, settings patch or project move that omits a
mode uses the chat's saved permission mode. A handoff target that omits
`permissionMode` resolves `default` when supported or the first supported
mode, and the browser composer fills a switch target from the target
agent's saved execution defaults or the mode chosen on its pending switch.

A mode chosen for a pending composer switch is pinned with the queue entry
that carries it and applies when that entry reaches dispatch. It leaves the
active turn and earlier pinned entries unchanged, and unpinned entries keep
the inheritance rules below. Chat settings patches and project moves can
save or retain `plan` even when the integration does not advertise `plan`,
and other saved modes must be supported. Runs return HTTP 422
`VALIDATION_FAILED` when their resolved mode is unsupported, including
`plan` on an integration without `plan`. Unsupported handoff modes also
return HTTP 422 `VALIDATION_FAILED`, and the explicit-bypass policy
returning HTTP 422 `EXPLICIT_BYPASS_REQUIRED` keeps its existing scope.
While a chat has pending settings recovery, a model PATCH without
`permissionMode` that needs an explicit mode returns HTTP 409
`SETTINGS_RECOVERY_REQUIRED` and other settings patches without
`permissionMode` return HTTP 409 `SESSION_BUSY`. For
`SETTINGS_RECOVERY_REQUIRED` the composer keeps the requested replacement
for the same chat and ownership epoch and submits it with the user's next
explicit mode choice in one model PATCH, with no automatic resend. That
submission repairs the settings even when the prior provider has been
unassigned. For an explicit repair combining a model change and a
permission mode choice, the composer sets `ifSettingsRecoveryPending` to
`true` on that model PATCH. The server accepts this conditional write
only while settings recovery is still pending for that chat. If recovery
was already resolved elsewhere or cleared by a controller restart, the
server rejects the write with HTTP 409 `STALE_CHAT_OWNERSHIP` and leaves
both the saved model and the permission mode unchanged. Ordinary direct
model patches, combined model and mode changes, and permission mode
changes omit the flag and keep their existing behavior. A model-only
retry without `permissionMode` still reapplies
the saved mode directly when the target advertises exactly one supported
mode equal to it and the pending record's source, previous and attempted
modes all agree with it, including after a registry rejection. Commands
keep their `clientRequestId` and `clientMessageId` idempotency identities
and apply the resolved mode on the first submission, with no permission
review prompt or automatic resend. Ownership epoch, transcript view,
project, provider assignment, provider revision and queue pin fences still
reject stale work with their established
errors such as HTTP 409 `STALE_CHAT_OWNERSHIP` and HTTP 409
`STALE_TRANSCRIPT_VIEW`. Provider tool permission requests, structured
questions, Garcon Script rules and approvals, manual workflow bypass consent
and fork history-fallback consent keep their own prompts and contracts.

Composer executor and agent selections commit through the promptless
`POST /api/v1/chats/agent-handoff` command, under a transcript-snapshot
reservation. Confirmation completes the ownership change without admitting a
turn or consuming the editable composer draft. Files, Git, and project controls
follow the committed chat projection immediately. A same-executor agent switch
carries a destination folder when the chat's current folder is known to be
unavailable; that folder is inspected before the decision and installed with
the target, as for a cross-executor handoff. Selection-only changes do not
plan carryover or invoke compaction; the next explicit dispatch plans against its
actual input and final target. Switching selections, including switching back,
must not issue a compaction query. Compaction configuration or generation failures
are reported on dispatch without reverting the committed target. When busy, a
composer pick is attached to the next submission instead of committing immediately.
Accepting the first queued switch pins existing
entries to the durable owner and pins the new entry to the destination. Further
entries inherit the queue tail, so deleting or reordering entries cannot
retarget their integration, executor or folder. Commands already queued on a
literal source follow its settled working directory until the switch. Scheduled
sends stay bound to the current chat and refuse a conflicting queue tail.
The browser submits the
destination and the pinned tail it composed for. Under the queue-control
lock, admission rejects a changed destination or an unprovable match to the
displayed tail's settings. Browser queue projections correlate
handoff acceptance by the original message identity, including in the recent
dispatch markers, rather than by destination. A queued handoff returning to
the current integration and executor still moves to its pinned folder if that
folder differs from the current one. Without a queued switch, ordinary entries
inherit the durable owner and omit explicit owner metadata. A retry of an
existing queued input compares its original handoff request and does not
re-resolve the destination against a changed queue.
On reaching the head, an entry for another owner causes the drain to yield
and commit the same promptless handoff under the chat mutation lock and
transcript-snapshot reservation. Before switching, a matching committed
submission retires just that entry without another handoff. A conflicting
submission pauses the queue without changing ownership. A new entry stays
queued until the switch succeeds. At dispatch the controller rechecks the pinned
predecessor and destination, including permissions and provider revisions.
A stale pin pauses the queue. If the location already matches
but the pinned settings differ, the queue pauses instead of running with the
current settings. A queue edit cannot move work behind a switch that would
require returning to a literal execution agent.
A destination failure pauses the queue at that entry, except a configured
but unavailable executor or pending ownership recovery can resume on readiness
or recovery. Replacing a head waiting for an executor retires its wait and
reevaluates the replacement. An entry for another owner cannot steer the
active turn.

Model-only changes retain the existing owner and use the model PATCH command.
An uncertain handoff response refreshes the authoritative chat projection; it
never automatically retries the handoff or rolls back ownership.

### 12.2 Continuation to a new chat (`/handoff`)

Creates a new target chat from a source chat. The handoff record names
the captured source watermark — `(transcriptViewId, ordinal)` — and the
target identity. The target chat begins with the frozen projection of
the source's conversational fold, agent-switch boundaries, and persistent
carryover-quarantine notice at or below the watermark (section 11), followed by
a fresh binding built completely before the target is registered.
The source chat and its native session remain fully usable; later source
rows never enter the target.

### 12.3 Fork

Identical watermark semantics at a user-chosen row instead of the tip.
Carryover fork is complete at cutover for every provider.
Native-fidelity fork ships only where it is reliable — Claude, Codex, and
OpenCode — through the nullable `forking` facet consuming `providerMeta`.

For a prompted fork the browser sends `sourceChatId` and `expectedSource`
without execution overrides. The server checks the agent, ownership epoch,
transcript view, effective executor, project path, permission mode, model,
provider route and provider revision. A mismatch returns HTTP 409
`STALE_TRANSCRIPT_VIEW`. The child and its first turn inherit the saved
source settings. Bare and point forks keep their existing selection rules.
Consent to history fallback leaves the source expectation unchanged.

Forkability is the integration's decision, never core's. Core selects the
row, hands its `providerMeta` to the `forking` facet unread, and reports
what comes back; it never inspects the blob to decide whether a point can
be forked. Only the owning integration knows what its own metadata means:
which fields identify a position, whether they need transforming before
they will match the native file, and whether the provider has persisted
far enough to honour the point at all. A row can therefore carry no
`providerMeta` at all - a live event-stream row that the provider has not
yet correlated to a turn or item - and that is a refusal to make, not an
absence for core to interpret.

The facet can return a materialized native fork, an unmaterialized fork,
or a typed refusal when the row exists in the ledger but the provider has
yet to write it. When the fork includes its first prompt, the facet can
also return a plan for creating the fork as part of that first start.
Only the owning integration interprets this plan. A JSONL whole-session
fork whose source file does not exist is the typed refusal
`nativeForkReason: source-not-found`; core reports it under the
not-yet-persisted code, so a handoff fork stays available with consent.
An unmaterialized fork means the source holds no conversation to copy.

Claude can create the child when it processes the first prompt. The
executor passes the source session ID, a fresh child session ID and the
native UUID of the last included message. A workflow supplies its
checkpoint. An idle whole-chat fork pins the displayed tip so a later
turn cannot change what the child inherits during startup.

Before admitting a turn, including on retry, Garcon verifies the source
settings and, for a whole-chat fork, the transcript watermark. It compares
the stored thinking mode before normalizing it for the agent. After admission
the source can receive more messages or change settings. Garcon still checks
the source chat identity, view, owner, native session, executor and project
before dispatch. The child keeps its own route and permission checks.
The controller checks the source view in memory and pins the source ledger
only for reads, so a slow child launch cannot block Reload or deletion.

Claude locates the session
under the configuration it actually launched with. This works when a
launcher chooses a profile after Garcon starts the process. The
[Claude SDK launch arguments](https://github.com/anthropics/claude-agent-sdk-python/blob/a1ee24436e8d3e16ef8ae070d48df18142621372/src/claude_agent_sdk/_internal/transport/subprocess_cli.py#L944-L955)
support branching at an inclusive message boundary. A missing checkpoint
must never turn into a fork of the latest reply. A standalone fork needs a
saved session immediately. A cutoff within a single Claude message needs a
partial record. Both continue to use the Claude transcript copier. Active whole-chat
forks and tips without a reliable native boundary also use the copier. When the
selected part of the active session includes a compaction, Claude can omit
or reinsert individual earlier messages. Garcon uses the copier in that
case to preserve each message exactly once across Reload and nested forks.
A checkpoint before the compaction can still use the CLI.

For a fork created at start, the target initially shows the selected
conversation through the fork boundary. The source session binding stays
with the source. The target sends the new prompt once, without injecting
that conversation into the prompt. Its own session row establishes the
child binding. Subsequent turns resume the child directly. Inherited
messages in the active segment keep their native positions so the user
can fork them again. Earlier segments stay frozen. The child retains
the receipt for any inherited context prefix under its own session ID
so Reload can remove it without duplicating earlier messages.

If a fork fails before Claude establishes the child session, a later
fresh start freezes only rows before the earliest input composed into
that start. A preamble application notice stays with its input in the new
session's active history. Reload then replaces only the history owned by
the new session.

A fork request therefore carries whether the caller will accept a handoff
fork - a fork seeded from the frozen conversation with no native session,
the same shape `/handoff` produces. Without that consent core asks for a
native fork only, and propagates the refusal instead of substituting
something else. The client turns that refusal into a question rather than
an error: it asks whether to continue with a handoff fork, and repeats the
request with consent if the user agrees. The refusal is a probe, not a
failure. A fork request carrying a client request ID is idempotent:
repeating it returns the fork it completed, and consent is not part of its
identity, so the consenting repeat keeps the same ID. A failed fork left no
chat to return and runs again. Reusing the ID for a different source,
target, or fork point is a conflict.

Falling back silently is the specific outcome this rule prevents. A
handoff fork is a good result when the user chooses it and a poor one when
it arrives unannounced, because the chat looks forked while quietly
lacking the session the original had. Native history only grows, so a
point that reads as unsettled can only become forkable before the user
answers; a request confirmed after the point settles is served as a native
fork, which is strictly better than what was offered.

Two cases should never raise the question. A provider that cannot fork natively
at all has nothing to lose against expectation. A core-authored row or
presentation-only provider error resolves to the last conversational provider
row before it, which is what branching from a non-conversational row means.
Where that resolution finds nothing — no conversational provider row from the
current binding at or before the point — there is no native position to offer, and the handoff fork is taken
without asking. Forking the whole chat rather than a point always has
one: the session tip is a native position by construction, so the request
reaches the facet even when every visible row is frozen carryover.

A fork that materializes before the first prompt seeds its feed from that session's
native history rather than from the source's rows. The forked session is
the target's execution state, and for a native fork the provider, not
core, decided what it contains; copying the source's rows across would
start the chat already disagreeing with the session it resumes from.
Core collects preamble evidence only from adjacent application/input pairs in
the source's selected current binding through the fork watermark. The target
seed runs the same carried-context-then-preamble sanitation as Reload,
reconstructing exact applications and refusing malformed, unmatched, or
multi-signature framed prefixes and excess native occurrences before the target is registered.
Receipt evidence that has no native occurrence remains valid evidence of a commit whose
dispatch or provider persistence never happened.
Handoff forks keep the frozen projection, because there is no native
session to read. The import is the one manual reload performs, with the
same lossiness: provider-native rendering, no Garcon-only rows, and
folded prompts where inputs were combined. It also composes the same way:
only the current binding is the session's to describe, so rows below the
source's content start - carryover from earlier agents, any persistent
carryover-quarantine notice, and the `agent-switch` marker between bindings -
are frozen into the target ahead of the imported rows exactly as reload
preserves them.

Forking a chat mid-turn therefore produces a feed that stops where the
provider's record stops, which is short of what the source displays. Both
providers write the prompt and their reasoning as the turn proceeds and
the reply only at the end, so the fork holds the question without the
answer. That is the honest rendering: the forked agent resumes from that
same record, and rows it has no memory of would be a fiction the chat
never recovers from. A failed import is fatal to the fork rather than a
reason to fall back, because a native session paired with a feed core
assembled is the disagreement this rule exists to prevent; the session is
discarded with the rest of the fork's artifacts.

The existing `/handoff`, cross-agent handoff, and fork implementations
are audited against these three definitions during implementation and
documented separately.

### 12.4 Decision durability and the pending fence

Carried forward from V4, with the 12.1 ordering and a narrowed fence:

- The ownership-journal decision write is the only linearization point:
  write and sync a temporary file, rename, sync the parent directory.
  The journal remains its own separately synced file — it is cross-chat
  state and does not move into any chat's SQLite database. The durable
  ownership revision it maintains for crash recovery is registry/journal
  state, never exposed through the transcript sink and never a
  transcript identity. An ambiguous rejection at any step re-executes
  the same idempotent replacement until one call returns success;
  same-process read-back is never durability proof; no registry progress
  and no rollback occur under ambiguity.
- One core pending-ownership predicate (backed by
  `AgentOwnershipJournal.hasPending`) fences command admission and
  producer publication: a decided but incompletely rolled-forward
  handoff admits no new work and accepts no new publications until
  roll-forward completes. Transcript, search, preview, and export reads
  remain available throughout: the view does not rotate, rows are
  append-only, and cursors stay valid, so there is nothing incoherent to
  serve. Recovery: no decision record means presumed abort — the source
  stays authoritative and a fresh source sink is issued; a decision
  record means roll forward before admitting work, recomputing carryover
  from the recorded watermark. Because close and the verified checkpoint
  precede the decision, neither outcome has anything volatile to
  recover. The journal entry *is* the fence, so roll-forward discharges
  it before reopening the target's producer; otherwise recovery would
  fence its own last step. Startup recovery therefore needs no ordering
  relationship with serving: a chat whose decision has not rolled
  forward rejects new work with a typed retryable error instead of
  running the superseded owner past the recorded watermark.
- Deletion is unchanged: the durable deletion decision removes the chat
  from registry and search catalog and installs the tombstone first;
  ledger and provider-artifact cleanup retries afterward with retained
  records, closing the ledger connection before removing the chat
  directory. Deletion's read-blocking is its own tombstone mechanism,
  not the pending fence.
  Permanently removing an executor configuration may abandon that executor's
  native cleanup references after registry removal; it never substitutes Local
  cleanup or skips controller ledger removal. Offline or disabled configured
  executors retain their cleanup records. Executor removal itself preserves existing
  chats and ledgers as readable, unavailable targets; pending handoff decisions
  and prepared registry deletions remain temporary executor-removal blockers.
- Restart: reopen ledgers (SQLite WAL recovery is normal startup
  behavior); drop all overlay state; fence orphan provider processes; no
  epoch rotation, no replay; ordinals and the view continue.

## 13. Direct Providers

All three Direct integrations obey the same producer contract as other
integrations while owning a separate durable native session. The V5 ledger
remains the sole authority for served history; the native session supplies
execution context and explicit Reload, not ordinary history, search, preview,
or export.

### 13.1 Native storage and execution context

`DirectSessionStore` in `crates/garcon-agent-direct/src/session_store.rs`
stores one `<sessionId>.jsonl` in the owning integration's
`direct-sessions-v1` storage namespace. The version-one header binds provider
owner and session ID. User records retain the actual dispatched prompt and
attachments; assistant records retain completed output and an optional
Responses checkpoint. Native records carry provider-private `runId` values
for sequence validation, not core ledger row identity or execution recovery.

- Creation writes and syncs the mode-0600 file and containing directory before
  publishing the session fact. Each turn's user record is persisted before the
  upstream request. Completed assistant output and its checkpoint are appended
  together and synced before the assistant row and terminal are published to
  the core sink. Native persistence and ledger acceptance are separate writes;
  there is no cross-store transaction or automatic reconciliation.
- Core supplies ledger-derived `carriedContext` only when starting a new
  session. It excludes current-prompt rows from that seed. Direct prepends the
  seed to the first native user prompt and publishes its seed receipt through
  the ordinary session fact. Resumed requests carry the exact native reference
  and new prompt, not a universal ledger `priorContext` field.
- Resume restores native history after restart or runtime-cache eviction and
  appends the new prompt. Request projection preserves the first user record
  and the bounded recent suffix; the default limit is 200 messages. That
  in-memory/request bound does not truncate the durable native file.
- Missing, corrupt, mismatched, symlinked, or non-regular selected native
  storage fails closed with `TRANSCRIPT_UNAVAILABLE`; it is never regenerated
  silently from V5 rows. Ordinary ledger reads remain independent of that
  native failure. A valid unterminated final record is retained; an invalid
  incomplete tail is ignored on load and truncated and synced before the next
  append. Malformed complete records fail without repair.

### 13.2 Import, lifecycle, and capabilities

Each Direct integration declares `legacyHistoryImport: null`, a non-null
`nativeHistoryImport`, and non-null `nativeSessions` providing exact-session
resolution, source description, and release. The old legacy JSONL discovery
and relocation modules were removed by PR #549; native import is not a fallback
for them. `nativeActivity` and `forking` are null: Direct has no automatic drift
probe and no native-fidelity fork, but does support manual Reload for an
established session and ordinary ledger-seeded handoff forks.

The native importer emits normalized user/assistant rows with native timestamps
and attachments. Core applies its ordinary carried-context and preamble receipt
sanitation before Reload cutover. Missing or corrupt native evidence preserves
the current view. Handoff retains the outgoing native file; deleting the chat
releases its current native file, not historical outgoing sessions.

### 13.3 Responses checkpoints

Interactive Direct Responses requests use `store: true`. A completed response
ID is persisted in the same native assistant record as its text, together with
the endpoint ID, endpoint fingerprint, and model. A compatible checkpoint on
the immediately preceding assistant record sends only the current input plus
`previous_response_id`; an absent or incompatible checkpoint sends the bounded
native-history projection instead. An unresolved checkpoint before output
permits one fallback request using that local projection without the previous
ID. Unrelated failures, failures after output, or a failed fallback do not
retry. One-shot `singleQuery` remains separate and uses `store: false`.

Implementation and regression references:

- [Shared Direct runtime, storage, history adapters, and unit tests](../crates/garcon-agent-direct/src)
- [OpenAI Chat Completions](../crates/garcon-agent-direct/src/openai.rs),
  [OpenAI Responses](../crates/garcon-agent-direct/src/openai_responses.rs), and
  [Anthropic Messages](../crates/garcon-agent-direct/src/anthropic.rs) integrations
- [Provider composition boundaries](../crates/garcon-composition-tests/tests/composition/workspace_structure.rs)
- `integration-tests/tests/server/direct-native-history.test.ts` and
  `integration-tests/tests/sacs/native-history-import.test.ts`

Core never imports a Direct parser, branches on a Direct provider ID, or reads
the native store to serve a transcript. `direct-anthropic-compatible`
participates in the shared Direct conformance cases alongside the other two
integrations.

## 14. Per-Provider Notes

Each note states edge dedup, `providerMeta` use, and the probe's
relevant-entry definition under the 10.2 obligation.

- **Claude**: persist-before-notify append-only JSONL native format.
  Micro-compaction re-appends dedupe at translation by uuid; uuid is
  stamped into `providerMeta` for native-fidelity fork and import dedup.
  The session file itself may materialize asynchronously after a turn's
  result — the CLI has been observed with no JSONL on disk moments after
  a completed turn — so a fork point resolved before the file exists
  refuses as not settled and the client retries or asks for handoff
  consent. Probe: last conversation entry timestamp (creation-stamped,
  satisfying the obligation), excluding file-history snapshots, queue
  operations, and summary bookkeeping. Importer excludes carryover seed
  context by seed receipt. A thinking block that meets the assistant
  progress rule above becomes an `assistant-progress` row on the live
  path and on import alike; the fork copier keeps the row's request ID,
  so a cut entry classifies like the original.
- **Codex**: the live app-server stream is the display truth and does
  not match the rollout row-for-row; the rollout is resume state and the
  reload source for the current binding. Item ids dedupe redelivery at
  the edge; native-fidelity fork retained. Probe: last
  conversation-relevant rollout entry, excluding turn markers. Note the
  stateful Responses API can itself desync from the rollout across a
  crash — the same accepted risk class this design carries.
  Garcon starts app-server with `features.goals=false` before loading threads,
  preventing persisted goals from launching native turns outside Garcon's run
  ownership. Existing goal records are not cleared or migrated; standalone native
  use may still activate them. The pinned upstream
  [resume and idle gates](https://github.com/openai/codex/blob/fe74a774532af67b5a4a3dec03ce9469e17f89af/codex-rs/ext/goal/src/runtime.rs#L401-L440)
  honor this feature flag before restoring or continuing a goal.
- **OpenCode**: part-id dedup at translation; provider errors emit as normal
  `provider-row`s; real-binary scripted tier retained. A typed
  `session.status` retry arm is attached only to the session's active turn and
  emits one titled producer notice per distinct scheduled attempt; busy, idle,
  foreign-session, duplicate-attempt, and post-terminal statuses emit nothing.
  Both history facets use the same supported directory-scoped source and
  translation implementation,
  through occasion-specific wrappers where needed; they remain explicitly
  declared and are invoked only for their respective occasions. A chat that
  records no native session is the only positive legacy absence; a recorded
  session that is missing or outside the recorded directory scope fails
  legacy migration exactly as it fails Reload or native-fidelity seeding, so
  adoption creates no false-empty view and a later open retries once the
  source returns.
  This release does not add unscoped discovery for released directoryless
  sessions; improved legacy import moves with the eventual V2/support follow-up.
  Normal execution, previews, and Reload remain directory-scoped. Pinned V1
  automatic compaction runs with marker-part routing (#529): OpenCode marks
  its compaction control and continuation parts, the runtime adopts them into
  the owning turn's route, and a successful summary adds one informational
  compaction row before the turn continues with user-facing output.
  Session-latest routing remains forbidden and deleted. The integration has no
  manual compaction facet. Native-fidelity
  fork uses the provider's server-side session fork at an exclusive
  message boundary resolved from the anchor row's `providerMeta`; the boundary
  is message-granular, an unpersisted anchor refuses as not settled, and
  discard deletes the forked provider session. Probe: storage
  tail message timestamps.
- **Pi**: notify-before-persist; the ledger is the only trustworthy
  durable copy. All V4 settlement machinery (`pi-turn-settlement.ts`,
  occurrence ordinals, item aliases) is deleted. Crash-buffered Pi
  output that Pi itself persisted is detectable by the drift check and
  recoverable by manual reload; output lost before Pi persisted is gone,
  accepted. Probe: session-file entry timestamps (creation-stamped).
- **Amp / Factory / Cursor**: best-effort edge dedup where their
  protocols can redeliver; a duplicate without a real provider identity
  is an honest additional occurrence. Cursor remains unit-only; its
  probe may return `unavailable`. An integration here that cannot
  provide a reliable bounded native slice for its current binding may
  keep a private append-only import ledger; core never reads it.
- **Direct (openai-compatible, openai-responses-compatible,
  anthropic-compatible)**: provider-owned durable JSONL sessions and native
  resume per section 13; assistant output persists before publication;
  `nativeHistoryImport` and `nativeSessions` are non-null; `legacyHistoryImport`,
  `nativeActivity`, and `forking` are null. Manual Reload is available, automatic
  drift probing is absent, and ordinary serving remains ledger-only. Responses
  checkpoints are private native execution state, not ledger delivery evidence.

## 15. Failure Semantics

| Window | Outcome |
| --- | --- |
| Crash before an input's acceptance commit | Input never existed; the client retries with the same `clientMessageId` and it appends once. |
| Crash after an input's commit, before dispatch | Accepted loss: a retry returns the existing row and never re-dispatches; the row shows the will-send-with-next-message affordance and the next fresh input's scan is the recovery path. |
| Pending preamble boundary with eligible selections receives an otherwise-unhandled slash command | Typed `PREAMBLE_SLASH_COMMAND_BLOCKED`; no input, notice, prefix, or dispatch; the prepared target and boundary remain available for a later ordinary input. An identical command retry returns the same typed rejection. |
| Candidate preamble catalog exceeds the combined budget after `{{chat_id}}` expansion | Mutation fails before persistence; every valid chat ID is 16 digits, so the fixed validation sample exactly bounds runtime output. |
| Catalog deletion commits | The active UUID moves to the permanent tombstone set in the same revisioned write; saved chat references remain `missing` and can never resolve to another record. |
| Catalog rename completes but directory sync is unknown | The candidate and tombstones remain installed, catalog mutation fences, and clients receive the typed unknown outcome; no later mutation can resurrect an ID. |
| Existing-chat selection Save fails before registry rename | The old selection remains authoritative and no update notice is appended. |
| Process fails after selection registry commit and before update-notice commit | The new selection and boundary remain authoritative; that one `Preambles updated` row may be absent permanently and is never synthesized. |
| Update-notice append fails after registry commit | Typed partial failure reports `selectionCommitted: true`; core does not restore the old selection or fabricate a row. |
| Selection registry rename completes but durability is unknown | The candidate remains installed, another Save fences until reconciliation, and the client must refresh before editing. |
| Selected ID is missing | The ID stays saved. The projection reports `missing` and admission skips the entry. |
| Selected entry has `enabled: false` or a different project | The entry remains eligible. Both filters apply only to automatic new-chat defaults. |
| Selected-order composition is unsafe at Save or explicit creation | Typed `PREAMBLE_SELECTION_COMPOSITION_INVALID`; no selection or target is persisted. |
| Catalog/path changes make a saved order unsafe at admission | Direct input stores nothing; a prepared target remains available; a queued entry receives the recoverable failure and later entries continue; the boundary stays armed. |
| Crash after a preamble boundary input commits but before the registry clear is durable | The input's private boundary proof suppresses reapplication and repairs the stale pending boundary only for the matching ownership epoch. |
| Reload cannot durably flush the current registry before view replacement | Reload aborts before cutover; it cannot delete the only zero-match proof while disk still records the boundary as armed. |
| Native import contains an exact receipt-matched preamble prefix | Core strips the receipt-covered prefix, reconstructs its title-only notice, and restores the private receipt and boundary proof on the imported input. |
| Native import contains a malformed, unmatched, or multi-signature leading preamble frame, or more framed occurrences than matching receipts | Typed `PREAMBLE_ENVELOPE_MISMATCH`; Reload preserves the current view and native-fidelity target creation aborts. Raw framed content is never presented. |
| Ledger preamble evidence has no native occurrence and no later provider-origin terminal before the next ordinary input | Allowed as the commit-before-dispatch crash window; unrelated native messages import normally. |
| A completed preamble turn has fewer native occurrences than its required receipt-signature count | Retryable `HISTORY_LOAD_FAILED`; Reload preserves the current view and native-fidelity target creation aborts until native persistence catches up. |
| Crash with entries in the future-turn queue | Queue lost by design; no rows; resubmission is the user's explicit choice, idempotent by `clientMessageId`. |
| Commit failure during dequeue | The entry stays queued while the chat fences; dequeue is one synchronous block, so a retry observes exactly one identity. |
| Duplicate submission retry, same `clientMessageId`, identical content | Existing queue disposition or ledger row returned via the submission unique index; no second row; no re-dispatch. |
| Same `clientMessageId`, different content or attachments | Typed conflict; nothing appended. |
| Submission qualified by a stale view after reload | Rejected with the typed stale-view error; never deduplicated into the replacement view. |
| Presentation-only chat-row retry, same `clientMessageId`, type, title, and content | Existing row address returned; no second row, broadcast, or agent work. |
| Presentation-only chat row changes a reused ID, collides with user input, names a stale view, or races pending ownership | Typed conflict or fence failure; nothing appended or dispatched. |
| Genesis adoption of a chat without carryover | Initializes a current view holding the registry session fact and a `history-not-imported` notice, or an empty view without a session; Reload imports native history. |
| Genesis adoption of a chat that still holds carryover segments or a migration quarantine | Typed `TRANSCRIPT_UNAVAILABLE` refusal with history error code `CARRYOVER_NOT_IMPORTED` naming Garcon 0.4.2; no current view is created and segment files stay untouched; unrelated chats continue. |
| Search maintenance reaches a registered chat without a current view | A non-materializing probe invokes the sole adoption service under pacing. Success enters ordinary derived indexing; failure creates no view and is reported as a per-chat search failure until a later adoption or maintenance retry. |
| Search query names an unadopted chat while maintenance is incomplete | No ledger access or adoption occurs on the request path. The chat contributes to `unindexedChatCount`, returns no result, and remains visible as incomplete coverage. |
| Steer arrives before the running turn's provider can take steering input | A browser steer, or a queued message's Steer, waits as a pending steer and is appended and delivered once the run reports that it can take steering input, or dequeued as the next turn if none does. Any other steer is refused with `STEER_TURN_UNAVAILABLE` before anything is appended. |
| Pending steer refused after it was appended | The entry is consumed rather than retried, since delivering it again would duplicate its row; the row remains an ordinary prior input for the next fold. |
| Pending steer refused before it was appended | The entry returns to the queue, and that turn is not offered pending steers again, since a refusal such as a stale transcript view would repeat. The drain dispatches the entry as the next turn. |
| Dispatch failure (start or steer rejected/thrown) | Best-effort kill; core appends `run-ended: failed` with optional sanitized error detail for a turn-starting failure; preceding inputs remain eligible for the next scan only if no conversational provider output or non-interrupted `run-ended` intervenes. |
| Direct resume cannot load or validate its selected native history | The turn fails with `TRANSCRIPT_UNAVAILABLE` without an upstream request or ledger-to-native reconstruction; ordinary V5 history remains readable. |
| Direct assistant/checkpoint is persisted but its ledger publication is lost | Native resume retains that execution history; the served view does not change automatically. Manual Reload can import it while the session is current; Direct has no drift probe. |
| Direct Responses checkpoint is unresolved before output | One fallback request uses the bounded native-history projection without `previous_response_id`; unrelated errors, post-output errors, and fallback failure do not retry. |
| User interrupt | Run marked stopped in memory; `run-ended: interrupted` appended immediately; provider abort best-effort; the interruption row is transparent to the resend scan. |
| Remote executor link lost; a replacement session resumes within the grace | Runs stay active in the `reconnecting` processing phase. The worker replays events after the controller's last received sequence number, and duplicates are ignored, so each event reaches the sink once. A permission answer during the gap waits for the replacement session, at most 20 seconds, and stays actionable if it could not be sent; Stop is delivered after resume. A turn admitted before the loss continues its setup on the replacement session. Interactive operations holding a chat lock, such as settings changes, submits, steering, and a new chat's start, wait for the executor at most 20 seconds from asking for the lock; the start, which holds its lock through setup, fails and is rolled back if it has not dispatched by then. Closing a transcript binding during the gap reaches the worker once a session of the same worker installs, so a native turn it was still running stops. |
| A remote start, resume, or compaction reply is lost with its session | The run stays active and the turn is not reported failed. After resume the worker reports the binding's latest launch and the launches it received, or publishes the outcome of one that settles later. A run it is executing keeps a reachable handle and a Stop pressed during the gap aborts it; a Stop for a launch still in native admission cancels that admission through the worker's relay. A Stop pressed while the launch call was still live, whose reply is then lost with the session, stops the turn once the binding resumes. A launch it never received is sent again once with the same run ID. A launch it received that left no record, or a relaunch that is lost as well, appends `run-ended: failed` (`origin: 'core'`) with "The executor connection was lost before this turn started. Send it again."; a launch that fails for another reason after the loss reports its own failure. A turn started on the new session settles through its own reply. |
| A remote launch reply cannot be delivered on a live session | The worker substitutes an unknown outcome and publishes the launch's outcome on its binding, so the run stays active with a reachable handle, or fails with the launch's own failure. |
| A remote producer event or resume report cannot be read, or a controller consumer throws on an event | The session stays up. An undecodable row batch is logged and recorded as undelivered output; consecutive ones record one notice on the active run, as for dropped rows. Any other unreadable event, such as a permission request or a launch outcome, and an unreadable resume report fail the run with `OUTCOME_UNKNOWN`, and closing the binding stops the native turn. A consumer's exception is logged, and the other consumers still receive the event. |
| Remote output retained during the gap, or backed up behind a slow link, exceeds the relay budget | The oldest row batches are dropped and one notice on the active run reports undelivered output; manual Reload after the turn recovers it. Session, permission, and run facts are never dropped. |
| Reconnect grace expires, the worker restarted, or the worker no longer holds the binding | The run fails with `OUTCOME_UNKNOWN` and the manual Reload warning; a run still in setup, whose launch was not yet requested, fails with the before-start dispatch failure instead. After its own grace the worker detaches the binding, drops later output, and denies pending permissions. |
| Interrupt when the run already ended | Idle no-op; nothing appended. |
| Duplicate or stale `run-ended` (stopped or unknown `runId`) | Ignored; never becomes a row; cannot stop the current run. |
| Late provider content or session fact from an ended run | Commits normally in observed order while the sink is open; may interleave with a later run's output; cannot change processing state or actionability. A late session fact preserves the native ref resume and reload depend on. |
| Producer notice is blank or does not name the active run | Ignored; no row or broadcast. Provider retry behavior is unchanged because the notice is observation only. |
| Permission event lacks its concrete operation/run correlation | Structured transcript-content-free warning and drop; no synthetic run ID, durable permission row, or conversational fallback. If the dropped fact is `requested`, its provider may remain waiting on an unanswerable decision; the warning is the diagnostic and user interrupt is the remediation. |
| Permission response capability rejects | Core abandons the ephemeral claim; no resolved row is appended and the same live occurrence may be retried if its other fences remain valid. |
| Crash mid-run | No `run-ended` row; restart synthesizes nothing; the transcript simply ends; preceding inputs remain scan-eligible only if no conversational provider output intervened; accepted. |
| Runtime writes natively after its run ended | A later active newest-history load may send a transient warning when the tail is strictly newer than the integration-emitted watermark; manual reload adopts it. |
| Pinned OpenCode V1 reaches its context limit | Marker-routed automatic compaction summarizes and continues under the owning operation; a failed summary surfaces as that operation's visible provider failure. No unnamed continuation is routed by session. |
| Commit failure or unknown commit outcome | No broadcast; the chat's ledger fences for writes (4.4). |
| OS or power failure under `synchronous=NORMAL` | Recent committed-but-unsynced transactions may be lost; process-crash recovery is unaffected; within the accepted-loss posture. |
| Ledger corruption (`SQLITE_CORRUPT` on open or query) | That chat fences with a typed error; other chats are unaffected; `.recover` is the support path. |
| Publish racing sink close | Both are synchronous on the event loop: whichever begins first wins; a closed sink rejects; no race protocol exists. |
| Handoff crash after close and checkpoint, before the decision | Presumed abort: source stays authoritative; a fresh source sink is issued; nothing durable was staged. |
| Handoff crash after the decision | Roll forward from the decision record's watermark; the verified checkpoint guarantees the decided prefix survives any power loss the decision survives. |
| Incomplete handoff checkpoint (busy frames) | The operation remains pre-decision; retry or abort, never a decision over an unverified prefix. |
| Reads during a pending handoff | Served normally; only admission and publication are fenced (12.4). |
| Reload or handoff requested with queued entries | Rejected with guidance to run or remove them; nothing silently cleared or rebound. |
| History (imported or live) ending in unanswered user rows | Eligible for the next resend scan; intended behavior, not a crash inference. |
| Crash during reload staging | Staging rows are inert; the current view is untouched; stale `staging` views are deleted lazily on open. |
| `nativeHistoryImport` cannot locate, open, read, parse, sanitize, or finish the concrete session selected for Reload or a native-fidelity target seed | Typed failure. Reload performs no cutover, reissues a sink for the unchanged current view, and may be retried; native-fidelity target creation aborts and applies the existing best-effort artifact rollback rather than pairing the session with a fabricated feed. |
| Crash at reload cutover | The one-transaction delete-then-promote exposes a valid old or valid new current view — never zero or two. |
| Requests against the deleted replaced view | Typed stale-view error, identical whether or not the rows still exist; shares are unaffected because they are snapshots. |
| Fork requested at a row the provider has not persisted yet | The integration refuses with a typed retryable error; core propagates it unchanged. The same fork succeeds once native history settles, and no session-less fork is produced in the meantime. |
| Target-chat creation crash before registration | Unregistered target directory removed at startup; a native-fidelity fork may orphan a provider artifact — best-effort rollback, named accepted loss. |
| Crash-missed native output after genesis | The activation-time check compares against the integration-emitted watermark, so core-authored rows cannot mask it; a transient warning may surface it, and manual reload remediates while the binding is current. |
| Native session used externally while Garcon is idle | Expected, not a violation; a later active newest-history load may warn, and manual reload adopts it. |
| Chat deletion | Tombstone first; the ledger connection closes before the chat directory is removed. |
| HTTP client abort or five-second search deadline during synchronous reader work | Caller cancellation aborts the request. A deadline returns `SEARCH_TIMEOUT`. Both close the reply channel, so the SQLite progress handler interrupts the query. The peer stays available and the reader returns to the pool when it finishes handling the request. |
| The shared 3.5-second clause-scan budget expires | The SQLite progress handler interrupts the current scan unless cancellation or retirement already requested the interrupt. Staging falls back to ordinary ranges. Each clause has one deadline that preserves a reserve for every later clause, so no clause is scanned twice. The reader returns `resultsTruncated: true` and leaves the connection usable. Literal verification is inside the same budget. |
| Snippet hydration reaches 4.5 seconds from request start | The reader returns `resultsTruncated: true`, retains every chat selected for the page, and omits only the snippets that have not finished. Totals and continuation offsets still describe those chats. |
| A compiled search clause has more than 10,000 matching rows | The reader consumes only the 10,000 newest rows plus the successor probe and returns `resultsTruncated: true`; the UI discloses that recent-match sampling occurred. |

## 16. Consciously Accepted Losses and Limitations

Every deliberate gap, in one place, so it is not "fixed" later:

1. A process crash loses events the provider emitted that core had not
   yet handled, and the tail of the interrupted run; a later activation may
   warn where newer native evidence exists, and manual reload recovers it;
   otherwise it is gone. This is the same loss window a provider's
   own native JSONL carries. Under `synchronous=NORMAL`, an OS or power
   failure can additionally lose recently committed transactions;
   process-crash recovery is unaffected, and the same detection and
   remediation apply.
2. There is no producer retry: a commit failure fences rather than
   retries, and whatever the fence interrupted is loss 1.
3. A crash between an input's commit and its dispatch strands that
   dispatch: a same-ID retry returns the row without re-dispatching, and
   recovery is the next fresh input's backward scan. Deliberate: the
   UUID deduplicates the command, not just the row.
4. Best-effort abort means old output can arrive after an interruption and
   interleave with a later run's output. Late conversational content
   participates normally in rendering, search, preview, context, and resend
   boundaries — it can move them. Late errors remain presentation-only. None
   of these cases receives reconciliation.
5. Crashes create no inferred interruption row. A crash with no stored
   conversational provider output leaves the preceding inputs eligible for the
   next resend scan; a crash after conversational output may not. Accepted.
6. Future-turn queued entries are lost on restart, by design, with no
   rows and no markers.
7. Resend opt-out is ephemeral: restart resets composer chips and the
   scan re-collects trailing inputs — duplication over silent omission.
   A declined input remains ledger history eligible for future context seeding;
   opt-out also does not remove any copy already in provider-native history.
8. The resend scan can deliver the same input to a provider more than
   once across failures and restarts; same bias.
9. A steer followed by already-in-flight output is not collected by a
   later scan; a run that ended `failed` (visibly) also stops the scan —
   the user saw the failure and decides. Manual re-send covers both.
10. External native truncation or rewriting whose tail timestamp is not
    newer than the integration-emitted watermark goes undetected; the
    drift probe's timestamp obligation also admits false negatives, and
    `unavailable` probes are silent. The warning is process-lifetime and may
    be missed or repeated across activations.
11. Silent bit-level corruption that SQLite does not detect is
    undetected by Garcon as well (pages carry no checksums by default);
    detected corruption fences that chat only.
12. Pi output lost before Pi itself persisted is unrecoverable.
13. External or crash-missed native activity is adoptable only while its
    session is the current binding; handoff freezes the displayed prefix
    permanently.
14. Manual reload retires the replaced view in the cutover transaction
    and deletes its rows in bounded steps afterwards; there is no undo
    and no retained copy. Shares survive as self-contained snapshots;
    the confirmation dialog is the safeguard.
15. A native-fidelity fork that crashes before target registration may
    orphan a provider artifact; best-effort rollback only.
16. Pinned OpenCode V1 automatic compaction is adopted through marker-part
    routing into the owning turn; a compaction OpenCode fails to mark, or
    whose summary fails, surfaces as that operation's visible failure rather
    than an unnamed continuation. Released directoryless OpenCode history
    remains outside this release's supported migration discovery and is not
    recovered through an unscoped fallback; a recorded session the scoped
    lookup cannot return fails adoption visibly and retryably instead of
    adopting an empty view, so the chat stays unadopted until its source
    returns or it is deleted.
17. A carryover migration quarantine proves that some pre-V5 prefix could not
    be converted. The original artifact remains available for support, but its
    rows are absent from the ledger. A durable warning keeps that loss visible
    while allowing the chat and its current binding to remain usable.
18. A query clause matching more than 10,000 derived rows is evaluated over
    only its newest 10,000 matches. The shared 3.5-second deadline can cut a
    clause scan earlier; each clause's deadline preserves a reserve for every
    later clause and no clause is scanned twice. Multi-clause intersection, ranking, counts, and
    snippets can therefore omit older qualifying chats or rows. The response
    and UI disclose this with `resultsTruncated`; queries that finish within
    the deadline and below the cap remain complete. This bounded degradation
    is preferred to an unbounded synchronous reader monopolizing the fixed
    pool.
19. After a chat-ID disclosure control turn is scheduled, a request marker in
    provider content with no active-run attribution is suppressed until view
    replacement or deletion. Core cannot distinguish that row from late output
    produced by the control turn. After the pending discovery delivery settles,
    a marker correlated to a different active run remains eligible; the
    conservative bias is against recursive control.
20. A chat-ID disclosure control turn uses the ordinary background lifecycle.
    The requesting turn and control turn may therefore each emit an idle or
    attention notification. Only the control input is absent from user-authored
    transcript rows; processing and provider output are ordinary.
21. While one discovery delivery is pending, later request markers for that
    chat are suppressed without a separate outcome, including markers correlated
    to a different run. The serialized delivery remains bound to its original
    emitting run; avoiding duplicate control input takes priority over an outcome
    for every overlapping marker.
22. After a discovery delivery settles, a later marker is eligible again even
    when it belongs to the same emitting run. Provider turns may survive multiple
    compactions, so run identity cannot bound discovery requests. A looping
    provider can therefore request repeated disclosures within one run; each
    iteration requires another provider emission and control delivery.
23. A process crash after an existing-chat preamble selection commits to
    `chats.json` but before its presentation notice commits may permanently
    omit that one `Preambles updated` row. The selection and next-input
    application boundary remain authoritative; no recovery journal or notice
    backfill exists.
24. Remote output that exceeds the producer relay's 32 MiB retention budget
    during an executor disconnect, or behind a link slower than the agent's
    output, loses its oldest row batches. The chat
    records one notice and manual Reload after the turn recovers the rows;
    the relay does not persist output or page it to disk. Output still
    retained when the reconnect grace ends is lost as in the revision 40
    loss path.

## 17. Testing Strategy

Normative case identifiers, cross-tier traceability, and gate status live in
`docs/transcript-ledger-v5-cts.md`. Shared Agent Server Conformance Suite
coverage lives under `integration-tests/tests/sacs/` and tests
provider-interface compatibility rather than duplicating the CTS inventory.
The catalog cites this revision, but its inventory is not repeated here.

- **Publisher routing (per provider)**: an event delayed until after its
  sink was closed and replaced reaches its own closed sink and is dropped
  with a warning, never the replacement; one provider session with two
  operations keeps two publishers, each event arriving through its own; a
  named route still delivers content emitted after its run's terminal; an
  event the provider did not name is dropped rather than attributed; a
  name from one chat never resolves against another chat's route;
  every supported named `runExisting` operation publishes through the same
  capability as start and resume; a provider operation with no immutable
  native carrier is disabled or dropped rather than routed by session; a new
  session retires the routes the previous source owned. Provider emitters are
  covered where they can
  drop a name: Codex's turn-item ledger names live items and the items it
  recovers after an interrupt, and its error, approval, and cancellation
  paths carry the originating turn's metadata. OpenCode exercises its one
  process-wide global stream; Codex exercises same-runtime isolation across
  independent per-operation app-server clients and processes; Claude exercises
  the reuse of one `agentSessionId` across a reload.
- **Store suite (core, once)**: transaction atomicity (a multi-row
  producer event commits all rows or none); submission unique-index
  behavior (retry returns the existing row and does not re-dispatch;
  content mismatch conflicts; staged preserved rows covered under the
  staging view); raw keyset paging (newest page and older pages by
  `(view_id, ordinal)`, one bounded query per request, ordinal density,
  raw-cursor stability through hidden rows); the
  one-current partial unique constraint with demote-then-promote cutover
  fault injection (kill between staging and cutover, and mid-cutover: a
  valid old or new current view, never zero or two; stale staging views
  deleted lazily on open); replaced-view deletion with stale-view errors
  unchanged; bounded staging, seeding, paging, and deletion, including an
  operation abandoned by chat close or deletion that neither recreates the
  chat directory nor promotes its view; `user_version` validation and lazy
  transactional migration;
  the verified checkpoint (busy-frame handling) before the handoff
  decision; commit-failure fencing through an injected database port
  (deterministic, no chmod); per-chat corruption isolation (an injected
  `SQLITE_CORRUPT` fences one chat while others serve); WAL recovery as
  normal startup; connection close before chat directory deletion;
  in-memory next-ordinal seeding from the primary-key seek at open.
- **Queue boundary**: queued entries are not rows; dequeue is one
  synchronous block (commit row, remove entry, dispatch) with
  exactly-one-identity retries; queue removal appends nothing; restart
  loses the queue; a paused queued entry blocks reload and in-place
  handoff with guidance; steers and immediate inputs committed before
  dispatch/delivery; the no-redispatch rule for duplicate committed
  submissions. A scripted Claude case holds a turn before its input starts
  and proves that a refused steer leaves no row, that pending steers reach
  that turn in order once it can take them, and that a queued message
  steered meanwhile is kept as a pending steer and delivered into the same
  turn. Unit cases pin steer-entry ordering, delivery only at the head of an
  unpaused queue, release before and consumption after the row is appended,
  and dequeue as the next turn when no turn is running.
- **Chat-ID discovery**: the cleaned assistant remainder and hidden request row
  commit atomically before synchronous delivery capture, including a
  marker-only batch. Reopen preserves the physical row. Page, replay, fanout,
  rendering snapshot, share, export, conversation, search, preview, resend,
  frozen projection, Reload, handoff, continuation, and fork surfaces never
  expose it. Native import reconstructs it without dispatch. Control tests pin
  one exact emitting-run steer, ambiguity without fallback, exact-attempt
  settlement after definitive non-delivery, one direct control reservation,
  no successor retarget or retry, no user/prepared/queue input, reservation
  release on every blocked path, and the control-turn recursion fence. Scripted
  reference providers retain immediate-steer coverage; a server integration
  case proves the direct control turn.
- **Presentation-only chat rows**: strict view-qualified notice/error request
  and response contracts; exact content plus normalized title boundaries; the
  shared submission index returning one row for an identical retry and
  rejecting changed or cross-kind collisions without fencing; the shared
  mutation lock excluding Reload and pending ownership; no agent execution,
  processing, search, preview, model-context, resend, carryover, or fork side
  effect; committed broadcast, restart, fixed-watermark replay, active and
  background browser delivery, exact-once addressed rendering, stable composer
  and preview metadata, and self-contained share formatting.
- **Sink and teardown**: capability semantics — a closed sink rejects
  synchronously, no token exists, object identity may be verified
  against the single active sink; publish commits inline and no ledger
  transaction spans an `await` (asserted via an instrumented ledger
  port); broadcast ordering through the per-chat server-event queue
  preserves the chat-messages-before-terminal-derived contract;
  publish-versus-close is decided by synchronous execution order;
  staging failure issues a fresh current-view sink; the per-flow
  teardown preconditions.
- **Run lifecycle and event rules**: interrupt marks the run stopped and
  appends `run-ended: interrupted` immediately; a duplicate or stale
  `run-ended` is ignored and never stored; a delayed old-run end signal
  cannot stop a new run; an interrupt with no active run is an idle
  no-op; late provider content commits normally; a session fact
  arriving after an interrupt still commits and restores the native ref
  (resume, probe, and reload all see it); `runId` is required on
  `run-ended`, permission, and producer notice events and absent from stored
  rows and session events; an active nonblank producer notice commits once as
  display-only history while blank and stale-run controls commit nothing; the
  prior run's rows and `run-ended` commit before the next queued turn starts;
  crash leaves no `run-ended` and restart synthesizes nothing; session as sole
  metadata writer with the registry cache repaired from the authoritative row
  at open; `start()` returns only an opaque handle; `run-ended: failed` carries
  the optional sanitized error detail through restart. OpenCode's scripted
  retry case proves one titled notice, one user occurrence, and successful
  recovery through the real pinned binary.
- **Resend scan**: pure ledger-function tests of the literal backward
  scan: the current input initializes the prompt exactly once;
  interruption `run-ended` rows are transparent; conversational provider rows,
  any `permission-requested` row, and non-interrupted `run-ended` rows stop the
  scan; notices, provider errors, sessions, and permission bookkeeping are ignored;
  steers send only themselves but are collected by later scans; dequeued
  entries run the scan; the insert-plus-scan method admits no
  interleaving; chip removal excludes for one composition only; restart
  recomputes the identical set; current-prompt rows excluded from
  new-session carried context exactly once; imported histories ending in
  unanswered user rows are collected as intended.
- **Permissions**: every owning integration generates one UUID-v4
  `permissionOccurrenceId` per concrete native occurrence and requested plus
  terminal events reuse it exactly; two simultaneous occurrences with the
  same provider-native request ID have distinct UUIDs, and delayed terminals
  and decisions affect only their own occurrence. Requested events carry the
  exact response capability and are rejected when its
  `permissionOccurrenceId` differs from the lifecycle fact; terminal events
  carry none; core-authored `permission-resolved` appends only after that
  capability succeeds, and a failed response abandons the claim for retry.
  Server-instance, current-run, unresolved-state, and live-capability checks
  keep restarted history inert.
  Provider-native IDs never cross the integration boundary. Unowned events
  emit one structured transcript-content-free warning and no row. API, WebSocket,
  presentation, and browser round trips expose only
  `permissionOccurrenceId`. A codec reopen fixture loads an existing schema-v1
  `{requestId, incarnation}` payload as the sole public UUID, while an encode
  assertion proves the durable key remains `incarnation`.
- **Read folds**: the section 9 matrix as executable assertions per surface;
  the ledger-private chat-ID request is hidden from every public and
  conversational fold, while ordinary, CLI, and producer advisories remain
  notice rows; provider errors
  remain presentation-only provider rows, and rendered notice and error titles
  round-trip only through their top-level field while CLI detail remains
  provenance. Search stays suffix-only within a live view;
  replaced-view entry deletion is ordered with commits per chat, with
  current-view query admission;
  preview selection; share snapshots copied at publish and unaffected by
  reload and view deletion; ordinary export stripping `providerMeta` and
  session native refs with the raw support export separate; new-session seeds
  exclude current-prompt rows without imposing ledger-fed resume; late
  conversational content participates normally in every fold while late errors
  remain display-only.
  Search fixtures include a clause with 10,001 matching rows and assert the
  10,000-row ceiling, successor-derived `resultsTruncated`, newest-row
  selection, multi-clause intersection within the sample, and a later exact
  query proving no persistent reader state leaked from the bounded search.
- **Drift check**: fixture native files; the probe obligation per provider
  (reported timestamps never exceed core append times for observed entries);
  successful active newest-history completion precedes scheduling and never
  awaits the probe; earlier, replay, background, preview, failed-read,
  dispatch, timer, and startup paths schedule nothing; equal pending work
  coalesces while every changed eligibility dimension aborts, supersedes, and
  fences stale results. The native-evidence watermark is `(ordinal, at)` from
  the bounded descending scan with the payload predicate; request, disclosure,
  and disabled chat-ID notices qualify, generic failure does not, and imported
  rows count. Timeout, failure,
  `unavailable`, ownership change, invalid timestamps, and abort-ignoring
  probes emit nothing. A strictly newer idle tail emits only a transient
  `chat-operational-notice`, appends no ledger row, and may warn again on a
  later activation; manual Reload alone reconciles the transcript.
- **Genesis adoption**: every integration explicitly declares
  `legacyHistoryImport`; core calls only that facet, never infers it from or
  falls back to `nativeHistoryImport`. Frozen-prefix and legacy-source
  discovery/read/parse/conversion/sanitation failures create no current view
  and retry on a later open; a completed empty stream proves that the supported
  source is absent or validly has no importable rows. Initialization orders the
  frozen prefix, optional quarantine notice, current session fact at
  `content_start_ordinal`, and legacy rows. A pre-recorded carryover quarantine
  instead proves prior loss: adoption remains usable, preserves the warning
  through frozen-projection flows, and retains the support artifact. Direct
  declares no legacy importer; its current native JSONL supports execution and
  Reload but remains unreachable from ordinary core serving. Claude, Codex, Pi,
  Amp, Factory, and Cursor reuse their existing provider-owned import
  implementation behind both occasion-specific facets; OpenCode does the same for its directory-scoped
  source. Tests assert capability and behavior rather than reference equality.
  The legacy-capable scripted SACS drivers each prove supported-source absence
  and an injected read failure that creates no view and retries from the
  beginning; Amp, Factory, and unit-only Cursor prove the equivalent provider boundary at
  their strongest deterministic tier. OpenCode adoption remains
  directory-scoped; directoryless discovery is a documented follow-up, not a
  runtime fallback. The [workspace structure suite](../crates/garcon-composition-tests/tests/composition/workspace_structure.rs)
  restricts provider crate composition to the executor in production.
  [Default integration registration](../crates/garcon-executor/src/default_agent_integrations.rs)
  is the composition point. No Direct parser, store, or adoption branch
  belongs in core. Provider-side tests exercise Direct's null legacy-import
  facet and its native session/import capabilities. The universal execution contract
  has no ledger `priorContext`; core derives carried context only for start.
  The architecture tests assert the two facets are referenced only by their
  owning flows. Search-specific coverage creates a large synthetic registry
  with only a subset adopted, proves that resync and query requests create no
  missing ledger files, and proves enabled maintenance adopts every remaining
  chat sequentially through `TranscriptAdoptionService` under pacing. It
  asserts truthful total/indexed/pending/failed/unindexed status throughout,
  visible adoption failure and later repair, no duplicate catalog work from
  the adoption callback, and a real-Worker synthetic corpus that becomes fully
  searchable without opening each chat interactively. HTTP cancellation is
  traced from `Request.signal` to the controller; a deterministic reader test
  holds one cancelled query, serves an immediate query through the peer,
  and verifies reuse of the original reader after it finishes.
- **Preambles**: `TLV5-PREAMBLE.01-CONTRACT-01` locks the exact public
  title-only notice and rejects private fields;
  `TLV5-PREAMBLE.02-STORE-UNIT-01` proves the adjacent atomic row group,
  boundary proof, receipt, transient prefix, and stored-body exclusion;
  `TLV5-PREAMBLE.03-SERVER-01` exercises ordered selection and
  exactly-once application across new chat, fork, continuation, and in-place
  agent-switch boundaries through the server boundary;
  `TLV5-PREAMBLE.04-NATIVE-UNIT-01` proves exact receipt sanitation, including
  exact UTF-16 code-unit hashing without lone-surrogate replacement,
  completed-turn persistence-lag refusal, signature-counted identical
  receipts, and reconstructed immutable evidence;
  `TLV5-PREAMBLE.05-READ-FOLDS-CORE-UNIT-01` proves presentation/export
  inclusion and exclusion from every conversational fold; and
  `TLV5-PREAMBLE.06-LIGHTPANDA-01` exercises catalog management, enabled
  state, project rules for automatic selection, the accessible chat-ID legend,
  and application-row rendering through the SPA. Shared/store and scripted-provider cases prove
  active `{{chat_id}}` expansion, escaped literal handling, target-chat
  selection across boundary kinds, and expanded combined-budget enforcement.
  Supporting focused cases cover zero-match proof durability, blocked slash
  retention and typed replay, registry flush before Reload cutover, absent
  native evidence, fail-closed mismatches, duplicate admission, reserved
  separator boundaries, share/export privacy, and provider-neutral scripted
  prompt delivery. Per-chat selection cases additionally cover UUID-v4
  generation and permanent retirement, missing-reference retention, ordered
  resolution, omitted versus explicit creation, fork/continuation inheritance,
  revision-qualified repeat application, registry-first partial outcomes,
  direct/queued serialization, REST/WS parsing, reconnect refresh, and shared
  New Chat/existing-chat picker behavior. Provider crates do not own
  preamble-specific code.
- **Direct native execution**: all three integrations persist and resume from
  their provider-owned sessions. Store units cover mode-0600 creation,
  fsynced appends, assistant/checkpoint atomicity, exact native references,
  malformed complete records, incomplete-tail recovery, and idempotent release.
  Runtime tests cover hydration, bounded request projection retaining the seed,
  and publication only after native persistence. Responses tests cover durable
  checkpoint reuse across restart, endpoint/fingerprint/model mismatch, one
  unresolved-checkpoint fallback, and no retry after output or unrelated errors.
  `integration-tests/tests/server/direct-native-history.test.ts` proves restart
  context, missing/corrupt resume without an upstream request, running deletion,
  outgoing-file retention, and carried-seed sanitation on Reload. Shared SACS
  cases exercise exact Reload plus missing/corrupt preservation for every
  Direct integration.
- **Reload**: gated on a native-bound binding with a non-null
  `nativeHistoryImport` (including established Direct sessions); staged build
  under a `staging` view with schema-enforced uniqueness; the frozen
  projection (retained `clientMessageId`; carryover-quarantine notice and the
  one current-session row preserved; other lifecycle rows dropped; no origin
  provenance); the
  single native import with seed-receipt exclusion; the
  demote-then-promote cutover with the replaced view unreachable, its rows
  deleted afterwards, and stale-view errors intact; progress per phase and
  cancellation before saving; search deletion-then-index ordering; queued
  entries blocking the flow; continuation/fork copying the projection
  into the target chat database under a promoted staging view, building
  fully before registration, with unregistered-directory startup cleanup
  and later source appends excluded.
  Missing, NotFound, unreadable, malformed, or
  incomplete evidence for the selected concrete native session fails before
  cutover and preserves the current view; the corresponding target-seed
  failure remains fatal to a native-fidelity fork. A successfully opened,
  validly empty native session remains a valid zero-row import.
- **HTTP paging and browser retention**: an expected view is rejected before
  any high-watermark or page scan; each raw HTTP request reads at most its raw-row
  budget and returns the specified raw ceiling and `nextBeforeOrdinal`,
  including a lifecycle-only page with no rendered messages. One case places a
  visible row behind a hidden run substantially longer than the raw budget and
  proves every response is bounded, continuation strictly decreases across
  several requests, and the visible row is eventually delivered. The client
  validates chat, view, limit, ordinal bounds, strict order, and continuation
  progress before mutation. The bounded cache persists the raw earlier cursor
  independently of visible rows; a hidden-only page remains resumable after
  switch-away/back and storage hydration. Active append, prepend, append-page,
  and programmatic scroll mutations never trim either edge under a reader.
  Combined-tool chat switching preserves an eligible bounded inactive window
  and its reading target without fetching already-loaded history. An evicted,
  invalidated, reloaded, or non-combined chat restores the bounded recent cache
  in exact order and can page earlier rows again. A
  fake-time case retains a bottom-pinned expanded transcript beyond the old
  180-second interval, and a static assertion proves the timer,
  `history-pruned`, and immediate-compaction machinery are absent. Compact and
  wide Chromium coverage locks final-row visibility and position.
  Combined coverage separately requires responses wider than 200 rows and
  larger than 1 MiB, results independent of internal batching, fixed-watermark
  appends, and deterministic abort/replacement/eviction/deletion/close races.
  Tall CSS viewport coverage verifies first-response useful context and real
  later anchor demands; no test fabricates a raw or byte producer cutoff.
- **OpenCode V1 compaction**: the owned process does not force autocompaction
  off and preserves operator overrides; the session-latest continuation map
  and plugin remain absent. Scripted fixtures prove threshold and first-turn
  overflow compaction add one informational boundary through the owning
  turn's route before continuing with user-facing output, overflow replay
  inherits operation metadata without duplicating the user row, and
  interruption during summary and continuation leaves the next turn clean.
- **Handoff**: the 12.1 ordering (reservation, empty queue, close,
  verified checkpoint, then decision) with fault injection at an
  injected sync/rename seam; crash before the decision restores the
  source with a fresh sink and no durable staging residue; crash after
  rolls forward from the decision record's watermark; ambiguous-retry;
  the pending fence blocking admission and publication while every read
  surface stays served; `content_start_ordinal` advancing with the
  current session null until the new owner's session row; carryover
  recomputed from the immutable watermark after restart; carryover-fork
  completeness for every provider and native-fidelity fork for
  Claude, Codex, and OpenCode. Native-fork conformance is SACS-shared:
  the oracle lives at the public transcript and registry boundary, each
  native-fork driver declares a `forking` facet whose unsettle hook
  removes a fork point from that provider's native store, and the shared
  cases prove prefix seeding with independent resume plus the
  not-settled refusal that becomes a sessionless handoff fork only with
  consent.
- **Remote producer resumption**: relay numbering, acknowledgement, paced
  delivery in publication order, retention drop order and the replay end it
  keeps, grace expiry, and the shorter grace once a newer session starts as
  unit rules; resume with exactly-once delivery, a backlog far beyond the
  session queue through one session, the gap notice, a binding the worker
  released, an expired controller grace, a restarted worker, and a restarted
  controller's unresumed binding over real links; lost launch replies, whether
  the request never arrived and was sent again, the launch was still running,
  only the reply was lost, or the worker's session could not take the reply,
  settled in both dial directions and through the runtime router, including a
  Stop during the gap, a Stop on a live link whose reply is then lost, and a
  turn started while the replay still drains; turns held through a reconnect,
  a lost binding, Stop, and grace expiry; a new chat's start that the executor
  rejoins before, or not by, its interactive deadline, or that meets a silent
  link; a settings change that gives up at it in time for a Stop queued behind
  it; a sent call whose session is lost stopping at its dispatch deadline;
  journaled replies and requests reconciled across a lost session over real
  links and through a file save; a call whose session retires before it is
  sent; a binding close held through a reconnect, lost as it is sent, or
  answered after its reply is lost, and one that never reaches a restarted
  worker; output replayed while a session installs reaching the ledger once;
  consecutive undecodable row batches recorded as one notice while the session
  stays up, and through the runtime router during a reconnect; an unreadable
  publication failure, permission request, launch outcome, or resume report
  failing only its binding, with the permission request and launch outcome
  failing the turn and stopping it through the runtime router; a binding
  closed, failed or by its owner, through a replacement session that is still
  installing; a consumer that throws, including while a replacement session
  installs; a pending permission that survives a blip, and an answer held
  through one, through the runtime router and through the pinned Claude CLI;
  and the browser's reconnecting indicator.
- **Responsiveness**: a 30,000-row Direct chat reloads, forks, and renders a
  handoff artifact in every execution lane while WebSocket pings stay under
  200 ms, which leaves room for shared CI runners. The Claude, Codex, Pi, Amp,
  OpenCode, Factory, Cursor, and Direct long-history loads, Codex's paginated
  history, the Claude session fork, and the shared draft conversion each keep
  their longest event-loop gap under a limit that a single synchronous pass
  over the same history exceeds. A long transcript export renders on the
  transcript rendering Worker from stored rows under the same kind of limit, and
  the Worker client keeps each transfer short even when messages are very
  large.
- **Scripted tiers**: the existing real-binary scripted suites (Claude,
  Codex, OpenCode, Pi) are retained and re-anchored on end-state ledger
  assertions through direct V5 assertions. Live credential suites
  unchanged and excluded from routine runs.

## 18. Deletions From V4

- `server-agents/common/src/transcript-projection/`: `native-audit.ts`,
  `native-boundary.ts`, identity/alias derivation in `seed-entries.ts`,
  the admission prepare/commit/promotion machinery, mutation-gate
  handoff staging, epoch/reset events in `stream.ts`/`apply.ts`,
  offset/replay/duplicate classification, and the V4 conformance kit
  (`testing.ts`).
- Provider identity work: `pi-turn-settlement.ts`, the V4 audit's
  reliance on canonical source identity, and every core read of a
  provider row ID. `attachNativeMessageSource` and
  `codex/message-source-identity.ts` survive deliberately, demoted to
  integration-private carriers: an integration stamps native identity on
  its own in-flight messages and converts it to `providerMeta` at the
  publish boundary, which is how the Claude compaction uuid and the
  OpenCode error identity reach fork and import dedup. The stamp is a
  non-enumerable symbol property, so it never crosses the shared
  boundary and never reaches a stored payload.
- Interface: `openSegment`, `loadPage`, `replay`, `commitOffset`,
  `prepareInput`, `resolveInputAdmission`, `promoteActiveInput`,
  `settledInputRequests`, `nativelyBoundInputRequests`,
  `settleNativeBoundary`, `prepareHandoffLease`,
  `prepareOwnershipSegment` (projection-level), `updateNativeReference`,
  `resolveIndexSource`/`refreshIndexSource`, source-identity and alias
  types, and the settlement hook.
- Server: projection-ingress offset classification, browser
  generation/reset protocol surfaces, content-epoch search fencing,
  pending-input settlement readers and delivery-status tracking,
  transient-only permission control plumbing (replaced by durable typed
  permission history plus ephemeral overlay), and `DirectSessionStore`'s
  core transcript-serving role. Direct native execution storage remains
  provider-owned as specified in section 13.
- Tests asserting deleted semantics — anything framed in terms of
  answered state, delivery evidence, durable run or attempt attribution,
  send-time durability of queued inputs, resend markers or retraction
  rows, producer batch identity, buffer-eviction drops or persisted closure
  bits, kill confirmation, producer acceptance-capacity/byte budgets,
  ownership tokens, producer FIFOs or flush protocols, retained views,
  read-fencing during pending handoff, or
  closed-component native re-import — are rewritten against section 17,
  not weakened in place.

## 19. Implementation Plan

V4 was never deployed and has no dual-format serving period. The core ledger,
producer cutover, view-qualified addressing, native Reload, and V4 deletion
precede this revision. Released pre-V5 chats still require a one-time migration
path, but revision 18 separates that occasion from Reload and closes the final
stabilization defects. The current case inventory and gate status live in
`docs/transcript-ledger-v5-cts.md`; this section fixes the architectural order.
Revision 37 documents the already-shipped Direct correction from PR #549;
section 13 and its regression references supersede the earlier ledger-fed
Direct plan without requiring another implementation or migration.

1. **Lock regressions before each production boundary moves.** Register the
   CTS and SACS cases for one permission UUID, codec compatibility, migration
   failure/retry and quarantine, bounded multi-page hidden-row paging,
   OpenCode context exhaustion, and raw-cursor-aware switch-time browser cache
   restoration. Tests may be intentional-red only for the exact production
   behavior about to change; their owner controls the oracle.
2. **Finish exact publisher ownership.** Every provider event publishes
   through the capability captured on its concrete native operation. Complete
   the remaining unowned permission warning/drop cases. Keep the already
   stabilized stale-view validation, Factory drain isolation, and OpenCode
   event-waiter generation isolation.
3. **Migrate permission identity as one coordinated contract change.** Each
   permission-producing integration creates `permissionOccurrenceId`, carries
   the exact response capability, and keeps native request IDs private. Remove
   the composite public fields and nested maps across interface, core, API,
   WebSocket, presentation, and browser. Keep schema-v1 payload JSON stable by
   translating only in `crates/garcon-ledger/src/codec.rs`; add an old-payload reopen
   fixture before changing production readers.
4. **Separate legacy migration from Reload.** Add required nullable
   `legacyHistoryImport` beside `nativeHistoryImport` on every integration.
   Adoption calls only the former and propagates frozen-prefix and import
   failures without creating a view; a recorded carryover quarantine instead
   creates a usable view with its persistent warning. Native providers reuse
   their supported provider-owned source and translation implementation behind
   both occasion-specific facets where appropriate. The Direct integrations
   instead retain the PR #549 native-session store and Reload importer, with
   null legacy facets and no old discovery/relocation path. OpenCode reuses only
   its directory-scoped source; unscoped directoryless recovery is deferred.
   Land provider-neutral static guards with this boundary.
5. **Bound HTTP presentation work and finish browser retention.** Replace the
   server's presentation-sized scan loop with one raw keyset page and expose
   the exact raw ceiling and `nextBeforeOrdinal`. Update shared/client
   relational validation, make the client continue across empty rendered
   pages, and persist the raw earlier cursor through bounded cache restoration.
   Remove the three-minute prune timer and timer-only cases; preserve
   non-destructive active mutations and prove bounded-cache restoration for a
   cold return. Revision 39 adds bounded inactive combined-tool windows without
   changing that cache fallback.
6. **Route OpenCode V1 automatic compaction through the owning turn.** Keep
   the session-latest compaction plugin/map deleted, adopt OpenCode's marked
   compaction control and continuation parts into the active turn's route
   (#529), and keep autocompaction unforced on the owned process while
   preserving operator overrides. An unmarked or failed compaction surfaces
   as that operation's visible failure. Track V2/improved compaction and
   directoryless history import as follow-up work, not alternate release
   paths.
7. **Close the remaining stabilization inventory.** Complete search, native
   probe, handoff, fork, replay, LRU, duplicate-input, adoption, and migration
   checks recorded in the CTS catalog; remove temporary diagnostics and
   deprecated V4 paths within that catalog's active gate scope. Run focused
   package gates after every boundary and the complete repository release gate
   only at the final integrated HEAD.

## 20. Resolved Decisions

1. The governing posture is simplicity over crash-perfect attribution or
   recovery: no producer identity, no retry protocol, no delivery
   evidence, no durable run attribution, and no producer acceptance-capacity
   protocol; commit failures fence; a later activation may warn about crash
   loss where newer native evidence exists, and manual reload repairs it. HTTP
   pages and WebSocket replay frames have their own bounded transport
   contracts; those are not producer flow control.
2. `publish()` commits synchronously: acceptance and durability are the
   same point; no ledger transaction spans an `await`; observed order is
   synchronous-call order on the event loop; broadcast follows commit
   through the per-chat server-event queue; there is no producer FIFO,
   no flush, no close-and-drain, and no publish/close race protocol;
   commit latency is rationale, never contract.
3. The sink is a capability object and the only producer fence: core
   closes it at handoff, reload, deletion, and shutdown; no
   `agentOwnershipToken` exists. Transcript addressing and submission have
   exactly two identities — `transcriptViewId` and `clientMessageId` — while
   `permissionOccurrenceId` separately identifies one specialized permission
   fact and confers no authority. The durable ownership revision for handoff
   recovery lives in the registry/journal, never exposed through the sink.
4. Event correlation: `runId` is mandatory on `run-ended`, permission
   lifecycle, and producer notice events and absent from stored content,
   notice, and session rows. Late provider content and session facts always
   commit while the sink is open; a producer notice commits only for its
   active run; a duplicate or stale `run-ended` is ignored and never stored;
   session facts are ownership-scoped durable state fenced only by the sink.
5. Resend is the literal backward scan: initialize the prompt with the
   current input, collect preceding user inputs, skip interruption
   `run-ended` rows, notices, and provider errors, stop at conversational
   provider output, any `permission-requested` row, or any other `run-ended`;
   opt-out is ephemeral composer state; a steer sends only itself but is
   collected by later scans; the insert-plus-scan step is one synchronous
   method.
6. Runs are ephemeral in-memory correlation: a user interrupt
   immediately appends `run-ended: interrupted` and marks the run
   stopped; provider abort is best-effort with no kill confirmation and
   no fence; an idle interrupt is a no-op; a crashed run has no
   `run-ended` and restart synthesizes nothing. `run-ended: failed` may
   carry an optional sanitized `error { code, message? }` so restart
   preserves why a run failed (user-approved shape extension).
7. The session ledger row is the durable session authority: the latest
   `session` row at or after `content_start_ordinal` defines the current
   native session; the registry is an execution/listing cache repaired
   from the row at open; there is no stored binding object; reload
   carries exactly the one current-session row into the replacement
   view; handoff advances `content_start_ordinal` with the current
   session null until the new owner binds.
8. The transcript boundary is durable-before-dispatch: immediate inputs
   and steers commit before dispatch/delivery, dequeue is one
   synchronous block, and future-turn queued inputs remain
   process-ephemeral. A duplicate committed `clientMessageId` retry
   returns the row and never re-dispatches; the crash window between
   commit and dispatch is an accepted loss recovered by the next scan.
   Chat-ID discovery commits its ledger-private request evidence before one
   emitting-run steer or one direct control reservation; the disclosure itself
   creates no user input or queue entry, and its visible outcome notice is the
   sole transcript representation of accepted control delivery.
9. Submission idempotency uses the existing `clientMessageId` contract,
   scoped `(chatId, transcriptViewId, clientMessageId)` and enforced by
   the submission unique index; stale-view submissions are rejected with a
   typed error; `(transcriptViewId, ordinal)` is the canonical row
   address — there is no `rowUuid` and no origin provenance. The
   presentation-only chat-row surface shares that identity and mutation lock,
   appends no agent work, and exposes optional titles only at the top-level
   rendered message contract; ledger-private CLI detail remains idempotency
   metadata and provenance.
10. `execution.start()` returns an opaque handle; the session row is the
    sole source of session metadata.
11. Pre-V5 migration and Reload are separate capabilities.
    `legacyHistoryImport` is declared explicitly by every integration and is
    consumed only by genesis adoption; `nativeHistoryImport` is declared
    independently and is consumed only by Reload/native-fidelity operations.
    Core never falls back from the former to the latter. Adoption occurs on
    first open or from explicit paced search maintenance, and completes only by
    creating the first current view after the frozen prefix and every supported
    migration source were positively absent or read successfully. Search
    queries never invoke adoption or probe missing views. Any unknown/failing
    read aborts without a view, remains visibly unindexed or failed in search,
    and is retryable. An already-durable carryover quarantine is positively known
    prior loss: adoption creates a usable view with an empty history prefix and
    persistent warning while retaining the artifact. Direct declares a null
    legacy facet and owns durable native JSONL, native resume, and Reload behind
    the provider boundary (section 13). OpenCode remains directory-scoped;
    released directoryless recovery is deferred.
12. A successful active newest-history load returns before scheduling the
    native drift check for the current binding. No other read or execution
    path schedules it. Equal pending eligibility coalesces, changed exact
    eligibility supersedes it, and every result revalidates execution
    ownership. The provider watermark is `(ordinal, at)` for the newest
    evidence of native history, including imported inputs without a client ID
    and qualifying notices. V4 stores the pair on the view; legacy reads it
    by a descending scan (section 10.3). A newer tail emits only a transient
    operational warning; there is no ledger notice, persisted warning state, cache, or
    cooldown. Ownership is concurrent-exclusive: non-concurrent external use
    is the reload product case, not a violation.
13. Permission lifecycle is durable typed history with one
    integration-generated `permissionOccurrenceId` UUID per native occurrence.
    Requested and terminal events reuse that UUID; provider-native request IDs
    stay private. A requested event carries the exact ephemeral response
    capability, whose occurrence ID must equal the lifecycle fact, and core
    appends `permission-resolved` only after invoking it successfully. UUID is
    identity, possession is authority, and restarted rows are inert. Unowned
    events log and drop without synthetic correlation.
    Ledger schema v1 keeps durable key `incarnation`; only the codec translates
    it, ignoring an old extra `requestId`, so no row rewrite or dual public
    field exists.
14. Shares are self-contained snapshots copied at publish (the existing
    product behavior); they never read the ledger afterward, are
    unaffected by reload or view deletion, and L8 has no exceptions.
15. Manual reload atomically demotes the replaced view and promotes staging.
    Bounded batches then delete the old rows off the loop. There is no `retained`
    status, no retained reads, no disk reporting, no GC policy, no undo;
    stale-view requests receive the same typed error either way; the
    same database file is reused — a fresh database per reload is
    rejected because it would resurrect pointer-file machinery — and
    freed pages are reused or reclaimed by incremental vacuum.
16. Handoff staging is an in-memory validated plan; the durable decision
    record contains the target identity/configuration and the captured
    `(transcriptViewId, ordinal)` watermark; carryover is recomputed
    from that watermark, including after restart; the decision is
    written only after sink close and a verified `wal_checkpoint(FULL)`
    (zero busy frames), with an empty future-turn queue; the pending
    fence blocks admission and publication only, and reads stay
    available.
17. Export privacy: authenticated ordinary user export captures a pinned
    current-view watermark, strips `providerMeta`, excludes session rows and
    their native refs, and preserves original ordinals. The typed response
    discloses semantic filtering; Markdown carries only nonzero omission counts,
    and XML carries them only in an optional compact `<omitted .../>` element
    whose positive attributes follow canonical category order. XML carries no
    requested exclusions or zero counts. Entry roles and types replace
    redundant rendered category and timestamp labels. A raw support export for
    explicit diagnostics is separate.
18. The storage engine is SQLite via `rusqlite`: one database per chat
    holding the current view and transient staging; `transcript_views`
    is the sole current-view authority under a one-current partial
    unique index; the view stores `content_start_ordinal` and the provider
    watermark; canonical JSON payloads over normalized query
    keys; WAL with `synchronous=NORMAL` (FULL is configuration); one
    transaction per event committed inside the synchronous append; one
    protocol checkpoint, verified, before the ownership-journal
    decision; `user_version` validated with lazy transactional
    migration; no persisted ordinal counter; no routine integrity scans,
    with lazy per-chat corruption fencing; backups via the backup API or
    `VACUUM INTO`; bounded warm operations on the controller loop and cold
    work off it; the ownership journal stays a separately synced file; the
    workspace FTS search database stays separate, derived, and
    rebuildable, with replaced-view entries deletable and per-chat
    ordering between commits and view replacement.
19. Forkability is decided by the owning integration, not core, and a
    fork that cannot be native is offered rather than substituted: the
    request states whether a handoff fork is acceptable, the integration
    refuses when it is not, and the client asks the user. Core never
    reads `providerMeta` to decide, never falls back silently, and never
    raises the question for providers that cannot fork natively or for
    core-authored and presentation-only error rows, which resolve to the
    preceding conversational provider row. A fork with a native session seeds its feed from that session; a
    handoff fork keeps the frozen projection.
20. The handoff boundary is a durable `agent-switch` row rather than a
    marker synthesized from carryover segments at read time, so it
    survives chat switch, reload, continuation, and fork. Handoff writes
    it past the captured watermark and advances `content_start_ordinal`
    past it, keeping the marker with the owner it closes; roll-forward
    adopts an existing marker instead of appending a second.
21. Carryover fork is complete at cutover for every provider;
    native-fidelity fork ships only where reliable (Claude, Codex, and
    OpenCode via the provider's server-side message-boundary fork);
    target-chat creation builds the ledger fully and registers
    last, with unregistered-directory startup cleanup and fork-orphan
    provider artifacts as a named accepted loss.
22. Raw HTTP history paging validates an expected view before reading, performs one
    bounded raw-ordinal page read, reports `pageNewestOrdinal` as the clamped raw
    interval ceiling, and returns the oldest raw ordinal as
    `nextBeforeOrdinal` when more dense rows precede it, even when no messages
    render. The client owns visible-row demand: it validates every response and
    follows strictly decreasing ordinals until it has enough rows or reaches
    null. No opaque cursor, presentation-sized server scan, second existence
    query, or third transcript identity exists.
23. The selected browser transcript never trims either edge during active
    append, paging, or scroll mutations. Combined-tool mode may park bounded
    inactive transcript windows and their reading targets for warm chat
    returns. Browser reload, an ineligible or invalidated window, and
    non-combined mode restore the bounded recent cache, including its raw
    earlier-page continuation, and page older rows from the ledger. The
    three-minute live-edge prune timer and its state machine are deleted.
24. Pinned OpenCode V1 automatic compaction is marker-routed: OpenCode marks
    its compaction control and continuation parts, the runtime adopts them
    into the owning turn's route, and a successful summary publishes one
    informational compaction boundary before the turn continues with
    user-facing output. An unmarked or failed compaction surfaces as that
    operation's visible failure. Session-latest continuation routing stays
    deleted. Native Reload reconstruction and directoryless legacy import
    remain explicit follow-ups.
25. Preambles are provider-neutral core composition. The current catalog
    and the chat's explicit ordered selection resolve once at the first
    ordinary input after a lifecycle or selection-change boundary. New
    independent chats use server defaults when selection is omitted; explicit
    empty means none; forks and continuations clone source-current IDs at
    revision zero; agent switches preserve selection. Project limits and `enabled` filter only
    automatic defaults. Manual selections apply in every project.
    Missing IDs remain selected but are skipped. Each active `{{chat_id}}`
    in an eligible body expands to that target chat's 16-digit ID, escaped tokens
    become literal, and unsupported variables remain unchanged; catalog
    validation applies the same fixed-length rendering before persistence. A nonempty slash-leading provider
    command is rejected before admission and leaves the boundary armed; core
    does not change native slash-command parsing. A matched application is one
    adjacent atomic notice/input group with a transient receipt-covered prefix
    whose digest hashes exact UTF-16 code units in little-endian order;
    a zero match still stores the boundary proof. Reload and native-fidelity
    fork use exact ledger evidence to strip and reconstruct the application,
    fail closed on an unprovable leading Garcon frame, and tolerate evidence
    absent from native history after commit-before-dispatch failure. Core
    flushes current registry state before Reload can delete the only zero-match
    proof. Provider integrations retain their existing opaque-prompt and
    normalized-history contracts without provider-specific preamble logic.
26. Preamble catalog identity is canonical server-generated UUID v4 with
    permanent tombstones. Existing-chat Save is registry-first and
    provider-independent: it never changes current work, arms the next ordinary
    input, and appends a distinct idempotent title-only update notice. Save and
    direct/queued admission serialize through one internal lock. The accepted
    registry-commit/notice-crash gap loses only configuration presentation;
    application remains an adjacent atomic notice/input group with exact native
    sanitation evidence.
27. Ledger storage reduction keeps in-file staging. Reload, Clear and
    ClearBefore stage the replacement view inside the chat's
    `ledger-v4.sqlite`, packed into blocks batch by batch, promote it in one
    transaction on the loop, delete the replaced view in bounded off-loop
    batches, and return the freed pages with bounded `incremental_vacuum`
    steps. A freelist above 64 pages independently triggers maintenance.
    Building a fresh file and renaming it over the ledger was rejected:
    it reclaims space at cutover
    instead of a few idle steps later and has the same peak disk use, but it
    needs a new tmp-file lifecycle (sweep, fsync, rename, directory fsync and
    rollback), a checkout that drains every pin and cold-reopens the writer on
    the interactive path, and rename retries on Windows, where any open handle
    blocks the rename. A legacy-only chat is first rewritten through the
    upgrade seam and then reloaded or cleared on version 4.

Also resolved across revisions: store-what-you-showed with one core ledger and
view-wide ordinals; pre-V5 adoption reconstructing the served composite from
the frozen prefix strictly before the current binding plus the explicit legacy
facet; and no V4 migration or dual-serving period.
