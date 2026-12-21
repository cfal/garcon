import { isWorkflowModelSpec, isWorkflowProjectSpec, isWorkflowTurnReceipt, isWorkflowTurnResult } from '$shared/workflow-types';
import {
	PERMISSION_MODE_VALUES,
	THINKING_MODE_VALUES,
	type PermissionMode,
	type ThinkingMode,
} from '$shared/chat-modes';
import { CHAT_SEARCH_RESULT_MODES, parseChatSearchResponse } from '$shared/chat-search';
import { parseChatMessage } from '$shared/chat-types';
import { parseTicketMutationReceipt } from '$shared/garcon-ticket-result';
import { isMinuteAlignedIso } from '$shared/scheduled-prompts';
import { parseTicketDetail, parseTicketHistoryPage, parseTicketPage } from '$shared/ticket-responses';
import type { ScriptPermissions } from '$shared/script-permissions';
import { parseScriptPermissions } from '$shared/script-permission-parsing';
import { isWorkflowSemanticsVersion } from '$shared/workflow-types';
import { isSimulatedWorkflowChatId } from '$lib/workflows/simulation/workflow-simulated-chat-address.js';
import {
	isWorkflowEntryPath,
	type WorkflowCaptureResponse,
	type WorkflowCapturedFile,
} from '$shared/workflow-capture';
import type {
	WorkflowAction,
	WorkflowActionKind,
	WorkflowBudget,
	WorkflowBundle,
	WorkflowBundleResponse,
	WorkflowCause,
	WorkflowChoice,
	WorkflowControllerActions,
	WorkflowControllerCapability,
	WorkflowDefinition,
	WorkflowDefinitionResponse,
	WorkflowDefinitionsResponse,
	WorkflowDiagnostic,
	WorkflowFieldType,
	WorkflowObservationKind,
	WorkflowOperationKind,
	WorkflowOperationStatus,
	WorkflowPendingFixture,
	WorkflowPreviewAction,
	WorkflowPreviewResponse,
	WorkflowProgram,
	WorkflowRun,
	WorkflowRunAdditions,
	WorkflowRunOutstanding,
	WorkflowRunDetail,
	WorkflowRunResponse,
	WorkflowRunsResponse,
	WorkflowSchema,
	WorkflowSettings,
	WorkflowSimulateResponse,
	WorkflowSourceRef,
	WorkflowTarget,
	WorkflowTraceAttempt,
	WorkflowTraceOperation,
	WorkflowValidateResponse,
	WorkflowWorkspaceResult,
} from '$shared/workflow-types';
import { WorkflowDecodeError } from './workflow-decode-error.js';
import {
	flag,
	integer,
	positiveU32,
	jsonObject,
	jsonValue,
	list,
	liveChatId,
	oneOf,
	optional,
	record,
	runOrigin,
	runStatus,
	stringRecord,
	text,
	type Decoder,
} from './workflow-decode-fields.js';

export { WorkflowDecodeError } from './workflow-decode-error.js';
export { decodeSidebarResponse } from './workflow-sidebar-decoder.js';

const scalarType = oneOf(['text', 'number', 'boolean', 'json', 'model', 'project'] as const);
const fieldType: Decoder<WorkflowFieldType> = (value, path) => {
	if (typeof value === 'string') return scalarType(value, path);
	const field = record(value, path);
	if (field.type !== 'project' || field.allowNew !== true) throw new WorkflowDecodeError(path);
	return { type: 'project', allowNew: true };
};
const permissionMode = oneOf<PermissionMode>(PERMISSION_MODE_VALUES);
const thinkingMode = oneOf<ThinkingMode>(THINKING_MODE_VALUES);
const actionKind = oneOf<WorkflowActionKind>(['agent', 'shell', 'get_turn', 'resume_agent', 'user_decision']);
const operationKind = oneOf<WorkflowOperationKind>(['agent', 'shell', 'get_turn', 'resume_agent', 'user_decision', 'fork', 'start-agent', 'timer', 'workspace']);
const operationStatus = oneOf<WorkflowOperationStatus>([
	'pending',
	'running',
	'completed',
	'failed',
	'unknown',
	'stopped',
	'budget-limited',
]);
const simulationStatus = oneOf<WorkflowSimulateResponse['status']>([
	'awaiting-fixture',
	'completed',
	'failed',
	'unknown',
	'budget-limited',
	'invalid',
	'error',
	'cancelled',
	'stopped',
]);
const observationKind = oneOf<WorkflowObservationKind>([
	'agent',
	'agent-started',
	'receipt',
	'turn',
	'refused',
	'shell',
	'decision',
	'signal',
	'close',
	'timer-fired',
	'workspace',
	'failure',
	'unknown',
	'stopped',
]);

function schema(value: unknown, path: string): WorkflowSchema {
	const source = record(value, path);
	const result: WorkflowSchema = {};
	for (const [key, entry] of Object.entries(source)) result[key] = fieldType(entry, `${path}.${key}`);
	return result;
}

function choice(value: unknown, path: string): WorkflowChoice {
	const source = record(value, path);
	return { id: text(source.id, `${path}.id`), fields: schema(source.fields ?? {}, `${path}.fields`) };
}

function sourceRef(value: unknown, path: string): WorkflowSourceRef {
	const source = record(value, path);
	const range = optional(source.range, `${path}.range`, (raw, rangePath) => {
		const bounds = record(raw, rangePath);
		return {
			start: integer(bounds.start, `${rangePath}.start`),
			end: integer(bounds.end, `${rangePath}.end`),
		};
	});
	return {
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
		relativeFile: text(source.relativeFile, `${path}.relativeFile`),
		line: integer(source.line, `${path}.line`),
		...(range ? { range } : {}),
	};
}

function diagnostic(value: unknown, path: string): WorkflowDiagnostic {
	const source = record(value, path);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	return {
		severity: oneOf<WorkflowDiagnostic['severity']>(['error', 'warning'])(
			source.severity,
			`${path}.severity`,
		),
		code: text(source.code, `${path}.code`),
		message: text(source.message, `${path}.message`),
		...(ref ? { source: ref } : {}),
	};
}

const SETTINGS_TEXT_KEYS = [
	'executorId',
	'projectPath',
	'agentId',
	'model',
	'apiProviderId',
	'modelEndpointId',
] as const;

function settings(value: unknown, path: string): WorkflowSettings {
	const source = record(value ?? {}, path);
	const result: WorkflowSettings = {};
	for (const key of ['dynamicModel', 'dynamicProject', 'inheritsModel', 'inheritsProject'] as const) {
		if (source[key] !== undefined) result[key] = flag(source[key], `${path}.${key}`);
	}
	if (source.providerRevision !== undefined) result.providerRevision = integer(source.providerRevision, `${path}.providerRevision`);
	for (const key of SETTINGS_TEXT_KEYS) {
		const entry = optional(source[key], `${path}.${key}`, text);
		if (entry !== undefined) result[key] = entry;
	}
	const permission = optional(source.permissionMode, `${path}.permissionMode`, permissionMode);
	if (permission !== undefined) result.permissionMode = permission;
	const thinking = optional(source.thinkingMode, `${path}.thinkingMode`, thinkingMode);
	if (thinking !== undefined) result.thinkingMode = thinking;
	const permissions = optional(source.scriptPermissions, `${path}.scriptPermissions`, scriptPermissions);
	if (permissions !== undefined) result.scriptPermissions = permissions;
	return result;
}

function scriptPermissions(value: unknown, path: string): ScriptPermissions {
	const permissions = parseScriptPermissions(value);
	if (!permissions) throw new WorkflowDecodeError(path);
	return permissions;
}

function action(value: unknown, path: string): WorkflowAction {
	const source = record(value, path);
	const signals: Record<string, WorkflowSchema> = {};
	for (const [key, entry] of Object.entries(record(source.signals ?? {}, `${path}.signals`))) {
		signals[key] = schema(entry, `${path}.signals.${key}`);
	}
	const prompt = optional(source.prompt, `${path}.prompt`, text);
	const script = optional(source.script, `${path}.script`, text);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	return {
		id: text(source.id, `${path}.id`),
		kind: actionKind(source.kind, `${path}.kind`),
		...(prompt !== undefined ? { prompt } : {}),
		...(script !== undefined ? { script } : {}),
		settings: settings(source.settings, `${path}.settings`),
		choices: list(source.choices ?? [], `${path}.choices`, choice),
		signals,
		...(ref ? { source: ref } : {}),
	};
}

function program(value: unknown, path: string): WorkflowProgram {
	const source = record(value, path);
	return {
		name: text(source.name, `${path}.name`),
		inputs: schema(source.inputs ?? {}, `${path}.inputs`),
		actions: list(source.actions, `${path}.actions`, action),
	};
}

function cause(value: unknown, path: string): WorkflowCause {
	const source = record(value, path);
	switch (source.kind) {
		case 'entry':
			return { kind: 'entry' };
		case 'completion':
			return { kind: 'completion', operationId: text(source.operationId, `${path}.operationId`) };
		case 'choice':
			return {
				kind: 'choice',
				operationId: text(source.operationId, `${path}.operationId`),
				choiceId: text(source.choiceId, `${path}.choiceId`),
			};
		case 'signal':
			return {
				kind: 'signal',
				operationId: text(source.operationId, `${path}.operationId`),
				occurrenceId: text(source.occurrenceId, `${path}.occurrenceId`),
				signalId: text(source.signalId, `${path}.signalId`),
				itemKey: text(source.itemKey, `${path}.itemKey`),
			};
		case 'join':
			return {
				kind: 'join',
				groupId: text(source.groupId, `${path}.groupId`),
				memberRefs: list(source.memberRefs, `${path}.memberRefs`, text),
			};
		default:
			throw new WorkflowDecodeError(`${path}.kind`);
	}
}

function traceOperation(value: unknown, path: string, chatIdDecoder: Decoder<string>): WorkflowTraceOperation {
	const source = record(value, path);
	const forkFrom = optional(source.forkFrom, `${path}.forkFrom`, text);
	const ref = optional(source.source, `${path}.source`, sourceRef);
	const result = source.result === undefined ? undefined : jsonValue(source.result, `${path}.result`);
	return {
		id: text(source.id, `${path}.id`),
		kind: operationKind(source.kind, `${path}.kind`),
		branchPath: list(source.branchPath, `${path}.branchPath`, text),
		actionId: text(source.actionId, `${path}.actionId`),
		occurrence: integer(source.occurrence, `${path}.occurrence`),
		status: operationStatus(source.status, `${path}.status`),
		...(source.resolvedSettings !== undefined && { resolvedSettings: settings(source.resolvedSettings, `${path}.resolvedSettings`) }),
		...(source.receipt !== undefined && { receipt: checked(source.receipt, `${path}.receipt`, isWorkflowTurnReceipt) }),
		...(source.turn !== undefined && { turn: checked(source.turn, `${path}.turn`, isWorkflowTurnResult) }),
		data: jsonObject(source.data ?? {}, `${path}.data`),
		...(result !== undefined ? { result } : {}),
		attempts: list(source.attempts ?? [], `${path}.attempts`, (raw, attemptPath) => {
			const attempt = record(raw, attemptPath);
			const chatId = optional(attempt.chatId, `${attemptPath}.chatId`, chatIdDecoder);
			const reason = optional(attempt.reason, `${attemptPath}.reason`, text);
			const flags: Pick<WorkflowTraceAttempt, 'outstandingUnknown' | 'canRetry' | 'canAbandon'> = {};
			for (const key of ['outstandingUnknown', 'canRetry', 'canAbandon'] as const) {
				if (attempt[key] !== undefined) flags[key] = flag(attempt[key], `${attemptPath}.${key}`);
			}
			return {
				number: integer(attempt.number, `${attemptPath}.number`),
				status: operationStatus(attempt.status, `${attemptPath}.status`),
				...(chatId ? { chatId } : {}),
				...(reason ? { reason } : {}),
				...flags,
			};
		}),
		causes: list(source.causes ?? [], `${path}.causes`, cause),
		...(forkFrom ? { forkFrom } : {}),
		...(ref ? { source: ref } : {}),
	};
}

function simulationChatId(value: unknown, path: string): string {
	return isSimulatedWorkflowChatId(value) ? value : liveChatId(value, path);
}

function pendingFixture(value: unknown, path: string): WorkflowPendingFixture {
	const source = record(value, path);
	return {
		...(source.prompt !== undefined && { prompt: text(source.prompt, `${path}.prompt`) }),
		...(source.pendingBypass !== undefined && { pendingBypass: settings(source.pendingBypass, `${path}.pendingBypass`) }),
		operationId: text(source.operationId, `${path}.operationId`),
		branchPath: list(source.branchPath, `${path}.branchPath`, text),
		actionId: text(source.actionId, `${path}.actionId`),
		occurrence: integer(source.occurrence, `${path}.occurrence`),
		kind: operationKind(source.kind, `${path}.kind`),
		choices: list(source.choices ?? [], `${path}.choices`, choice),
		accepts: list(source.accepts ?? [], `${path}.accepts`, observationKind),
	};
}

function selectionSpecs({ modelSpec, projectSpec }: Record<string, unknown>, path: string) {
	return {
		...(modelSpec !== undefined && { modelSpec: checked(modelSpec, `${path}.modelSpec`, isWorkflowModelSpec) }),
		...(projectSpec !== undefined && { projectSpec: checked(projectSpec, `${path}.projectSpec`, isWorkflowProjectSpec) }),
	};
}

function launchTarget(value: unknown, path: string): WorkflowTarget {
	const source = record(value, path);
	return {
		executorId: text(source.executorId, `${path}.executorId`),
		projectPath: text(source.projectPath, `${path}.projectPath`),
		agentId: text(source.agentId, `${path}.agentId`),
		...selectionSpecs(source, path),
	};
}

export function decodeWorkflowDefaults(value: unknown, path: string): WorkflowBundle['runDefaults'] {
	if (value === undefined) return undefined;
	const defaults = settings(value, path);
	if (defaults.executorId !== undefined || defaults.projectPath !== undefined) throw new WorkflowDecodeError(path);
	const source = record(value, path);
	const { inputDefaults } = source;
	return {
		...defaults,
		...(inputDefaults !== undefined && { inputDefaults: jsonObject(inputDefaults, `${path}.inputDefaults`) }),
		...selectionSpecs(source, path),
	};
}

function checked<T>(value: unknown, path: string, valid: (value: unknown) => value is T): T {
	if (!valid(value)) throw new WorkflowDecodeError(path);
	return value;
}

function bundle(value: unknown, path: string): WorkflowBundle {
	const source = record(value, path);
	const { semanticsVersion } = source;
	if (!isWorkflowSemanticsVersion(semanticsVersion)) {
		throw new WorkflowDecodeError(`${path}.semanticsVersion`);
	}
	const entry = text(source.entry, `${path}.entry`);
	const files = stringRecord(source.files, `${path}.files`);
	if (!isWorkflowEntryPath(entry) || !Object.hasOwn(files, entry)) throw new WorkflowDecodeError(`${path}.entry`);
	return {
		entry,
		files,
		...(source.runDefaults === undefined ? {} : { runDefaults: decodeWorkflowDefaults(source.runDefaults, `${path}.runDefaults`) }),
		semanticsVersion,
	};
}

export function decodeWorkflowWorkspaceResult(value: unknown, path = 'workspace.result'): WorkflowWorkspaceResult {
	return workspaceResult(value, path, liveChatId);
}

export function decodeWorkflowWorkspaceFixtureResult(value: unknown): WorkflowWorkspaceResult {
	return workspaceResult(value, 'workspace.result', simulationChatId);
}

function workspaceResult(value: unknown, path: string, targetChatId: Decoder<string>): WorkflowWorkspaceResult {
	const source = record(value, path);
	const kind = oneOf(['listChats', 'captureCheckpoint', 'searchTranscripts', 'readChat', 'stopAgent', 'ticketRead', 'ticketWrite', 'schedulePrompt'] as const)(source.kind, `${path}.kind`);
	if (kind === 'schedulePrompt') {
		const chatId = targetChatId(source.chatId, `${path}.chatId`);
		const outcome = scheduleOutcome(source.outcome, `${path}.outcome`);
		return { kind, chatId, outcome };
	}
	if (kind === 'ticketWrite') {
		return { kind, receipt: ticketProjection(parseTicketMutationReceipt, source.receipt, `${path}.receipt`) };
	}
	if (kind === 'ticketRead') {
		const replyPath = `${path}.reply`;
		const reply = record(source.reply, replyPath);
		const replyKind = oneOf(['list', 'read', 'history'] as const)(reply.kind, `${replyPath}.kind`);
		const dataPath = `${replyPath}.data`;
		switch (replyKind) {
			case 'list': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketPage, reply.data, dataPath) } };
			case 'read': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketDetail, reply.data, dataPath) } };
			case 'history': return { kind, reply: { kind: replyKind, data: ticketProjection(parseTicketHistoryPage, reply.data, dataPath) } };
		}
	}
	if (kind === 'stopAgent') {
		const chatId = targetChatId(source.chatId, `${path}.chatId`);
		const turnId = optional(source.turnId, `${path}.turnId`, text);
		return {
			kind, chatId, ...(turnId === undefined ? {} : { turnId }),
			outcome: oneOf(['not-current', 'already-idle', 'interrupt-requested', 'failed'] as const)(source.outcome, `${path}.outcome`),
		};
	}
	if (kind === 'captureCheckpoint') {
		return { kind, chatId: targetChatId(source.chatId, `${path}.chatId`), checkpointId: text(source.checkpointId, `${path}.checkpointId`) };
	}
	if (kind === 'searchTranscripts') {
		const body = record(source.page, `${path}.page`);
		const cursor = record(body.page, `${path}.page.page`);
		return { kind, page: parseChatSearchResponse({
			query: text(body.query, `${path}.page.query`),
			mode: oneOf(CHAT_SEARCH_RESULT_MODES)(body.mode, `${path}.page.mode`),
			snippetLimit: integer(body.snippetLimit, `${path}.page.snippetLimit`),
			offset: integer(cursor.offset, `${path}.page.page.offset`),
			limit: integer(cursor.limit, `${path}.page.page.limit`),
		}, body) };
	}
	if (kind === 'readChat') {
		const location = `${path}.window`;
		const window = record(source.window, location);
		return { kind, window: {
			chatId: targetChatId(window.chatId, `${location}.chatId`),
			transcriptViewId: text(window.transcriptViewId, `${location}.transcriptViewId`),
			messages: list(window.messages, `${location}.messages`, (value, itemPath) => {
				const entry = record(value, itemPath);
				if (!parseChatMessage(entry.message)) throw new WorkflowDecodeError(`${itemPath}.message`);
				const message = entry.message as NonNullable<ReturnType<typeof parseChatMessage>>;
				return { ordinal: integer(entry.ordinal, `${itemPath}.ordinal`), message };
			}),
			truncated: flag(window.truncated, `${location}.truncated`),
		} };
	}
	const page = record(source.page, `${path}.page`);
	const nextOffset = optional(page.nextOffset, `${path}.page.nextOffset`, integer);
	return {
		kind,
		items: list(source.items, `${path}.items`, (value, itemPath) => {
			const item = record(value, itemPath);
			const phase = optional(item.processingPhase, `${itemPath}.processingPhase`,
				oneOf(['running', 'stopping', 'reconnecting'] as const));
			return {
				chatId: liveChatId(item.chatId, `${itemPath}.chatId`),
				executorId: text(item.executorId, `${itemPath}.executorId`),
				title: text(item.title, `${itemPath}.title`),
				agentId: text(item.agentId, `${itemPath}.agentId`),
				...(phase === undefined ? {} : { processingPhase: phase }),
			};
		}),
		page: {
			offset: integer(page.offset, `${path}.page.offset`),
			limit: integer(page.limit, `${path}.page.limit`),
			total: integer(page.total, `${path}.page.total`),
			hasMore: flag(page.hasMore, `${path}.page.hasMore`),
			...(nextOffset === undefined ? {} : { nextOffset }),
		},
	};
}

function scheduleOutcome(value: unknown, path: string): Extract<WorkflowWorkspaceResult, { kind: 'schedulePrompt' }>['outcome'] {
	const outcome = record(value, path);
	const status = oneOf(['scheduled', 'uncertain'] as const)(outcome.status, `${path}.status`);
	if (status === 'uncertain') {
		if (Object.keys(outcome).some((key) => key !== 'status' && key !== 'scheduleId')) throw new WorkflowDecodeError(path);
		return { status, scheduleId: scheduleId(outcome.scheduleId, `${path}.scheduleId`) };
	}
	if (Object.keys(outcome).some((key) => key !== 'status' && key !== 'receipt')) throw new WorkflowDecodeError(path);
	const receiptPath = `${path}.receipt`;
	const receipt = record(outcome.receipt, receiptPath);
	if (!isMinuteAlignedIso(receipt.next_run_at) || !/^\d{4}-/.test(receipt.next_run_at)) throw new WorkflowDecodeError(`${receiptPath}.next_run_at`);
	if (receipt.busy !== 'skip') throw new WorkflowDecodeError(`${receiptPath}.busy`);
	if (Object.keys(receipt).some((key) => !['schedule_id', 'next_run_at', 'busy'].includes(key))) throw new WorkflowDecodeError(receiptPath);
	return { status, receipt: {
		schedule_id: scheduleId(receipt.schedule_id, `${receiptPath}.schedule_id`), next_run_at: receipt.next_run_at, busy: receipt.busy,
	} };
}

function scheduleId(value: unknown, path: string): string {
	const id = text(value, path);
	if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)) throw new WorkflowDecodeError(path);
	return id;
}

function ticketProjection<T>(parser: (value: unknown) => T, value: unknown, path: string): T {
	try {
		return parser(value);
	} catch {
		throw new WorkflowDecodeError(path);
	}
}

function definition(value: unknown, path: string): WorkflowDefinition {
	const source = record(value, path);
	return {
		definitionId: text(source.definitionId, `${path}.definitionId`),
		name: text(source.name, `${path}.name`),
		revision: integer(source.revision, `${path}.revision`),
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
	};
}

function run(value: unknown, path: string): WorkflowRun {
	const source = record(value, path);
	const published = optional(source.published, `${path}.published`, (value, location) => {
		const identity = record(value, location);
		return { definitionId: text(identity.definitionId, `${location}.definitionId`), revision: integer(identity.revision, `${location}.revision`) };
	});
	return {
		runId: text(source.runId, `${path}.runId`),
		name: text(source.name, `${path}.name`),
		status: runStatus(source.status, `${path}.status`),
		origin: runOrigin(source.origin, `${path}.origin`),
		...(published ? { published } : {}),
		archived: flag(source.archived, `${path}.archived`),
		bundleDigest: text(source.bundleDigest, `${path}.bundleDigest`),
		journalVersion: integer(source.journalVersion, `${path}.journalVersion`),
		isDraftTest: flag(source.isDraftTest, `${path}.isDraftTest`),
		createdAt: text(source.createdAt, `${path}.createdAt`),
		updatedAt: text(source.updatedAt, `${path}.updatedAt`),
	};
}

function previewAction(value: unknown, path: string): WorkflowPreviewAction {
	const source = record(value, path);
	const script = optional(source.script, `${path}.script`, text);
	const nativePointFork = optional(source.nativePointFork, `${path}.nativePointFork`, flag);
	return {
		...settings(source, path),
		actionId: text(source.actionId, `${path}.actionId`),
		kind: actionKind(source.kind, `${path}.kind`),
		inherited: list(source.inherited ?? [], `${path}.inherited`, text),
		...(script !== undefined ? { script } : {}),
		maxActivations: integer(source.maxActivations, `${path}.maxActivations`),
		...(nativePointFork === undefined ? {} : { nativePointFork }),
	};
}

export function decodeValidateResponse(value: unknown): WorkflowValidateResponse {
	const source = record(value, 'validate');
	const decoded = optional(source.program, 'validate.program', program);
	return {
		draftRevision: integer(source.draftRevision, 'validate.draftRevision'),
		bundleDigest: text(source.bundleDigest, 'validate.bundleDigest'),
		...(decoded ? { program: decoded } : {}),
		diagnostics: list(source.diagnostics ?? [], 'validate.diagnostics', diagnostic),
	};
}

export function decodeSimulateResponse(value: unknown): WorkflowSimulateResponse {
	const source = record(value, 'simulate');
	if (source.kind !== 'simulation') throw new WorkflowDecodeError('simulate.kind');
	const result = source.result === undefined ? undefined : jsonValue(source.result, 'simulate.result');
	return {
		kind: 'simulation',
		draftRevision: integer(source.draftRevision, 'simulate.draftRevision'),
		bundleDigest: text(source.bundleDigest, 'simulate.bundleDigest'),
		scenarioDigest: text(source.scenarioDigest, 'simulate.scenarioDigest'),
		status: simulationStatus(source.status, 'simulate.status'),
		pending: list(source.pending ?? [], 'simulate.pending', pendingFixture),
		trace: list(source.trace ?? [], 'simulate.trace', (value, path) => traceOperation(value, path, simulationChatId)),
		diagnostics: list(source.diagnostics ?? [], 'simulate.diagnostics', diagnostic),
		unusedFixtures: list(source.unusedFixtures ?? [], 'simulate.unusedFixtures', (raw, path) => {
			const entry = record(raw, path);
			return { index: integer(entry.index, `${path}.index`), reason: text(entry.reason, `${path}.reason`) };
		}),
		truncated: flag(source.truncated ?? false, 'simulate.truncated'),
		...(result !== undefined ? { result } : {}),
	};
}

export function decodeDefinitionsResponse(value: unknown): WorkflowDefinitionsResponse {
	const source = record(value, 'definitions');
	const nextCursor = optional(source.nextCursor, 'definitions.nextCursor', text);
	return {
		definitions: list(source.definitions, 'definitions.definitions', definition),
		...(nextCursor ? { nextCursor } : {}),
	};
}

export function decodeDefinitionResponse(value: unknown): WorkflowDefinitionResponse {
	const source = record(value, 'definitionDetail');
	const nextCursor = optional(source.nextCursor, 'definitionDetail.nextCursor', text);
	return {
		definition: definition(source.definition, 'definitionDetail.definition'),
		revisions: list(source.revisions ?? [], 'definitionDetail.revisions', definition),
		...(nextCursor ? { nextCursor } : {}),
	};
}

export function decodeDefinition(value: unknown): WorkflowDefinition {
	return definition(value, 'definition');
}

export function decodeBundleResponse(value: unknown): WorkflowBundleResponse {
	const source = record(value, 'bundle');
	return {
		bundleDigest: text(source.bundleDigest, 'bundle.bundleDigest'),
		bundle: bundle(source.bundle, 'bundle.bundle'),
	};
}

function launchBudget(value: unknown, path: string): WorkflowBudget {
	const { maxLaunches } = record(value, path);
	return maxLaunches === undefined ? {} : { maxLaunches: positiveU32(maxLaunches, `${path}.maxLaunches`) };
}

const controllerCapability = oneOf<WorkflowControllerCapability>([
	'listChats', 'captureCheckpoint', 'searchTranscripts', 'readChat',
	'resumeAgent', 'stopAgent', 'ticketRead', 'ticketWrite', 'schedulePrompt',
]);

function controllerActions(value: unknown, path: string): WorkflowControllerActions {
	const source = record(value, path);
	if (source.scope !== 'workspace') throw new WorkflowDecodeError(`${path}.scope`);
	return {
		scope: source.scope,
		capabilities: list(source.capabilities, `${path}.capabilities`, controllerCapability),
	};
}

export function decodePreviewResponse(value: unknown): WorkflowPreviewResponse {
	const source = record(value, 'preview');
	if (!isWorkflowSemanticsVersion(source.semanticsVersion)) throw new WorkflowDecodeError('preview.semanticsVersion');
	return {
		previewDigest: text(source.previewDigest, 'preview.previewDigest'),
		bundleDigest: text(source.bundleDigest, 'preview.bundleDigest'),
		inputsDigest: text(source.inputsDigest, 'preview.inputsDigest'),
		semanticsVersion: source.semanticsVersion,
		actions: list(source.actions, 'preview.actions', previewAction),
		controllerActions: controllerActions(source.controllerActions, 'preview.controllerActions'),
		requiresBypassConfirmation: flag(
			source.requiresBypassConfirmation,
			'preview.requiresBypassConfirmation',
		),
		budget: launchBudget(source.budget, 'preview.budget'),
		diagnostics: list(source.diagnostics ?? [], 'preview.diagnostics', diagnostic),
	};
}

export function decodeRunResponse(value: unknown): WorkflowRunResponse {
	return { run: run(record(value, 'runResponse').run, 'runResponse.run') };
}

export function decodeRunsResponse(value: unknown): WorkflowRunsResponse {
	const source = record(value, 'runs');
	const nextCursor = optional(source.nextCursor, 'runs.nextCursor', text);
	return { runs: list(source.runs, 'runs.runs', run), ...(nextCursor ? { nextCursor } : {}) };
}

function runOutstanding(value: unknown, path: string): WorkflowRunOutstanding {
	const source = record(value, path);
	return {
		claimedAttempts: integer(source.claimedAttempts, `${path}.claimedAttempts`),
		unknownAttempts: integer(source.unknownAttempts, `${path}.unknownAttempts`),
		canArchive: flag(source.canArchive, `${path}.canArchive`),
		canAbandon: flag(source.canAbandon, `${path}.canAbandon`),
	};
}

function onlyTrue(value: unknown, path: string): true {
	if (value !== true) throw new WorkflowDecodeError(path);
	return true;
}

function runAdditions(value: unknown, path: string): WorkflowRunAdditions {
	const source = record(value, path);
	const signals = record(source.openSignals, `${path}.openSignals`);
	return {
		actionIds: list(source.actionIds, `${path}.actionIds`, text),
		openSignals: Object.fromEntries(
			Object.keys(signals).map((operationId) => [
				operationId,
				list(signals[operationId], `${path}.openSignals.${operationId}`, text),
			]),
		),
	};
}

export function decodeRunDetail(value: unknown): WorkflowRunDetail {
	const source = record(value, 'runDetail');
	const nextCursor = optional(source.nextCursor, 'runDetail.nextCursor', text);
	const result = source.result === undefined ? undefined : jsonValue(source.result, 'runDetail.result');
	const runDiagnostic = optional(source.diagnostic, 'runDetail.diagnostic', diagnostic);
	const additions = optional(source.additions, 'runDetail.additions', runAdditions);
	const pendingTruncated = optional(source.pendingTruncated, 'runDetail.pendingTruncated', onlyTrue);
	return {
		run: run(source.run, 'runDetail.run'),
		launchTarget: launchTarget(source.launchTarget, 'runDetail.launchTarget'),
		launchBudget: launchBudget(source.launchBudget, 'runDetail.launchBudget'),
		...(runDiagnostic ? { diagnostic: runDiagnostic } : {}),
		inputs: jsonObject(source.inputs ?? {}, 'runDetail.inputs'),
		budget: (() => {
			const budget = record(source.budget, 'runDetail.budget');
			return {
				launchesUsed: integer(budget.launchesUsed, 'runDetail.budget.launchesUsed'),
				maxLaunches: integer(budget.maxLaunches, 'runDetail.budget.maxLaunches'),
			};
		})(),
		outstanding: runOutstanding(source.outstanding, 'runDetail.outstanding'),
		trace: list(source.trace ?? [], 'runDetail.trace', (value, path) => traceOperation(value, path, liveChatId)),
		pending: list(source.pending ?? [], 'runDetail.pending', pendingFixture),
		...(pendingTruncated ? { pendingTruncated } : {}),
		...(additions ? { additions } : {}),
		...(nextCursor ? { nextCursor } : {}),
		...(result !== undefined ? { result } : {}),
	};
}

function capturedFile(value: unknown, path: string): WorkflowCapturedFile {
	const source = record(value, path);
	return {
		path: text(source.path, `${path}.path`),
		revision: text(source.revision, `${path}.revision`),
		origin: oneOf(['file', 'buffer'] as const)(source.origin, `${path}.origin`),
	};
}

export function decodeCaptureResponse(value: unknown): WorkflowCaptureResponse {
	const source = record(value, 'capture');
	return {
		executorId: text(source.executorId, 'capture.executorId'),
		rootPath: text(source.rootPath, 'capture.rootPath'),
		bundleDigest: text(source.bundleDigest, 'capture.bundleDigest'),
		bundle: bundle(source.bundle, 'capture.bundle'),
		files: list(source.files, 'capture.files', capturedFile),
	};
}
