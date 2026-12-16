from typing import Callable, Literal, NotRequired, Protocol, TypedDict

class PreambleGroup(TypedDict):
    guidance: NotRequired[str]
    exports: NotRequired[list[Callable[..., object]]]

class _Preamble(Protocol):
    def __call__(self, *, name: str, groups: dict[str, PreambleGroup], description: str = ..., version: str = ...) -> None: ...

preamble: _Preamble

Value = bool | int | float | str | list["Value"] | dict[str, "Value"]

args: dict[str, Value]
persist: dict[str, Value]

Rule = Literal["global", "allow", "deny", "ask"]

DirectRule = Literal["global", "allow", "deny"]

class Rules(TypedDict):
    chat_id: NotRequired[DirectRule]
    persist: NotRequired[DirectRule]
    list_children: NotRequired[DirectRule]
    start_chat: NotRequired[Rule]
    resume_chat: NotRequired[Rule]
    reply_parent: NotRequired[Rule]
    watch_turns: NotRequired[Rule]
    retire_child: NotRequired[Rule]
    stop_chat: NotRequired[Rule]
    copy_history: NotRequired[Rule]
    change_target: NotRequired[Rule]
    delete_chat: NotRequired[Rule]
    send_message: NotRequired[Rule]
    schedule: NotRequired[Rule]
    read_tickets: NotRequired[Rule]
    write_tickets: NotRequired[Rule]
    list_chats: NotRequired[Rule]
    search_transcripts: NotRequired[Rule]
    read_chat: NotRequired[Rule]
    read_chat_details: NotRequired[Rule]
    add_row: NotRequired[Rule]
    add_row_other: NotRequired[Rule]
    chat_status: NotRequired[Rule]
    discover_agents: NotRequired[Rule]
    manage_chats: NotRequired[Rule]
    read_schedules: NotRequired[Rule]
    manage_schedules: NotRequired[Rule]
    export_chat: NotRequired[Rule]
    fork_chat: NotRequired[Rule]

class PermissionPreset(TypedDict):
    mode: Literal["global", "bypass", "off"]

class CustomPermissions(TypedDict):
    mode: Literal["custom"]
    rules: NotRequired[Rules]

class NotificationOptions(TypedDict):
    notify: NotRequired[bool]
    ref: NotRequired[str]

class ResumeChatOptions(NotificationOptions):
    allow_steer: NotRequired[bool]

class StartChatOptions(NotificationOptions):
    preambles: NotRequired[list[str]]
    prompt: str
    title: NotRequired[str]
    copy_history: NotRequired[bool]
    executor_id: NotRequired[str]
    reasoning_effort: NotRequired[str]
    permission_mode: NotRequired[Literal["default", "acceptEdits", "manualBypass", "bypassPermissions", "plan"]]
    script_permissions: NotRequired[PermissionPreset | CustomPermissions]

class StartChatWithModel(StartChatOptions):
    model: str
    agent_id: NotRequired[str]
    provider_id: NotRequired[str]

class SendOptions(TypedDict):
    hide_sender: NotRequired[bool]

class ChatTarget(TypedDict):
    chat_id: NotRequired[str]

class ChatIdentity(TypedDict):
    chat_id: str

class ChatTurn(ChatIdentity):
    turn_id: str
    delivery: NotRequired[Literal["started", "steered"]]

class ParentReply(TypedDict):
    turn_id: str
    delivery: Literal["started", "steered"]

class WatchOptions(TypedDict):
    ref: NotRequired[str]
    archive: NotRequired[bool]

class WatchReceipt(TypedDict):
    watch_id: str

class TurnOptions(TypedDict):
    offset: NotRequired[int]
    limit_bytes: NotRequired[int]

class TurnResult(ChatIdentity):
    turn_id: str
    status: Literal["running", "completed", "failed", "interrupted", "unknown"]
    text: NotRequired[str]
    next_offset: NotRequired[int]
    best_effort: bool

ChatReceipt = ChatIdentity

class MessageReceipt(ChatIdentity):
    status: Literal["delivered", "queued"]

class PageOptions(TypedDict):
    limit: NotRequired[int]
    offset: NotRequired[int]

class ListOptions(PageOptions):
    filter: NotRequired[str]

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
    processing_phase: NotRequired[Literal["running", "stopping", "reconnecting"]]

class ChildSummary(ChatSummary):
    ref: NotRequired[str]
    turn_id: NotRequired[str]

class ChildPage(TypedDict):
    items: list[ChildSummary]
    page: Page

class ChatPage(TypedDict):
    items: list[ChatSummary]
    page: Page

class SearchOptions(ListOptions):
    sort: NotRequired[Literal["activity", "created", "relevance"]]
    snippet_limit: NotRequired[int]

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

class ReadOptions(TypedDict):
    include: NotRequired[list[Category | Literal["tools"]]]
    transcript_view_id: NotRequired[str]

class LatestRows(ReadOptions):
    limit: NotRequired[int]

class AroundRow(ReadOptions):
    ordinal: int
    before: NotRequired[int]
    after: NotRequired[int]

class TranscriptRow(TypedDict):
    ordinal: int
    message: dict[str, Value]

class ChatWindow(ChatIdentity):
    transcript_view_id: str
    messages: list[TranscriptRow]
    truncated: bool

class RowOptions(ChatTarget):
    body: str
    title: NotRequired[str]
    markdown: NotRequired[bool]
    collapsible: NotRequired[bool]
    ref: NotRequired[str]

class StandardRow(RowOptions):
    type: NotRequired[Literal["notice", "info", "error"]]

class CustomRow(RowOptions):
    type: NotRequired[Literal["custom"]]
    color: str

class AddedRow(ChatIdentity):
    transcript_view_id: str
    ordinal: int
    duplicate: bool

class ChatStatus(ChatIdentity):
    executor_id: str
    agent_id: str
    phase: Literal["idle", "running", "stopping", "reconnecting"]
    active_turn_id: NotRequired[str]
    queue_count: int
    queue_paused: bool

class ModelOptions(PageOptions):
    agent_id: str
    provider_id: NotRequired[str]
    endpoint_id: NotRequired[str]

class Agent(TypedDict):
    agent_id: str
    label: str

class Model(TypedDict):
    model: str
    label: str
    provider_id: NotRequired[str]
    endpoint_id: NotRequired[str]

class AgentPage(TypedDict):
    executor_id: str
    items: list[Agent]
    next_offset: NotRequired[int]

class ModelPage(TypedDict):
    executor_id: str
    items: list[Model]
    next_offset: NotRequired[int]

class RenameOptions(ChatTarget):
    title: str

class SetChatTagsOptions(ChatTarget):
    tags: list[str]

class MetadataResult(ChatIdentity):
    success: bool

class DocumentOptions(ChatTarget):
    cursor: NotRequired[str]
    limit_bytes: NotRequired[int]

class ExportOptions(DocumentOptions):
    format: NotRequired[Literal["markdown", "xml"]]
    exclude: NotRequired[list[Category]]

class ExportHandoffOptions(DocumentOptions):
    context_window_size: NotRequired[int]

class Document(ChatIdentity):
    document: str
    total_bytes: int
    next_cursor: NotRequired[str]

class ForkOptions(ChatIdentity):
    allow_handoff_fork: NotRequired[bool]

Busy = Literal["queue", "skip"]

class ScheduleOptions(TypedDict):
    busy: NotRequired[Busy]
    body: NotRequired[str]

class DelayedSchedule(ScheduleOptions):
    after: str

class TimedSchedule(ScheduleOptions):
    at: str

class RecurringSchedule(ScheduleOptions):
    every: str
    end_at: NotRequired[str]

class DelayedRecurring(RecurringSchedule):
    after: NotRequired[str]

class TimedRecurring(RecurringSchedule):
    at: NotRequired[str]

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

class HistoryOptions(TypedDict):
    schedule_id: NotRequired[str]
    limit: NotRequired[int]

class ScheduleRun(ScheduleTarget):
    at: str
    outcome: Literal["created-chat", "started-workflow", "sent", "queued", "skipped-busy", "missed", "failed"]

class ScheduleHistory(TypedDict):
    items: list[ScheduleRun]

class SchedulePrecondition(TypedDict):
    expected_revision: NotRequired[int]

class ScheduleMutation(ScheduleTarget):
    expected_revision: int

class CreateDelayedSchedule(SchedulePrecondition, DelayedSchedule): ...
class CreateTimedSchedule(SchedulePrecondition, TimedSchedule): ...
class CreateDelayedRecurring(SchedulePrecondition, DelayedRecurring): ...
class CreateTimedRecurring(SchedulePrecondition, TimedRecurring): ...

CreateSchedule = (
    CreateDelayedSchedule
    | CreateTimedSchedule
    | CreateDelayedRecurring
    | CreateTimedRecurring
)

class UpdateDelayedSchedule(ScheduleMutation, DelayedSchedule): ...
class UpdateTimedSchedule(ScheduleMutation, TimedSchedule): ...
class UpdateDelayedRecurring(ScheduleMutation, DelayedRecurring): ...
class UpdateTimedRecurring(ScheduleMutation, TimedRecurring): ...

UpdateSchedule = (
    UpdateDelayedSchedule
    | UpdateTimedSchedule
    | UpdateDelayedRecurring
    | UpdateTimedRecurring
)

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

class TicketOptions(TypedDict):
    ref: NotRequired[str]

class ListTickets(TicketOptions):
    project: NotRequired[str]
    status: NotRequired[Status]
    include_closed: NotRequired[bool]
    priority: NotRequired[Priority]
    label: NotRequired[str]
    assignee: NotRequired[Owner | Literal["unassigned"]]
    ready: NotRequired[bool]
    query: NotRequired[str]
    limit: NotRequired[int]

class FirstTickets(ListTickets):
    expected_collection_revision: NotRequired[int]

class MoreTickets(ListTickets):
    before_number: int
    expected_collection_revision: int

class TicketTarget(TicketOptions):
    ticket_id: str

class ReadTicket(TicketTarget):
    include_description: NotRequired[bool]
    comment_limit: NotRequired[int]

class FirstComments(ReadTicket):
    expected_collection_revision: NotRequired[int]

class MoreComments(ReadTicket):
    before_comment_sequence: int
    expected_collection_revision: int

class TicketHistoryOptions(TicketTarget):
    limit: NotRequired[int]
    before_sequence: NotRequired[int]

class CreateTicket(TicketOptions):
    title: str
    description: NotRequired[str]
    project: NotRequired[str]
    priority: NotRequired[Priority]
    labels: NotRequired[list[str]]
    assignee: NotRequired[Owner]
    parent_id: NotRequired[str]

class TicketMutation(TicketTarget):
    expected_revision: int

class TicketPatch(TypedDict):
    title: NotRequired[str]
    description: NotRequired[str]
    project: NotRequired[str]
    priority: NotRequired[Priority]
    labels: NotRequired[list[str]]
    assignee: NotRequired[Owner | _Clear]
    parent_id: NotRequired[str | _Clear]
    status: NotRequired[Literal["open", "in-progress", "in-review"]]

class UpdateTicket(TicketMutation):
    patch: TicketPatch

class CloseTicket(TicketMutation):
    resolution: Resolution
    comment: NotRequired[str]

class AddComment(TicketTarget):
    body: str

class DeleteComment(TicketMutation):
    comment_id: str

class EditComment(DeleteComment):
    body: str

class LinkTicket(TicketMutation):
    target_id: str
    target_revision: int
    kind: LinkKind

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
    labels: list[str]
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
    field: Literal["parentId"]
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
def start_chat(options: StartChatOptions | StartChatWithModel, /) -> ChatTurn: ...
def resume_chat(chat_id: str, prompt: str, options: ResumeChatOptions = ..., /) -> ChatTurn: ...
def stop_chat(chat_id: str, /) -> ChatReceipt: ...
def delete_chat(chat_id: str, /) -> ChatReceipt: ...
def send_message(recipients: str | list[str], body: str, options: SendOptions = ..., /) -> list[MessageReceipt]: ...
def reply_parent(body: str, /) -> ParentReply: ...
def watch_turns(turns: list[ChatTurn], options: WatchOptions = ..., /) -> WatchReceipt: ...
def get_turn(chat_id: str, turn_id: str, options: TurnOptions = ..., /) -> TurnResult: ...
def retire_child(chat_id: str, /) -> ChatReceipt: ...
def list_children(options: PageOptions = ..., /) -> ChildPage: ...
def list_chats(options: ListOptions = ..., /) -> ChatPage: ...
def search_transcripts(query: str, options: SearchOptions = ..., /) -> SearchResult: ...
def read_chat(chat_id: str, options: LatestRows | AroundRow = ..., /) -> ChatWindow: ...
def add_row(options: StandardRow | CustomRow, /) -> AddedRow: ...
def chat_status(options: ChatTarget = ..., /) -> ChatStatus: ...
def list_agents(options: PageOptions = ..., /) -> AgentPage: ...
def list_models(options: ModelOptions, /) -> ModelPage: ...
def rename_chat(options: RenameOptions, /) -> MetadataResult: ...
def archive_chat(options: ChatTarget = ..., /) -> MetadataResult: ...
def unarchive_chat(options: ChatTarget = ..., /) -> MetadataResult: ...
def pin_chat(options: ChatTarget = ..., /) -> MetadataResult: ...
def unpin_chat(options: ChatTarget = ..., /) -> MetadataResult: ...
def set_chat_tags(options: SetChatTagsOptions, /) -> MetadataResult: ...
def export_chat(options: ExportOptions = ..., /) -> Document: ...
def export_handoff(options: ExportHandoffOptions = ..., /) -> Document: ...
def fork_chat(options: ForkOptions, /) -> ChatIdentity: ...
def list_schedules(options: PageOptions = ..., /) -> ScheduleList: ...
def get_schedule(options: ScheduleTarget, /) -> ScheduleDetail: ...
def schedule_history(options: HistoryOptions = ..., /) -> ScheduleHistory: ...
def create_schedule(options: CreateSchedule, /) -> CreateScheduleReceipt: ...
def update_schedule(options: UpdateSchedule, /) -> ScheduleReceipt: ...
def enable_schedule(options: ScheduleMutation, /) -> ScheduleReceipt: ...
def disable_schedule(options: ScheduleMutation, /) -> ScheduleReceipt: ...
def delete_schedule(options: ScheduleMutation, /) -> ScheduleReceipt: ...

class _Tickets:
    clear: _Clear
    def list(self, options: FirstTickets | MoreTickets = ..., /) -> TicketPage: ...
    def read(self, options: FirstComments | MoreComments, /) -> TicketDetail: ...
    def history(self, options: TicketHistoryOptions, /) -> TicketHistory: ...
    def create(self, options: CreateTicket, /) -> TicketReceipt: ...
    def update(self, options: UpdateTicket, /) -> TicketReceipt: ...
    def claim(self, options: TicketMutation, /) -> TicketReceipt: ...
    def release(self, options: TicketMutation, /) -> TicketReceipt: ...
    def close(self, options: CloseTicket, /) -> TicketReceipt: ...
    def reopen(self, options: TicketMutation, /) -> TicketReceipt: ...
    def comment(self, options: AddComment, /) -> TicketReceipt: ...
    def edit_comment(self, options: EditComment, /) -> TicketReceipt: ...
    def delete_comment(self, options: DeleteComment, /) -> TicketReceipt: ...
    def link(self, options: LinkTicket, /) -> TicketReceipt: ...
    def unlink(self, options: LinkTicket, /) -> TicketReceipt: ...

tickets: _Tickets
