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
    overload,
)

from garcon_script import (
    ChatIdentity,
    ChatPage,
    ChatWindow,
    CustomPermissions,
    Labels,
    LinkKind,
    Owner,
    PermissionMode,
    PermissionPreset,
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

class StopReceipt(ChatIdentity):
    outcome: StopOutcome
    turn_id: NotRequired[str]

class ScheduledPrompt(TypedDict):
    schedule_id: str
    next_run_at: str
    busy: Literal["skip"]


class _Tickets:
    clear: Any
    @overload
    async def list(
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
    async def list(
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
    async def read(
        self,
        ticket_id: str,
        *,
        include_description: bool = ...,
        comment_limit: int = ...,
        expected_collection_revision: int = ...,
    ) -> TicketDetail: ...
    @overload
    async def read(
        self,
        ticket_id: str,
        *,
        before_comment_sequence: int,
        expected_collection_revision: int,
        include_description: bool = ...,
        comment_limit: int = ...,
    ) -> TicketDetail: ...
    async def history(
        self,
        ticket_id: str,
        *,
        limit: int = ...,
        before_sequence: int = ...,
    ) -> TicketHistory: ...
    async def create(
        self,
        title: str,
        *,
        description: str = ...,
        project: str = ...,
        priority: Priority = ...,
        labels: Labels = ...,
        assignee: Owner = ...,
        parent_id: str = ...,
    ) -> TicketReceipt: ...
    async def update(self, ticket_id: str, expected_revision: int, patch: TicketPatch) -> TicketReceipt: ...
    async def claim(self, ticket_id: str, expected_revision: int) -> TicketReceipt: ...
    async def release(self, ticket_id: str, expected_revision: int) -> TicketReceipt: ...
    async def close(
        self,
        ticket_id: str,
        expected_revision: int,
        resolution: Resolution,
        *,
        comment: str = ...,
    ) -> TicketReceipt: ...
    async def reopen(self, ticket_id: str, expected_revision: int) -> TicketReceipt: ...
    async def comment(self, ticket_id: str, body: str) -> TicketReceipt: ...
    async def comment_edit(
        self,
        ticket_id: str,
        expected_revision: int,
        comment_id: str,
        body: str,
    ) -> TicketReceipt: ...
    async def comment_delete(
        self,
        ticket_id: str,
        expected_revision: int,
        comment_id: str,
    ) -> TicketReceipt: ...
    async def link(
        self,
        ticket_id: str,
        expected_revision: int,
        target_id: str,
        target_revision: int,
        kind: LinkKind,
    ) -> TicketReceipt: ...
    async def unlink(
        self,
        ticket_id: str,
        expected_revision: int,
        target_id: str,
        target_revision: int,
        kind: LinkKind,
    ) -> TicketReceipt: ...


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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
    ) -> Answer: ...
    @overload
    async def ask(
        self,
        prompt: str,
        *,
        name: str = ...,
        choices: list[Choice],
    ) -> Answer: ...
    async def ask(
        self,
        prompt: str,
        *,
        name: str = ...,
        fields: dict[str, FieldType] = ...,
        choices: list[Choice] = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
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
        script_permissions: PermissionPreset | CustomPermissions = ...,
        model: ModelSpec = ...,
        project: ProjectSpec = ...,
        data: dict[str, Value] = ...,
    ) -> list[SignalItem]: ...
    async def parallel(self, members: dict[str, Branch[T]]) -> dict[str, T]: ...
    async def checkpoint(self, chat_id: str) -> Checkpoint: ...
    async def stop_chat(self, chat_id: str, turn_id: str = ...) -> StopReceipt: ...
    async def list_chats(self, *, filter: str = ..., limit: int = ..., offset: int = ...) -> ChatPage: ...
    async def search_transcripts(
        self,
        query: str,
        *,
        filter: str = ...,
        limit: int = ...,
        offset: int = ...,
        snippet_limit: int = ...,
    ) -> SearchResult: ...
    @overload
    async def read_chat(
        self,
        chat_id: str,
        *,
        transcript_view_id: str = ...,
        limit: int = ...,
    ) -> ChatWindow: ...
    @overload
    async def read_chat(
        self,
        chat_id: str,
        *,
        ordinal: int,
        transcript_view_id: str = ...,
        before: int = ...,
        after: int = ...,
    ) -> ChatWindow: ...
    @overload
    async def schedule(
        self,
        chat_id: str,
        *,
        after: str,
        busy: Literal["skip"],
        body: str,
    ) -> ScheduledPrompt: ...
    @overload
    async def schedule(
        self,
        chat_id: str,
        *,
        at: str,
        busy: Literal["skip"],
        body: str,
    ) -> ScheduledPrompt: ...
    async def schedule(
        self,
        chat_id: str,
        *,
        after: str = ...,
        at: str = ...,
        busy: Literal["skip"] = ...,
        body: str = ...,
    ) -> ScheduledPrompt: ...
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
