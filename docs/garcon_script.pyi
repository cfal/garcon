from typing import Callable, Literal, NotRequired, Protocol, TypedDict, overload

class PreambleGroup(TypedDict):
    guidance: NotRequired[str]
    exports: NotRequired[list[Callable[..., object]]]

class _Preamble(Protocol):
    def __call__(self, *, name: str, groups: dict[str, PreambleGroup], description: str = ..., version: str = ...) -> None: ...

preamble: _Preamble

Value = bool | int | float | str | list["Value"] | dict[str, "Value"]

args: dict[str, Value]
persist: dict[str, Value]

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
    read_tickets: NotRequired[Rule]
    write_tickets: NotRequired[Rule]

ScriptPermissions = Literal["off", "read-only", "standard", "privileged"] | Rules

PermissionMode = Literal["default", "acceptEdits", "manualBypass", "bypassPermissions", "plan"]

class ChatIdentity(TypedDict):
    chat_id: str

class ChatTurn(ChatIdentity):
    turn_id: str

class ResumedTurn(ChatTurn):
    delivery: Literal["started", "steered"]

class ParentReply(TypedDict):
    turn_id: str
    delivery: Literal["started", "steered"]

class WatchReceipt(TypedDict):
    watch_id: str

class TurnResult(ChatIdentity):
    turn_id: str
    status: Literal["running", "completed", "failed", "interrupted", "unknown"]
    text: NotRequired[str]
    next_offset: NotRequired[int]
    best_effort: bool

ChatReceipt = ChatIdentity

class MessageReceipt(ChatIdentity):
    status: Literal["delivered", "queued"]

class Page(TypedDict):
    offset: int
    limit: int
    total: int
    has_more: bool
    next_offset: NotRequired[int]

class ChatSummary(ChatIdentity):
    executor_id: str
    title: str
    agent_id: str
    project_path: str
    tags: list[str]
    pinned: bool
    unread: bool
    archived: bool
    processing_phase: NotRequired[Literal["running", "stopping", "reconnecting"]]
    parent_chat_id: NotRequired[str]
    model: NotRequired[str]
    provider_id: NotRequired[str]
    endpoint_id: NotRequired[str]
    created_at: NotRequired[str]
    last_activity_at: NotRequired[str]

class ChildSummary(ChatSummary):
    ref: NotRequired[str]
    turn_id: NotRequired[str]

class ChildPage(TypedDict):
    items: list[ChildSummary]
    page: Page

class ChatPage(TypedDict):
    items: list[ChatSummary]
    page: Page

class Snippet(TypedDict):
    ordinal: int
    role: Literal["user", "assistant", "tool", "system"]
    timestamp: NotRequired[str]
    text: str

class SearchMatch(ChatIdentity):
    transcript_view_id: str
    score: float
    matched_message_count: int
    snippets: list[Snippet]

class FailedChat(ChatIdentity):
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
    query: str
    results: list[SearchMatch]
    page: Page
    index: SearchIndex
    removed_stale_result_count: int

Category = Literal["tool-calls", "tool-results", "reasoning", "permissions", "diagnostics", "handoffs"]

class TranscriptRow(TypedDict):
    ordinal: int
    message: dict[str, Value]

class ChatWindow(ChatIdentity):
    transcript_view_id: str
    messages: list[TranscriptRow]
    truncated: bool

class AddedRow(ChatIdentity):
    transcript_view_id: str
    ordinal: int
    duplicate: bool

class QuestionOption(TypedDict):
    option_id: str
    label: str

class PendingQuestion(TypedDict):
    secret: NotRequired[bool]
    free_text: bool
    notes: bool
    question_id: str
    text: str
    multiple: bool
    options: list[QuestionOption]

class PendingRequest(TypedDict):
    request_id: str
    kind: Literal["permission", "question"]
    tool: NotRequired[str]
    summary: NotRequired[str]
    input: NotRequired[str]
    questions: NotRequired[list[PendingQuestion]]

class ChatStatus(ChatIdentity):
    pending_requests: list[PendingRequest]
    executor_id: str
    agent_id: str
    phase: Literal["idle", "running", "stopping", "reconnecting"]
    active_turn_id: NotRequired[str]
    queue_count: int
    queue_paused: bool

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
    executor_id: str
    items: list[Agent]
    next_offset: NotRequired[int]

class ModelPage(TypedDict):
    executor_id: str
    items: list[Model]
    unavailable: NotRequired[str]
    next_offset: NotRequired[int]

class PreambleScopeRule(TypedDict):
    project_path: str
    include_nested: bool
    executor_id: NotRequired[str]

class PreambleScope(TypedDict):
    type: Literal["global", "project-paths"]
    rules: NotRequired[list[PreambleScopeRule]]

class PreambleSummary(TypedDict):
    id: str
    title: str
    scope: PreambleScope
    is_default: bool
    description: NotRequired[str]
    groups: NotRequired[list[str]]

class PreamblePage(TypedDict):
    items: list[PreambleSummary]
    next_offset: NotRequired[int]

class ExportFile(ChatIdentity):
    path: str
    total_bytes: int
    expires_at: str

class Document(ChatIdentity):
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
    revision: int
    items: list[ScheduleSummary]
    total: int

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

class TicketSource(ChatIdentity):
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

def chat_id() -> str: ...
@overload
def start_chat(
    prompt: str,
    *,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error", "custom"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    preambles: list[str] = ...,
    title: str = ...,
    copy_history: bool = ...,
    executor_id: str = ...,
    reasoning_effort: str = ...,
    permission_mode: PermissionMode = ...,
    script_permissions: ScriptPermissions = ...,
) -> ChatTurn: ...
@overload
def start_chat(
    prompt: str,
    *,
    model: str,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error", "custom"] = ...,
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
) -> ChatTurn: ...
@overload
def start_child_chat(
    prompt: str,
    *,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error", "custom"] = ...,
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
) -> ChatTurn: ...
@overload
def start_child_chat(
    prompt: str,
    *,
    model: str,
    tags: list[str] = ...,
    endpoint_id: str = ...,
    project_path: str = ...,
    message_title: str = ...,
    type: Literal["notice", "info", "error", "custom"] = ...,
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
) -> ChatTurn: ...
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
    type: Literal["notice", "info", "error", "custom"] = ...,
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
    type: Literal["notice", "info", "error", "custom"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: bool,
) -> ResumedTurn: ...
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
    type: Literal["notice", "info", "error", "custom"] = ...,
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
    type: Literal["notice", "info", "error", "custom"] = ...,
    color: str = ...,
    collapsible: bool = ...,
    allow_steer: bool,
) -> ResumedTurn: ...
def stop_chat(chat_id: str) -> ChatReceipt: ...
def stop_child_chat(chat_id: str) -> ChatReceipt: ...
def archive_child_chat(chat_id: str) -> ChatReceipt: ...
def delete_child_chat(chat_id: str) -> ChatReceipt: ...
def send_message(
    recipients: str | list[str],
    body: str,
    *,
    hide_sender: bool = ...,
) -> list[MessageReceipt]: ...
@overload
def reply_parent(
    body: str,
    *,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["notice", "info", "error"] = ...,
) -> ParentReply: ...
@overload
def reply_parent(
    body: str,
    *,
    color: str,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["custom"] = ...,
) -> ParentReply: ...
@overload
def watch_child_turns(
    turns: list[ChatTurn],
    *,
    ref: str = ...,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["notice", "info", "error"] = ...,
) -> WatchReceipt: ...
@overload
def watch_child_turns(
    turns: list[ChatTurn],
    *,
    color: str,
    ref: str = ...,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["custom"] = ...,
) -> WatchReceipt: ...
def get_child_turn(
    chat_id: str,
    turn_id: str,
    *,
    offset: int = ...,
    limit_bytes: int = ...,
) -> TurnResult: ...
@overload
def watch_turns(
    turns: list[ChatTurn],
    *,
    ref: str = ...,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["notice", "info", "error"] = ...,
) -> WatchReceipt: ...
@overload
def watch_turns(
    turns: list[ChatTurn],
    *,
    color: str,
    ref: str = ...,
    title: str = ...,
    collapsible: bool = ...,
    type: Literal["custom"] = ...,
) -> WatchReceipt: ...
def get_turn(
    chat_id: str,
    turn_id: str,
    *,
    offset: int = ...,
    limit_bytes: int = ...,
) -> TurnResult: ...
def list_children(*, limit: int = ..., offset: int = ...) -> ChildPage: ...
def list_chats(*, limit: int = ..., offset: int = ..., filter: str = ...) -> ChatPage: ...
def find_chat(native_session_id: str, *, agent_id: str = ..., executor_id: str = ...) -> list[str]: ...
def search_transcripts(
    query: str,
    *,
    limit: int = ...,
    offset: int = ...,
    filter: str = ...,
    sort: Literal["activity", "created", "relevance"] = ...,
    snippet_limit: int = ...,
) -> SearchResult: ...
@overload
def read_chat(
    chat_id: str,
    *,
    include: list[Category | Literal["tools"]] = ...,
    transcript_view_id: str = ...,
    limit: int = ...,
) -> ChatWindow: ...
@overload
def read_chat(
    chat_id: str,
    *,
    ordinal: int,
    include: list[Category | Literal["tools"]] = ...,
    transcript_view_id: str = ...,
    before: int = ...,
    after: int = ...,
) -> ChatWindow: ...
@overload
def add_row(
    body: str,
    *,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    type: Literal["notice", "info", "error"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
@overload
def add_row(
    body: str,
    *,
    color: str,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    type: Literal["custom"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
@overload
def add_chat_row(
    chat_id: str,
    body: str,
    *,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    type: Literal["notice", "info", "error"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
@overload
def add_chat_row(
    chat_id: str,
    body: str,
    *,
    color: str,
    title: str = ...,
    markdown: bool = ...,
    collapsible: bool = ...,
    type: Literal["custom"] = ...,
    idempotency_key: str = ...,
) -> AddedRow: ...
def chat_status(*, chat_id: str = ...) -> ChatStatus: ...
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
def list_preambles(*, limit: int = ..., offset: int = ...) -> PreamblePage: ...
class QuestionAnswer(TypedDict):
    notes: NotRequired[str]
    question_id: str
    option_ids: list[str]
    text: NotRequired[str]

def answer_permission(chat_id: str, request_id: str, decision: Literal["allow", "deny"]) -> ChatIdentity: ...
def answer_question(chat_id: str, request_id: str, answers: list[QuestionAnswer]) -> ChatIdentity: ...
def rename_chat(title: str, *, chat_id: str = ...) -> ChatReceipt: ...
def archive_chat(*, chat_id: str = ...) -> ChatReceipt: ...
def unarchive_chat(*, chat_id: str = ...) -> ChatReceipt: ...
def pin_chat(*, chat_id: str = ...) -> ChatReceipt: ...
def unpin_chat(*, chat_id: str = ...) -> ChatReceipt: ...
def set_chat_tags(tags: list[str], *, chat_id: str = ...) -> ChatReceipt: ...
@overload
def export_chat(
    *,
    chat_id: str = ...,
    to_file: Literal[False] = ...,
    cursor: str = ...,
    limit_bytes: int = ...,
    format: Literal["markdown", "xml"] = ...,
    exclude: list[Category] = ...,
) -> Document: ...
@overload
def export_chat(
    *,
    chat_id: str = ...,
    to_file: Literal[True],
    format: Literal["markdown", "xml"] = ...,
    exclude: list[Category] = ...,
) -> ExportFile: ...
@overload
def export_handoff(
    *,
    chat_id: str = ...,
    to_file: Literal[False] = ...,
    cursor: str = ...,
    limit_bytes: int = ...,
    context_window_size: int = ...,
) -> Document: ...
@overload
def export_handoff(
    *,
    chat_id: str = ...,
    to_file: Literal[True],
    context_window_size: int = ...,
) -> ExportFile: ...
def fork_chat(chat_id: str, *, allow_handoff_fork: bool = ...) -> ChatIdentity: ...
def list_schedules(*, limit: int = ..., offset: int = ...) -> ScheduleList: ...
def get_schedule(schedule_id: str) -> ScheduleDetail: ...
def schedule_history(*, schedule_id: str = ..., limit: int = ...) -> ScheduleHistory: ...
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
@overload
def update_schedule(
    schedule_id: str,
    expected_revision: int,
    *,
    after: str,
    busy: Busy = ...,
    body: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    expected_revision: int,
    *,
    at: str,
    busy: Busy = ...,
    body: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    expected_revision: int,
    *,
    every: str,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
    after: str = ...,
) -> ScheduleReceipt: ...
@overload
def update_schedule(
    schedule_id: str,
    expected_revision: int,
    *,
    every: str,
    at: str,
    busy: Busy = ...,
    body: str = ...,
    end_at: str = ...,
) -> ScheduleReceipt: ...
def enable_schedule(schedule_id: str, expected_revision: int) -> ScheduleReceipt: ...
def disable_schedule(schedule_id: str, expected_revision: int) -> ScheduleReceipt: ...
def delete_schedule(schedule_id: str, expected_revision: int) -> ScheduleReceipt: ...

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
