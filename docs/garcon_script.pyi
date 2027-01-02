# What agents read
#
# First prompt. The new chat’s agent reads the prompt directly.
#
#     Review the sign-in page.
#
# With a preamble, the same first prompt looks like this.
#
#     <garcon-preambles version="1">
#     Check keyboard access.
#     </garcon-preambles>
#
#     <!-- garcon-preamble-input --> Review the sign-in page.
#
# Received message. The receiving chat’s agent reads one envelope per delivery.
# The saved title is optional. A closing tag in the body is escaped.
#
#     <garcon-message from="1787974832309199" name="audit: Forms &amp; links">
#     Print &lt;/garcon-message> in the example.
#     </garcon-message>
#
# Without a saved title or with hide_name=True
#
#     <garcon-message from="1787974832309199">
#     Review complete.
#     </garcon-message>
#
# With hide_chat_id=True and a saved title
#
#     <garcon-message name="audit: Forms &amp; links">
#     Review complete.
#     </garcon-message>
#
# With hide_sender=True or both reply fields hidden
#
#     <garcon-message>
#     Review complete.
#     </garcon-message>
#
# Scheduled action. At run time the scheduled chat’s agent reads the action.
#
#     <garcon-schedule-action>
#     Check A &amp; B.
#     </garcon-schedule-action>
#
# With an empty body
#
#     <garcon-schedule-action />
#
# Message titles, type, color and collapsible do not change the agent’s input.
# Transcript notes are not sent to the agent. A script can read them with
# read_chat(..., include=["diagnostics"]).

# The calling agent receives the value of return 54 as JSON.
# <garcon-script-result status="ok">
# 54
# </garcon-script-result>
#
# A computed None, for example return chat_data.get("missing"), gives JSON null.
# <garcon-script-result status="ok">
# null
# </garcon-script-result>
#
# Without return, the result is empty. The calls were still carried out.
# <garcon-script-result status="ok" />
#
# A bare return or return None sends nothing. So does falling through after
# no calls or only send_message and reply_parent. If another block got BUSY,
# even a silent block sends the empty result when it finishes.
#
# fail("Check the result.") on line 3 after add_row
# <garcon-script-result status="error" code="SCRIPT_FAILED" line="3" phase="runtime">
# Check the result.
# Already done: 0 add_row: accepted
# </garcon-script-result>
#
# While approval is pending the agent receives nothing. If a person refuses
# the request, the calling agent receives an error.
# <garcon-script-result status="error" code="USER_DENIED" function="create_schedule" call-index="0" phase="host">
# The user denied the script operation
# </garcon-script-result>
#
# <garcon-script-result status="error" code="BUSY" phase="host">
# This garcon-script was ignored. An earlier garcon-script in this chat is still running. Do not send another one until its result has arrived. It will arrive by itself.
# </garcon-script-result>
#
# <garcon-script-result status="error" code="COMMAND_LIMIT_REACHED" phase="limit">
# Not run: 25 commands used since the last message. Sum up what is done, name open helper chats, and wait for a new message. Further blocks get no answer. Messages from other chats start a fresh limit. Workflow reports still arrive, but allow no further blocks.
# </garcon-script-result>
#
# An unknown outcome needs checking before retrying.
# <garcon-script-result status="unknown" code="DELIVERY_UNKNOWN" function="send_message" call-index="1" phase="host" chat-data-status="discarded">
# A recipient may have received the message.
# Already done: 0 start_child_chat 1796000000000001: accepted
# Already done: 1 send_message 1796000000000002: unknown
# </garcon-script-result>

# A workflow reports to the agent in the starting chat. A question sends
# nothing. Use get_child_workflow to read pending questions.
# <garcon-message from-run="1700000000000001">
# Workflow completed. "Review"
# 42
# </garcon-message>

from typing import Callable, Literal, Mapping, NoReturn, NotRequired, Protocol, TypedDict, overload

class PreambleGroup(TypedDict):
    guidance: NotRequired[str]
    exports: NotRequired[list[Callable[..., object]]]

class _Preamble(Protocol):
    def __call__(self, *, name: str, groups: dict[str, PreambleGroup], description: str = ..., version: str = ...) -> None: ...

preamble: _Preamble

Value = bool | int | float | str | list["Value"] | dict[str, "Value"]

Result = bool | int | float | str | list["Result"] | dict[str, "Result"] | tuple["Result", ...] | None

args: dict[str, Value]
chat_data: dict[str, Value]

Rule = Literal["allow", "deny", "ask"]

class Rules(TypedDict):
    run_child_chats: NotRequired[Rule]
    archive_child_chat: NotRequired[Rule]
    delete_child_chat: NotRequired[Rule]
    run_chats: NotRequired[Rule]
    read_chats: NotRequired[Rule]
    send_message: NotRequired[Rule]
    manage_chats: NotRequired[Rule]
    archive_chat: NotRequired[Rule]
    fork_chat: NotRequired[Rule]
    answer_requests: NotRequired[Rule]
    reply_parent: NotRequired[Rule]
    schedules: NotRequired[Rule]
    workflows: NotRequired[Rule]
    snippets: NotRequired[Rule]
    read_tickets: NotRequired[Rule]
    write_tickets: NotRequired[Rule]
    preamble_data: NotRequired[Rule]

ScriptPermissions = Literal["off", "read-only", "standard", "privileged"] | Rules

PermissionMode = Literal["default", "acceptEdits", "manualBypass", "bypassPermissions", "plan"]

class ChatReceipt(TypedDict):
    chat_id: str

class ResumedTurn(ChatReceipt):
    delivery: Literal["started", "steered"]

class ParentReply(TypedDict):
    delivery: Literal["started", "steered", "queued"]

class MessageReceipt(ChatReceipt):
    status: Literal["delivered", "queued"]

class ChatSummary(ChatReceipt):
    executor_id: str
    title: str
    agent_id: str
    project_path: str
    tags: list[str]
    pinned: bool
    unread: bool
    archived: bool
    phase: Literal["idle", "running", "stopping", "reconnecting"]
    last_turn: NotRequired[Literal["failed", "interrupted"]]
    parent_chat_id: NotRequired[str]
    model: NotRequired[str]
    provider_id: NotRequired[str]
    endpoint_id: NotRequired[str]
    created_at: NotRequired[str]
    last_activity_at: NotRequired[str]

class ChildSummary(ChatSummary):
    ref: NotRequired[str]

class ChildPage(TypedDict):
    items: list[ChildSummary]
    total: int
    next_offset: NotRequired[int]

class ChatPage(TypedDict):
    items: list[ChatSummary]
    total: int
    next_offset: NotRequired[int]

class Snippet(TypedDict):
    ordinal: int
    role: Literal["user", "assistant", "tool", "system"]
    timestamp: NotRequired[str]
    text: str

class SearchMatch(ChatReceipt):
    transcript_view_id: str
    score: float
    matched_message_count: int
    snippets: list[Snippet]

class FailedChat(ChatReceipt):
    transcript_view_id: NotRequired[str]
    stage: Literal["adoption", "ledger", "indexing"]
    error_code: str
    indexed_through_ordinal: NotRequired[int]
    target_through_ordinal: NotRequired[int]
    recovery: Literal["source-required", "index-retry", "unknown"]

class SearchIndex(TypedDict):
    indexed_chat_count: int
    pending_chat_count: int
    failed_chat_count: int
    unindexed_chat_count: int
    unsupported_chat_count: int
    results_truncated: bool
    failed_chats: list[FailedChat]
    failed_chats_omitted_count: int

class SearchResult(TypedDict):
    items: list[SearchMatch]
    total: int
    next_offset: NotRequired[int]
    query: str
    index: SearchIndex
    removed_stale_result_count: int

Category = Literal["tool-calls", "tool-results", "reasoning", "permissions", "diagnostics", "handoffs"]

class ChatImage(TypedDict):
    data: str
    name: str
    mime_type: NotRequired[str]

class CommandContext(TypedDict):
    executor_id: str
    project_path: str

class CommandOutcome(TypedDict):
    outcome: Literal["finished", "failed", "interrupted", "unknown"]
    exit_code: NotRequired[int]
    signal: NotRequired[str]
    capture: Literal["complete", "truncated", "incomplete"]
    cwd: dict[str, str]

class UserMessage(TypedDict):
    type: Literal["user-message"]
    timestamp: str
    content: str
    images: NotRequired[list[ChatImage]]
    metadata: NotRequired[dict[str, Value]]
    presentation: NotRequired[dict[str, Value]]

class AssistantMessage(TypedDict):
    type: Literal["assistant-message"]
    timestamp: str
    content: str
    questions: NotRequired[dict[str, Value]]

class TextMessage(TypedDict):
    type: Literal["assistant-progress", "thinking", "error"]
    timestamp: str
    content: str

class CommandOutput(TypedDict):
    type: Literal["command-output"]
    timestamp: str
    command_id: str
    channel: Literal["stdout", "stderr"]
    format: Literal["plain", "markdown"]
    content: str
    context: NotRequired[CommandContext]
    offset: int

class CommandResult(TypedDict):
    type: Literal["command-result"]
    timestamp: str
    command_id: str
    result: CommandOutcome
    content: str

class ToolUse(TypedDict):
    type: Literal["tool-use"]
    timestamp: str
    tool_id: str
    tool: str
    input: dict[str, Value]

class ToolResult(TypedDict):
    type: Literal["tool-result"]
    timestamp: str
    tool_id: str
    content: Value
    is_error: bool
    primary_text_items: NotRequired[list[int]]

class TranscriptNotice(TypedDict):
    type: Literal["transcript-notice"]
    timestamp: str
    content: str
    detail: NotRequired[dict[str, Value]]
    title: NotRequired[str]

class CliRow(TypedDict):
    type: Literal["cli-row"]
    timestamp: str
    content: str
    presentation: dict[str, Value]
    format: Literal["plain", "markdown"]
    title: NotRequired[str]
    disclosure: Literal["expanded", "collapsed"]

class PermissionRequest(TypedDict):
    type: Literal["permission-request"]
    timestamp: str
    permission_occurrence_id: str
    requested_tool: ToolUse
    reason: NotRequired[str]

class PermissionResolved(TypedDict):
    type: Literal["permission-resolved"]
    timestamp: str
    permission_occurrence_id: str
    allowed: bool
    question_response: NotRequired[dict[str, Value]]

class PermissionCancelled(TypedDict):
    type: Literal["permission-cancelled"]
    timestamp: str
    permission_occurrence_id: str
    reason: NotRequired[Value]

class PermissionExpired(TypedDict):
    type: Literal["permission-expired"]
    timestamp: str
    permission_occurrence_id: str

class Compaction(TypedDict):
    type: Literal["compaction"]
    timestamp: str
    trigger: Literal["manual", "auto"]
    summary: str
    pre_tokens: NotRequired[float]
    post_tokens: NotRequired[float]

class AgentSwitch(TypedDict):
    type: Literal["agent-switch"]
    timestamp: str
    from_agent_id: str
    to_agent_id: str
    from_model: NotRequired[str]
    to_model: NotRequired[str]
    from_executor_id: NotRequired[str]
    to_executor_id: NotRequired[str]

class ScriptUpdate(TypedDict):
    type: Literal["garcon-script-update"]
    timestamp: str
    tool_id: str
    update_id: str
    kind: Literal["child", "watch"]
    status: Literal["ok", "error", "unknown"]
    count: int
    code: NotRequired[str]
    request_view_id: str
    request_ordinal: int

Message = (
    UserMessage
    | AssistantMessage
    | TextMessage
    | CommandOutput
    | CommandResult
    | ToolUse
    | ToolResult
    | TranscriptNotice
    | CliRow
    | PermissionRequest
    | PermissionResolved
    | PermissionCancelled
    | PermissionExpired
    | Compaction
    | AgentSwitch
    | ScriptUpdate
)

class TranscriptRow(TypedDict):
    text_truncated: NotRequired[bool]
    ordinal: int
    message: Message

class ChatWindow(ChatReceipt):
    transcript_view_id: str
    messages: list[TranscriptRow]
    truncated: bool

class AddedRow(ChatReceipt):
    transcript_view_id: str
    ordinal: int
    duplicate: bool

class QuestionOption(TypedDict):
    option_id: str
    label: str

class PendingQuestion(TypedDict):
    question_id: str
    text: str
    multiple: bool
    options: list[QuestionOption]
    free_text: bool
    notes: bool
    secret: NotRequired[bool]

class PendingRequest(TypedDict):
    request_id: str
    kind: Literal["permission", "question"]
    tool: NotRequired[str]
    summary: NotRequired[str]
    input: NotRequired[str]
    questions: NotRequired[list[PendingQuestion]]

class QuestionAnswer(TypedDict):
    question_id: str
    option_ids: list[str]
    text: NotRequired[str]
    notes: NotRequired[str]

class ChatStatus(ChatReceipt):
    executor_id: str
    agent_id: str
    phase: Literal["idle", "running", "stopping", "reconnecting"]
    last_turn: NotRequired[Literal["failed", "interrupted"]]
    queue_count: int
    queue_paused: bool
    pending_requests: list[PendingRequest]

class Agent(TypedDict):
    agent_id: str
    label: str
    permission_modes: list[PermissionMode]
    reasoning_efforts: list[Literal["none", "low", "medium", "high", "xhigh", "max", "ultra", "persistent"]]
    default_model: str
    supports_steering: bool
    supports_fork: bool

class Model(TypedDict):
    model: str
    label: str
    provider_id: NotRequired[str]
    provider_name: NotRequired[str]
    endpoint_id: NotRequired[str]

class AgentPage(TypedDict):
    items: list[Agent]
    total: int
    next_offset: NotRequired[int]
    executor_id: str

class ModelPage(TypedDict):
    items: list[Model]
    total: int
    next_offset: NotRequired[int]
    executor_id: str
    unavailable: NotRequired[str]

class PreambleScopeRule(TypedDict):
    project_path: str
    include_nested: bool
    executor_id: NotRequired[str]

class PreambleScope(TypedDict):
    type: Literal["global", "project-paths"]
    rules: NotRequired[list[PreambleScopeRule]]

class PreambleSummary(TypedDict):
    id: str
    kind: Literal["text", "script"]
    alias: NotRequired[str]
    title: str
    scope: PreambleScope
    is_default: bool
    description: NotRequired[str]
    groups: NotRequired[list[str]]

class SnippetReceipt(TypedDict):
    id: str
    title: str
    alias: str | None
    revision: str

class SnippetEntry(SnippetReceipt):
    kind: Literal["text", "script"]
    content: str
    default_arguments: str | None
    groups: dict[str, list[str]]
    automatic: bool
    built_in: bool
    error: str | None

class ScriptCheck(TypedDict):
    ok: bool
    bytes: NotRequired[int]
    name: NotRequired[str]
    groups: NotRequired[dict[str, list[str]]]
    error: NotRequired[str]
    line: NotRequired[int | None]

class PreamblePage(TypedDict):
    items: list[PreambleSummary]
    total: int
    next_offset: NotRequired[int]

class ExportFile(ChatReceipt):
    path: str
    total_bytes: int
    expires_at: str

class Document(ChatReceipt):
    document: str
    total_bytes: int
    next_cursor: NotRequired[str]

Busy = Literal["queue", "skip"]

class ScheduleTarget(TypedDict):
    schedule_id: str

class ScheduleSummary(ScheduleTarget):
    enabled: bool
    next_run_at: str

class ScheduleList(TypedDict):
    items: list[ScheduleSummary]
    total: int
    next_offset: NotRequired[int]
    revision: int

class ScheduleReceipt(ScheduleTarget):
    revision: int

class CreateScheduleReceipt(ScheduleReceipt):
    next_run_at: str

class ScheduleDetail(ScheduleSummary):
    revision: int
    body: str
    busy: Busy
    interval_minutes: NotRequired[int]
    end_at: NotRequired[str]

class ScheduleRun(ScheduleTarget):
    at: str
    outcome: Literal["created-chat", "started-workflow", "sent", "queued", "skipped-busy", "missed", "failed"]

class ScheduleHistory(TypedDict):
    items: list[ScheduleRun]

Priority = Literal[0, 1, 2, 3]

Status = Literal["open", "in-progress", "in-review", "closed"]

Resolution = Literal["done", "canceled"]

LinkKind = Literal["blocks", "related"]

class ExecutorOwner(TypedDict):
    kind: Literal["executor"]
    executor_id: str

class ChatOwner(TypedDict):
    kind: Literal["chat"]
    chat_id: str

class UserOwner(TypedDict):
    kind: Literal["user"]
    owner_key: str

Owner = ExecutorOwner | ChatOwner | UserOwner

class ExecutorActor(ExecutorOwner):
    declared_chat_id: NotRequired[str]

class ChatActor(ChatOwner):
    provenance: Literal["observed"]

class UserActor(TypedDict):
    kind: Literal["user"]
    username: str
    principal_mode: Literal["authenticated", "local"]
    declared_chat_id: NotRequired[str]
    workflow_run_id: NotRequired[str]

Actor = ExecutorActor | ChatActor | UserActor

class _Clear: ...

Labels = list[str]

class TicketPatch(TypedDict):
    title: NotRequired[str]
    description: NotRequired[str]
    project: NotRequired[str]
    priority: NotRequired[Priority]
    labels: NotRequired[Labels]
    assignee: NotRequired[Owner | _Clear]
    parent_id: NotRequired[str | _Clear]
    status: NotRequired[Literal["open", "in-progress", "in-review"]]

class Collection(TypedDict):
    store_id: str
    collection_revision: int

class Reference(TypedDict):
    id: str
    revision: int

class TicketReceipt(Collection):
    ticket_id: str
    revision: int
    status: Status
    comment: NotRequired[Reference]
    related_ticket: NotRequired[Reference]

class TicketFields(Reference):
    number: int
    title: str
    project: str
    status: Status
    resolution: NotRequired[Resolution]
    priority: Priority
    labels: Labels
    assignee: NotRequired[Owner]
    parent_id: NotRequired[str]
    created_at: str
    updated_at: str
    created_by: Actor

class TicketSummary(TicketFields):
    blocked_by_count: int
    comment_count: int

class Ticket(TicketFields):
    description: NotRequired[str]

class TicketPage(Collection):
    items: list[TicketSummary]
    next_before_number: NotRequired[int]

class TicketLink(TypedDict):
    source_id: str
    target_id: str
    kind: LinkKind

class TicketComment(Reference):
    ticket_id: str
    sequence: int
    body: NotRequired[str]
    deleted_at: NotRequired[str]
    author: Actor
    created_at: str
    updated_at: str
    can_edit: bool

class SequencePage(Collection):
    next_before_sequence: NotRequired[int]

class CommentPage(SequencePage):
    items: list[TicketComment]

class TicketDetail(Collection):
    ticket: Ticket
    links: list[TicketLink]
    comments: CommentPage

class TicketSource(ChatReceipt):
    transcript_view_id: str
    ordinal: int

class Activity(TypedDict):
    sequence: int
    ticket_id: str
    at: str
    actor: Actor
    source: NotRequired[TicketSource]

class CreatedTicket(TicketFields):
    description: str

class Creation(Activity):
    action: Literal["created"]
    ticket: CreatedTicket

class TextChange(TypedDict):
    field: Literal["title", "description", "project"]
    before: str
    after: str

class StatusChange(TypedDict):
    field: Literal["status"]
    before: Status
    after: Status

class PriorityChange(TypedDict):
    field: Literal["priority"]
    before: Priority
    after: Priority

class LabelChange(TypedDict):
    field: Literal["labels"]
    before: list[str]
    after: list[str]

class ResolutionChange(TypedDict):
    field: Literal["resolution"]
    before: NotRequired[Resolution]
    after: NotRequired[Resolution]

class OwnerChange(TypedDict):
    field: Literal["assignee"]
    before: NotRequired[Owner]
    after: NotRequired[Owner]

class ParentChange(TypedDict):
    field: Literal["parent_id"]
    before: NotRequired[str]
    after: NotRequired[str]

FieldChange = TextChange | StatusChange | PriorityChange | LabelChange | ResolutionChange | OwnerChange | ParentChange

class Modification(Activity):
    action: Literal["updated", "claimed", "released", "closed", "reopened"]
    changes: list[FieldChange]

class CommentActivity(Activity):
    action: Literal["comment-added", "comment-edited", "comment-removed"]
    comment_id: str
    before: NotRequired[str]
    after: NotRequired[str]

class LinkActivity(Activity, TicketLink):
    action: Literal["linked", "unlinked"]

class TicketHistory(SequencePage):
    items: list[Creation | Modification | CommentActivity | LinkActivity]

@overload
def get_preamble_data() -> dict[str, Value]: ...
@overload
def get_preamble_data(key: str, *, default: Value = ...) -> Value: ...
def set_preamble_data(key: str, value: Value) -> None: ...
def delete_preamble_data(key: str) -> None: ...
# Ends the block and sends the calling agent a SCRIPT_FAILED error.
def fail(message: str) -> NoReturn: ...
def chat_id() -> str: ...
# First prompt in a new independent chat.
# With copy_history=True the prompt follows a copy of the current chat through this request.
# If preambles is omitted, matching automatic prompts precede the first prompt.
@overload
def start_chat(
    prompt: str,
    *,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    preambles: list[str] = ...,
    title: str = ...,
    copy_history: bool = ...,
    executor_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> ChatReceipt: ...
@overload
def start_chat(
    prompt: str,
    *,
    model: str,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    preambles: list[str] = ...,
    title: str = ...,
    copy_history: bool = ...,
    executor_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
    agent_id: str = ...,
    provider_id: str = ...,
) -> ChatReceipt: ...
# First prompt in a new child chat.
@overload
def start_child_chat(
    prompt: str,
    *,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    preambles: list[str] = ...,
    title: str = ...,
    copy_history: bool = ...,
    executor_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
    ref: str = ...,
) -> ChatReceipt: ...
@overload
def start_child_chat(
    prompt: str,
    *,
    model: str,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    preambles: list[str] = ...,
    title: str = ...,
    copy_history: bool = ...,
    executor_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
    agent_id: str = ...,
    provider_id: str = ...,
    ref: str = ...,
) -> ChatReceipt: ...
# Received message in the target chat, including when steering.
@overload
def resume_chat(
    chat_id: str,
    prompt: str,
    *,
    agent_id: str = ...,
    provider_id: str = ...,
    endpoint_id: str = ...,
    model: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: Literal[False] = ...,
) -> ResumedTurn: ...
@overload
def resume_chat(
    chat_id: str,
    prompt: str,
    *,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: bool,
) -> ResumedTurn: ...
# Received message in the child chat, including when steering.
@overload
def resume_child_chat(
    chat_id: str,
    prompt: str,
    *,
    agent_id: str = ...,
    provider_id: str = ...,
    endpoint_id: str = ...,
    model: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: Literal[False] = ...,
) -> ResumedTurn: ...
@overload
def resume_child_chat(
    chat_id: str,
    prompt: str,
    *,
    message_title: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: bool,
) -> ResumedTurn: ...
def stop_chat(chat_id: str) -> ChatReceipt: ...
def stop_child_chat(chat_id: str) -> ChatReceipt: ...
def archive_child_chat(chat_id: str) -> ChatReceipt: ...
def delete_child_chat(chat_id: str) -> ChatReceipt: ...
# Received message for each recipient. hide_sender omits both sender fields.
def send_message(
    recipients: str | list[str],
    body: str,
    *,
    hide_sender: bool = ...,
) -> list[MessageReceipt]: ...
# Received message in the parent. hide_chat_id and hide_name affect only the agent.
# People still see the sender. type, color, title and collapsible style the card.
def reply_parent(
    body: str,
    *,
    hide_chat_id: bool = ...,
    hide_name: bool = ...,
    title: str = ...,
    collapsible: bool = ...,
    color: str = ...,
    type: Literal["notice", "info", "error"] = ...,
) -> ParentReply: ...
Json = None | bool | int | float | str | list["Json"] | dict[str, "Json"]

WorkflowStatus = Literal["running", "awaiting-decision", "needs-attention", "completed", "failed", "stopped", "abandoned"]

class SavedWorkflow(TypedDict):
    dropped_defaults: NotRequired[list[str]]
    error: NotRequired[str]
    workflow_id: str
    name: str
    revision: int
    inputs: dict[str, str]

class WorkflowSource(SavedWorkflow):
    source: str

class SavedWorkflowPage(TypedDict):
    items: list[SavedWorkflow]
    total: int
    next_offset: NotRequired[int]

class WorkflowReceipt(TypedDict):
    run_id: str

class WorkflowSummary(WorkflowReceipt):
    name: str
    workflow_id: NotRequired[str]
    revision: NotRequired[int]
    status: WorkflowStatus
    archived: NotRequired[bool]
    ref: NotRequired[str]
    created_at: NotRequired[str]
    updated_at: NotRequired[str]

class WorkflowPage(TypedDict):
    items: list[WorkflowSummary]
    total: int
    next_offset: NotRequired[int]

class WorkflowStatusOnly(TypedDict):
    name: str
    status: WorkflowStatus

class WorkflowChoice(TypedDict):
    id: str
    fields: dict[str, Value]

class WorkflowQuestion(TypedDict):
    question_id: str
    text: str
    choices: list[WorkflowChoice]

class WorkflowStep(TypedDict):
    step_id: str
    attempt: int
    status: str
    line: int | None
    error: str | None
    can_retry: bool

class WorkflowRun(WorkflowSummary):
    result: NotRequired[Json]
    text: NotRequired[str]
    next_offset: NotRequired[int]
    error: NotRequired[str]
    questions: list[WorkflowQuestion]
    steps: list[WorkflowStep]
    chat_ids: list[str]
    total_chats: int
    launches: int
    max_launches: int

class WorkflowProjectInput(TypedDict):
    executor_id: NotRequired[str]
    project_path: str

class WorkflowModelInput(TypedDict):
    executor_id: NotRequired[str]
    agent_id: str
    model: str
    provider_id: NotRequired[str]
    endpoint_id: NotRequired[str]
    reasoning_effort: NotRequired[str]

WorkflowInputs = Mapping[str, Value | WorkflowProjectInput | WorkflowModelInput]

# The calling agent receives a report when the run ends or a step fails or stalls.
# A question waits silently until someone answers it.
@overload
def start_child_workflow(
    *,
    workflow: str,
    inputs: WorkflowInputs = ...,
    title: str = ...,
    ref: str = ...,
    max_launches: int = ...,
    executor_id: str = ...,
    project_path: str = ...,
    endpoint_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> WorkflowReceipt:
    """max_launches defaults to 100 and counts starts, resumes, forks and commands.
    Settings apply only to steps that leave a choice open.
    The entire script block, including inline workflow source, must fit in 64 KiB.
    """
    ...
@overload
def start_child_workflow(
    *,
    workflow: str,
    inputs: WorkflowInputs = ...,
    title: str = ...,
    ref: str = ...,
    max_launches: int = ...,
    executor_id: str = ...,
    project_path: str = ...,
    agent_id: str = ...,
    provider_id: str = ...,
    endpoint_id: str = ...,
    model: str,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> WorkflowReceipt:
    ...
@overload
def start_child_workflow(
    *,
    source: str,
    inputs: WorkflowInputs = ...,
    title: str = ...,
    ref: str = ...,
    max_launches: int = ...,
    executor_id: str = ...,
    project_path: str = ...,
    endpoint_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> WorkflowReceipt:
    ...
@overload
def start_child_workflow(
    *,
    source: str,
    inputs: WorkflowInputs = ...,
    title: str = ...,
    ref: str = ...,
    max_launches: int = ...,
    executor_id: str = ...,
    project_path: str = ...,
    agent_id: str = ...,
    provider_id: str = ...,
    endpoint_id: str = ...,
    model: str,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> WorkflowReceipt:
    ...
def get_saved_workflow(workflow_id: str) -> WorkflowSource: ...
def create_saved_workflow(source: str) -> SavedWorkflow: ...
def update_saved_workflow(workflow_id: str, source: str, *, expected_revision: int = ...) -> SavedWorkflow: ...
def delete_saved_workflow(workflow_id: str, *, expected_revision: int = ...) -> SavedWorkflow: ...
def list_saved_workflows(*, limit: int = ..., offset: int = ...) -> SavedWorkflowPage: ...
def list_child_workflows(*, limit: int = ..., offset: int = ...) -> WorkflowPage: ...
def get_child_workflow(run_id: str, *, offset: int = ..., limit_bytes: int = ...) -> WorkflowRun | WorkflowStatusOnly: ...
def answer_child_workflow(run_id: str, question_id: str, *, choice: str = ..., fields: dict[str, Value] = ...) -> WorkflowReceipt: ...
def retry_child_workflow(run_id: str, step_id: str, attempt: int) -> WorkflowReceipt: ...
def stop_child_workflow(run_id: str) -> WorkflowReceipt: ...

def list_child_chats(*, limit: int = ..., offset: int = ...) -> ChildPage: ...
def list_chats(*, limit: int = ..., offset: int = ..., filter: str = ...) -> ChatPage: ...
def search_transcripts(
    query: str,
    *,
    limit: int = ...,
    offset: int = ...,
    filter: str = ...,
    sort: Literal["activity", "created", "relevance"] = ...,
    snippet_limit: int = ...,
    role: Literal["user", "assistant", "tool", "system"] = ...,
) -> SearchResult:
    """Return 1–20 snippets per chat (default 3), optionally filtered by author."""
    ...
@overload
def read_chat(
    chat_id: str,
    *,
    include: list[Category | Literal["tools"]] = ...,
    transcript_view_id: str = ...,
    limit: int = ...,
    text_limit: int = ...,
) -> ChatWindow:
    """Limit text to positive character counts. Reread text_truncated rows by ordinal and transcript_view_id without text_limit. If the row exceeds 56 KiB, use export_chat where permitted. Rows of type error and messages received from other chats are included by default; other diagnostics need include."""
    ...
@overload
def read_chat(
    chat_id: str,
    *,
    ordinal: int,
    include: list[Category | Literal["tools"]] = ...,
    transcript_view_id: str = ...,
    before: int = ...,
    after: int = ...,
    text_limit: int = ...,
) -> ChatWindow:
    """Limit text to positive character counts. Reread text_truncated rows by ordinal and transcript_view_id without text_limit. If the row exceeds 56 KiB, use export_chat where permitted. Rows of type error and messages received from other chats are included by default; other diagnostics need include."""
    ...
# add_row and add_chat_row show a row to people. Neither sends its body to the agent.
def add_row(
    body: str,
    *,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    color: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
# This transcript note is not sent to the target chat’s agent.
def add_chat_row(
    chat_id: str,
    body: str,
    *,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    color: str = ...,
    type: Literal["notice", "info", "error"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
def chat_status(chat_id: str = ...) -> ChatStatus: ...
def list_agents(*, limit: int = ..., offset: int = ..., executor_id: str = ...) -> AgentPage: ...
def list_models(
    agent_id: str,
    *,
    limit: int = ...,
    offset: int = ...,
    provider_id: str = ...,
    endpoint_id: str = ...,
    executor_id: str = ...,
) -> ModelPage: ...
def get_snippet(ref: str) -> SnippetEntry: ...
def check_script(source: str) -> ScriptCheck: ...
def create_text_snippet(title: str, text: str, *, alias: str = ..., default_arguments: str = ...) -> SnippetReceipt: ...
def create_script_snippet(source: str, *, title: str = ..., alias: str = ...) -> SnippetReceipt: ...
def update_snippet(ref: str, content: str, *, expected_revision: str) -> SnippetReceipt: ...
def list_preambles(*, limit: int = ..., offset: int = ...) -> PreamblePage: ...
def answer_permission(chat_id: str, request_id: str, decision: Literal["allow", "deny"]) -> ChatReceipt: ...
def answer_question(chat_id: str, request_id: str, answers: list[QuestionAnswer]) -> ChatReceipt: ...
def rename_chat(title: str, *, chat_id: str = ...) -> ChatReceipt: ...
def archive_chat(chat_id: str = ...) -> ChatReceipt: ...
def unarchive_chat(chat_id: str = ...) -> ChatReceipt: ...
def pin_chat(chat_id: str = ...) -> ChatReceipt: ...
def unpin_chat(chat_id: str = ...) -> ChatReceipt: ...
def set_chat_tags(tags: list[str], *, chat_id: str = ...) -> ChatReceipt: ...
@overload
def export_chat(
    chat_id: str = ...,
    *,
    to_file: Literal[False] = ...,
    cursor: str = ...,
    limit_bytes: int = ...,
    format: Literal["markdown", "xml"] = ...,
    exclude: list[Category] = ...,
) -> Document: ...
@overload
def export_chat(
    chat_id: str = ...,
    *,
    to_file: Literal[True],
    format: Literal["markdown", "xml"] = ...,
    exclude: list[Category] = ...,
) -> ExportFile: ...
@overload
def export_handoff(
    chat_id: str = ...,
    *,
    to_file: Literal[False] = ...,
    cursor: str = ...,
    limit_bytes: int = ...,
    context_window_size: int = ...,
) -> Document: ...
@overload
def export_handoff(
    chat_id: str = ...,
    *,
    to_file: Literal[True],
    context_window_size: int = ...,
) -> ExportFile: ...
# Copies history without sending a prompt or starting a turn.
def fork_chat(chat_id: str, *, allow_handoff_fork: bool = ...) -> ChatReceipt: ...
def list_schedules(*, limit: int = ..., offset: int = ...) -> ScheduleList: ...
def get_schedule(schedule_id: str) -> ScheduleDetail: ...
def schedule_history(*, schedule_id: str = ..., limit: int = ...) -> ScheduleHistory: ...
# Scheduled action in this chat when the schedule runs.
@overload
def create_schedule(
    *,
    after: str,
    expected_revision: int = ...,
    busy: Busy = ...,
    body: str = ...,
) -> CreateScheduleReceipt: ...
@overload
def create_schedule(
    *,
    at: str,
    expected_revision: int = ...,
    busy: Busy = ...,
    body: str = ...,
) -> CreateScheduleReceipt: ...
@overload
def create_schedule(
    *,
    every: str,
    expected_revision: int = ...,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
    after: str = ...,
) -> CreateScheduleReceipt: ...
@overload
def create_schedule(
    *,
    every: str,
    at: str,
    expected_revision: int = ...,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
) -> CreateScheduleReceipt: ...
# Scheduled action in this chat when the schedule runs.
@overload
def update_schedule(
    schedule_id: str,
    *,
    expected_revision: int = ...,
    after: str,
    busy: Busy = ...,
    body: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    *,
    expected_revision: int = ...,
    at: str,
    busy: Busy = ...,
    body: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    *,
    expected_revision: int = ...,
    every: str,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
    after: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    *,
    expected_revision: int = ...,
    every: str,
    at: str,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
) -> ScheduleReceipt: ...
def enable_schedule(schedule_id: str, *, expected_revision: int = ...) -> ScheduleReceipt: ...
def disable_schedule(schedule_id: str, *, expected_revision: int = ...) -> ScheduleReceipt: ...
def delete_schedule(schedule_id: str, *, expected_revision: int = ...) -> ScheduleReceipt: ...

class _Tickets:
    clear: _Clear
    @overload
    def list(
        self,
        *,
        project: str = ...,
        status: Status = ...,
        include_closed: bool = ...,
        priority: Priority = ...,
        label: str = ...,
        assignee: Owner | Literal["unassigned"] = ...,
        ready: bool = ...,
        query: str = ...,
        limit: int = ...,
        expected_collection_revision: int = ...,
    ) -> TicketPage: ...
    @overload
    def list(
        self,
        *,
        before_number: int,
        expected_collection_revision: int,
        project: str = ...,
        status: Status = ...,
        include_closed: bool = ...,
        priority: Priority = ...,
        label: str = ...,
        assignee: Owner | Literal["unassigned"] = ...,
        ready: bool = ...,
        query: str = ...,
        limit: int = ...,
    ) -> TicketPage: ...
    @overload
    def read(
        self,
        ticket_id: str,
        *,
        include_description: bool = ...,
        comment_limit: int = ...,
        expected_collection_revision: int = ...,
    ) -> TicketDetail: ...
    @overload
    def read(
        self,
        ticket_id: str,
        *,
        before_comment_sequence: int,
        expected_collection_revision: int,
        include_description: bool = ...,
        comment_limit: int = ...,
    ) -> TicketDetail: ...
    def history(
        self,
        ticket_id: str,
        *,
        limit: int = ...,
        before_sequence: int = ...,
    ) -> TicketHistory: ...
    def create(
        self,
        title: str,
        *,
        description: str = ...,
        project: str = ...,
        priority: Priority = ...,
        labels: Labels = ...,
        assignee: Owner = ...,
        parent_id: str = ...,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def update(
        self,
        ticket_id: str,
        expected_revision: int,
        patch: TicketPatch,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def claim(self, ticket_id: str, expected_revision: int, *, idempotency_key: str = ...) -> TicketReceipt: ...
    def release(
        self,
        ticket_id: str,
        expected_revision: int,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def close(
        self,
        ticket_id: str,
        expected_revision: int,
        resolution: Resolution,
        *,
        comment: str = ...,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def reopen(
        self,
        ticket_id: str,
        expected_revision: int,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def comment(self, ticket_id: str, body: str, *, idempotency_key: str = ...) -> TicketReceipt: ...
    def edit_comment(
        self,
        ticket_id: str,
        expected_revision: int,
        comment_id: str,
        body: str,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def delete_comment(
        self,
        ticket_id: str,
        expected_revision: int,
        comment_id: str,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def link(
        self,
        ticket_id: str,
        expected_revision: int,
        target_id: str,
        target_revision: int,
        kind: LinkKind,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...
    def unlink(
        self,
        ticket_id: str,
        expected_revision: int,
        target_id: str,
        target_revision: int,
        kind: LinkKind,
        *,
        idempotency_key: str = ...,
    ) -> TicketReceipt: ...

tickets: _Tickets
