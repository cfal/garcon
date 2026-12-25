from typing import (
    Any,
    Awaitable,
    Callable,
    Generic,
    Literal,
    LiteralString,
    NotRequired,
    TypedDict,
    TypeVar,
    Unpack,
    overload,
)

from garcon_script import (
    ChatWindow,
    Labels,
    LinkKind,
    Owner,
    PermissionMode,
    ScriptPermissions,
    Priority,
    Resolution,
    SearchResult,
    Status,
    TicketDetail,
    TicketHistory,
    TicketPage,
    TicketPatch,
    TicketReceipt,
)

T = TypeVar("T")

Value = bool | int | float | str | list["Value"] | dict[str, "Value"] | None

class ModelSpec(TypedDict):
    kind: Literal["model"]
    executor_id: str
    agent_id: str
    model: str
    provider_id: str | None
    endpoint_id: str | None
    reasoning_effort: str | None

class ProjectSpec(TypedDict):
    kind: Literal["project"]
    executor_id: str
    project_path: str

Spec = ModelSpec | ProjectSpec

class Checkpoint: ...

Delivery = Literal["started", "steered"]

TurnStatus = Literal["running", "completed", "failed", "interrupted", "unknown"]

class ChatReceipt(TypedDict):
    receipt_id: str
    chat_id: str
    turn_id: str
    kind: Literal["chat"]
    delivery: Delivery

class ShellReceipt(TypedDict):
    receipt_id: str
    chat_id: str
    turn_id: str
    kind: Literal["shell"]
    delivery: Literal["started"]

TurnReceipt = ChatReceipt | ShellReceipt

class ChatTurnResult(TypedDict):
    kind: Literal["chat"]
    chat_id: str
    turn_id: str
    delivery: Delivery
    status: TurnStatus
    error: str | None
    text: str | None
    checkpoint: Checkpoint | None

class ShellTurnResult(TypedDict):
    kind: Literal["shell"]
    chat_id: str
    turn_id: str
    delivery: Literal["started"]
    status: TurnStatus
    error: str | None
    exit_code: int | None
    output: str | None
    complete: bool | None

TurnResult = ChatTurnResult | ShellTurnResult

class ProjectDestination(TypedDict):
    type: Literal["project"]
    allow_new: Literal[True]

FieldType = Literal["text", "number", "boolean", "json", "model", "project"] | ProjectDestination

SignalField = Literal["text", "number", "boolean", "json"]

class Choice(TypedDict):
    id: str
    fields: NotRequired[dict[str, FieldType]]

Inputs = dict[str, Any]

Answer = dict[str, Any]

class SignalItem(TypedDict):
    key: str
    data: dict[str, Value]

class SignalResult(TypedDict, Generic[T]):
    key: str
    value: T

StopOutcome = Literal["not-current", "already-idle", "interrupt-requested", "failed"]

class StopReceipt(TypedDict):
    chat_id: str
    outcome: StopOutcome
    turn_id: NotRequired[str]

class ScheduledPrompt(TypedDict):
    schedule_id: str
    next_run_at: str
    busy: Literal["skip"]

class _TicketFilters(TypedDict):
    project: NotRequired[str]
    status: NotRequired[Status]
    include_closed: NotRequired[bool]
    priority: NotRequired[Priority]
    label: NotRequired[str]
    assignee: NotRequired[Owner | Literal["unassigned"]]
    ready: NotRequired[bool]
    query: NotRequired[str]
    limit: NotRequired[int]

class TicketListOptions(_TicketFilters):
    expected_collection_revision: NotRequired[int]

class TicketPageOptions(_TicketFilters):
    before_number: int
    expected_collection_revision: int

class _TicketReadFields(TypedDict):
    ticket_id: str
    include_description: NotRequired[bool]
    comment_limit: NotRequired[int]

class TicketReadOptions(_TicketReadFields):
    expected_collection_revision: NotRequired[int]

class TicketCommentWindowOptions(_TicketReadFields):
    before_comment_sequence: int
    expected_collection_revision: int

class TicketHistoryOptions(TypedDict):
    ticket_id: str
    before_sequence: NotRequired[int]
    limit: NotRequired[int]

class TicketCreateOptions(TypedDict):
    title: str
    description: NotRequired[str]
    project: NotRequired[str]
    priority: NotRequired[Priority]
    labels: NotRequired[Labels]
    assignee: NotRequired[Owner]
    parent_id: NotRequired[str]

class TicketRevisionOptions(TypedDict):
    ticket_id: str
    expected_revision: int

class TicketUpdateOptions(TicketRevisionOptions):
    patch: TicketPatch

class TicketCloseOptions(TicketRevisionOptions):
    resolution: Resolution
    comment: NotRequired[str]

class TicketCommentOptions(TypedDict):
    ticket_id: str
    body: str

class TicketCommentEditOptions(TicketRevisionOptions):
    comment_id: str
    body: str

class TicketCommentDeleteOptions(TicketRevisionOptions):
    comment_id: str

class TicketLinkOptions(TicketRevisionOptions):
    target_id: str
    target_revision: int
    kind: LinkKind


class _Tickets:
    clear: Any
    @overload
    async def list(self, options: TicketListOptions) -> TicketPage: ...
    @overload
    async def list(self, **options: Unpack[TicketListOptions]) -> TicketPage: ...
    @overload
    async def list(self, options: TicketPageOptions) -> TicketPage: ...
    @overload
    async def list(self, **options: Unpack[TicketPageOptions]) -> TicketPage: ...
    @overload
    async def read(self, options: TicketReadOptions) -> TicketDetail: ...
    @overload
    async def read(self, **options: Unpack[TicketReadOptions]) -> TicketDetail: ...
    @overload
    async def read(self, options: TicketCommentWindowOptions) -> TicketDetail: ...
    @overload
    async def read(self, **options: Unpack[TicketCommentWindowOptions]) -> TicketDetail: ...
    @overload
    async def history(self, options: TicketHistoryOptions) -> TicketHistory: ...
    @overload
    async def history(self, **options: Unpack[TicketHistoryOptions]) -> TicketHistory: ...
    @overload
    async def create(self, options: TicketCreateOptions) -> TicketReceipt: ...
    @overload
    async def create(self, **options: Unpack[TicketCreateOptions]) -> TicketReceipt: ...
    @overload
    async def update(self, options: TicketUpdateOptions) -> TicketReceipt: ...
    @overload
    async def update(self, **options: Unpack[TicketUpdateOptions]) -> TicketReceipt: ...
    @overload
    async def claim(self, options: TicketRevisionOptions) -> TicketReceipt: ...
    @overload
    async def claim(self, **options: Unpack[TicketRevisionOptions]) -> TicketReceipt: ...
    @overload
    async def release(self, options: TicketRevisionOptions) -> TicketReceipt: ...
    @overload
    async def release(self, **options: Unpack[TicketRevisionOptions]) -> TicketReceipt: ...
    @overload
    async def close(self, options: TicketCloseOptions) -> TicketReceipt: ...
    @overload
    async def close(self, **options: Unpack[TicketCloseOptions]) -> TicketReceipt: ...
    @overload
    async def reopen(self, options: TicketRevisionOptions) -> TicketReceipt: ...
    @overload
    async def reopen(self, **options: Unpack[TicketRevisionOptions]) -> TicketReceipt: ...
    @overload
    async def comment(self, options: TicketCommentOptions) -> TicketReceipt: ...
    @overload
    async def comment(self, **options: Unpack[TicketCommentOptions]) -> TicketReceipt: ...
    @overload
    async def comment_edit(self, options: TicketCommentEditOptions) -> TicketReceipt: ...
    @overload
    async def comment_edit(self, **options: Unpack[TicketCommentEditOptions]) -> TicketReceipt: ...
    @overload
    async def comment_delete(self, options: TicketCommentDeleteOptions) -> TicketReceipt: ...
    @overload
    async def comment_delete(self, **options: Unpack[TicketCommentDeleteOptions]) -> TicketReceipt: ...
    @overload
    async def link(self, options: TicketLinkOptions) -> TicketReceipt: ...
    @overload
    async def link(self, **options: Unpack[TicketLinkOptions]) -> TicketReceipt: ...
    @overload
    async def unlink(self, options: TicketLinkOptions) -> TicketReceipt: ...
    @overload
    async def unlink(self, **options: Unpack[TicketLinkOptions]) -> TicketReceipt: ...


class ChatSummary(TypedDict):
    chat_id: str
    executor_id: str
    title: str
    agent_id: str
    phase: Literal["idle", "running", "stopping", "reconnecting"]

class ChatPage(TypedDict):
    items: list[ChatSummary]
    total: int
    next_offset: NotRequired[int]

class ListChatsOptions(TypedDict):
    filter: NotRequired[str]
    limit: NotRequired[int]
    offset: NotRequired[int]

class SearchTranscriptsOptions(TypedDict):
    filter: NotRequired[str]
    limit: NotRequired[int]
    offset: NotRequired[int]
    snippet_limit: NotRequired[int]

class ReadChatOptions(TypedDict):
    transcript_view_id: NotRequired[str]
    limit: NotRequired[int]

class ChatWindowOptions(ReadChatOptions):
    ordinal: int
    before: NotRequired[int]
    after: NotRequired[int]

class ScheduleAfterOptions(TypedDict):
    after: str
    busy: Literal["skip"]
    body: str

class ScheduleAtOptions(TypedDict):
    at: str
    busy: Literal["skip"]
    body: str


class Workflow:
    run_id: str
    tickets: _Tickets

    @overload
    async def start_chat(
        self,
        prompt: LiteralString,
        *,
        agent_id: Literal["shell"],
        name: str = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> ShellReceipt: ...
    @overload
    async def start_chat(
        self,
        prompt: str,
        *,
        agent_id: str = ...,
        name: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> ChatReceipt: ...
    async def start_chat(
        self,
        prompt: str,
        *,
        agent_id: str = ...,
        name: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> TurnReceipt: ...
    @overload
    async def start_chat_blocking(
        self,
        prompt: LiteralString,
        *,
        agent_id: Literal["shell"],
        name: str = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
        check: bool = ...,
    ) -> ShellTurnResult: ...
    @overload
    async def start_chat_blocking(
        self,
        prompt: str,
        *,
        agent_id: str = ...,
        name: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
        check: bool = ...,
    ) -> ChatTurnResult: ...
    async def start_chat_blocking(
        self,
        prompt: str,
        *,
        agent_id: str = ...,
        name: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
        check: bool = ...,
    ) -> TurnResult: ...
    async def resume_chat(
        self,
        chat_id: str,
        prompt: str,
        *,
        name: str = ...,
        data: dict[str, Value] = ...,
        allow_steer: bool = ...,
    ) -> ChatReceipt: ...
    async def resume_chat_blocking(
        self,
        chat_id: str,
        prompt: str,
        *,
        name: str = ...,
        data: dict[str, Value] = ...,
        allow_steer: bool = ...,
        check: bool = ...,
    ) -> ChatTurnResult: ...
    @overload
    async def get_turn(
        self,
        receipt: ChatReceipt,
        *,
        name: str = ...,
        wait: bool = ...,
        check: bool = ...,
    ) -> ChatTurnResult: ...
    @overload
    async def get_turn(
        self,
        receipt: ShellReceipt,
        *,
        name: str = ...,
        wait: bool = ...,
        check: bool = ...,
    ) -> ShellTurnResult: ...
    async def get_turn(
        self,
        receipt: TurnReceipt,
        *,
        name: str = ...,
        wait: bool = ...,
        check: bool = ...,
    ) -> TurnResult: ...
    async def fork(
        self,
        checkpoint: Checkpoint,
        prompt: str,
        *,
        name: str = ...,
        agent_id: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> ChatTurnResult: ...
    async def run_shell(
        self,
        command: LiteralString,
        *,
        name: str = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> ShellReceipt: ...
    async def run_shell_blocking(
        self,
        command: LiteralString,
        *,
        name: str = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
        check: bool = ...,
    ) -> ShellTurnResult: ...
    @overload
    async def ask(
        self,
        prompt: str,
        *,
        name: str = ...,
        fields: dict[str, FieldType],
        data: dict[str, Value] = ...,
    ) -> Answer: ...
    @overload
    async def ask(
        self,
        prompt: str,
        *,
        name: str = ...,
        choices: list[Choice],
        data: dict[str, Value] = ...,
    ) -> Answer: ...
    async def ask(
        self,
        prompt: str,
        *,
        name: str = ...,
        fields: dict[str, FieldType] = ...,
        choices: list[Choice] = ...,
        data: dict[str, Value] = ...,
    ) -> Answer: ...
    async def each_signal(
        self,
        prompt: str,
        *,
        signal: str,
        schema: dict[str, SignalField],
        callback: Subscriber[T],
        name: str = ...,
        agent_id: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> list[SignalResult[T]]: ...
    async def each(
        self,
        prompt: str,
        *,
        signal: str,
        schema: dict[str, SignalField],
        subscribers: dict[str, Subscriber[T]],
        name: str = ...,
        agent_id: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> dict[str, list[SignalResult[T]]]: ...
    async def collect_signals(
        self,
        prompt: str,
        *,
        signal: str,
        schema: dict[str, SignalField],
        name: str = ...,
        agent_id: str = ...,
        permission_mode: PermissionMode = ...,
        script_permissions: ScriptPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> list[SignalItem]: ...
    async def parallel(self, members: dict[str, Branch[T]]) -> dict[str, T]: ...
    async def checkpoint(self, chat_id: str) -> Checkpoint: ...
    async def stop_chat(self, chat_id: str, turn_id: str = ...) -> StopReceipt: ...
    @overload
    async def list_chats(self, options: ListChatsOptions) -> ChatPage: ...
    @overload
    async def list_chats(self, **options: Unpack[ListChatsOptions]) -> ChatPage: ...
    @overload
    async def search_transcripts(
        self,
        query: str,
        options: SearchTranscriptsOptions,
    ) -> SearchResult: ...
    @overload
    async def search_transcripts(
        self,
        query: str,
        **options: Unpack[SearchTranscriptsOptions],
    ) -> SearchResult: ...
    @overload
    async def read_chat(self, chat_id: str, options: ReadChatOptions) -> ChatWindow: ...
    @overload
    async def read_chat(self, chat_id: str, **options: Unpack[ReadChatOptions]) -> ChatWindow: ...
    @overload
    async def read_chat(self, chat_id: str, options: ChatWindowOptions) -> ChatWindow: ...
    @overload
    async def read_chat(self, chat_id: str, **options: Unpack[ChatWindowOptions]) -> ChatWindow: ...
    @overload
    async def schedule(self, chat_id: str, options: ScheduleAfterOptions) -> ScheduledPrompt: ...
    @overload
    async def schedule(self, chat_id: str, **options: Unpack[ScheduleAfterOptions]) -> ScheduledPrompt: ...
    @overload
    async def schedule(self, chat_id: str, options: ScheduleAtOptions) -> ScheduledPrompt: ...
    @overload
    async def schedule(self, chat_id: str, **options: Unpack[ScheduleAtOptions]) -> ScheduledPrompt: ...
    async def sleep_until(self, instant: str) -> None: ...

Branch = Callable[[Workflow], Awaitable[T]]

Subscriber = Callable[[Workflow, SignalItem], Awaitable[T]]

Run = Callable[[Workflow, Inputs], Awaitable[object]]

def workflow(name: str, run: Run, inputs: dict[str, FieldType] = ...) -> None: ...
def bundled_text(path: str) -> str: ...
def create_model_spec(
    *,
    executor_id: str,
    agent_id: str,
    model: str,
    provider_id: str | None = ...,
    endpoint_id: str | None = ...,
    reasoning_effort: str | None = ...,
) -> ModelSpec: ...
def create_project_spec(*, executor_id: str, project_path: str) -> ProjectSpec: ...
def executor_of(spec: Spec) -> str: ...
