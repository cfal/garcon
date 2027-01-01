import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { canonicalLfText } from '$lib/workflows/source/workflow-source-offsets.js';
import { stableJsonStringify } from '$shared/json';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { NewChatFormState } from '$lib/chat/new-chat/new-chat-form-state.svelte.js';
import {
	advanceRecurringAnchor,
	localDateTimeToUtcIso,
	localDateValue,
	localTimeValue,
	nextLocalTimeUtcIso,
	recurringOccurrences,
} from '$lib/scheduling/local-schedule';
import {
	SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX,
	SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN,
	SCHEDULED_PROMPT_MAX_LENGTH,
	hasLeadingSlashCommand,
	normalizeScheduledPromptName,
	normalizeScheduledChatTitleTemplate,
	scheduledPromptFitsRenderedLimit,
	type ScheduledPrompt,
	type ScheduledPromptDefinitionInput,
} from '$shared/scheduled-prompts';
import * as m from '$lib/paraglide/messages.js';

const MINUTES_BY_UNIT = { minutes: 1, hours: 60, days: 1440, weeks: 10080 } as const;

export type ScheduleIssue = 'incomplete' | 'past' | 'interval' | 'end-before-start';

type ScheduleField = 'date' | 'time' | 'interval' | 'end';
type ScheduleInput = ScheduledPromptDefinitionInput['schedule'];
type ScheduleEvaluation =
	| { schedule: ScheduleInput; issue: null; field?: never }
	| { schedule: null; issue: ScheduleIssue; field: ScheduleField };

export interface SchedulePreview {
	field?: ScheduleField;
	issue: ScheduleIssue | null;
	upcomingRuns: string[];
	endAt: string | null;
}

function invalidSchedule(issue: ScheduleIssue, field: ScheduleField): ScheduleEvaluation {
	return { schedule: null, issue, field };
}

export interface ScheduledPromptFormStateOptions {
	executors?: ExecutorsStore;
	get selectableAgentIds(): readonly SessionAgentId[];
}

export class ScheduledPromptFormState {
	readonly startup: NewChatFormState;
	scheduleType = $state<'once' | 'recurring'>('once');
	date = $state('');
	time = $state('09:00');
	intervalAmount = $state(1);
	intervalUnit = $state<keyof typeof MINUTES_BY_UNIT>('days');
	recurrenceEnd = $state<'forever' | 'until'>('forever');
	endDate = $state('');
	targetType = $state<'new-chat' | 'existing-chat'>('new-chat');
	existingChatId = $state<string | null>(null);
	busyBehavior = $state<'queue' | 'skip'>('queue');
	readonly buffer = new WorkflowSourceBuffer('prompt.md', '');
	#savedPrompt = $state('');
	#savedText = $derived(canonicalLfText(this.#savedPrompt));
	get prompt(): string {
		return this.buffer.content;
	}
	set prompt(text: string) {
		this.buffer.replaceContent(canonicalLfText(text));
	}
	taskName = $state('');
	customTitleEnabled = $state(false);
	customTitleTemplate = $state('');
	saving = $state(false);
	creationUnconfirmed = $state(false);
	promptTransformPending = $state(false);
	error = $state<string | null>(null);
	#savedFields = $state.raw<{ date: string; time: string; values: string } | null>(null);
	#savedNewChat = $state(false);
	#savedStartup = $state.raw<string | null>(null);
	#originalNextRunAt: string | null = null;
	#originalLocalDate: string | null = null;
	#originalLocalTime: string | null = null;
	#originalEndAt: string | null = null;
	#originalEndDate: string | null = null;

	constructor(
		private readonly modelCatalog: ModelCatalogStore,
		remoteSettings: RemoteSettingsStore,
		private readonly sessions: Pick<ChatSessionsStore, 'hasChat' | 'isDraft'> & {
			readonly byId: Record<
				string,
				Pick<ChatSessionsStore['byId'][string], 'agentId' | 'executorId'> & { projectPath?: string }
			>;
		},
		private readonly options: ScheduledPromptFormStateOptions,
	) {
		this.startup = new NewChatFormState({
			modelCatalog,
			executors: options.executors,
			remoteSettings,
			scriptPermissions: null,
			get selectableAgentIds() {
				return options.selectableAgentIds;
			},
		});
	}

	canSaveAt(now = new Date()): boolean {
		return (
			!this.saving &&
			!this.creationUnconfirmed &&
			!this.promptTransformPending &&
			this.promptError === null &&
			this.nameError === null &&
			this.titleError === null &&
			this.scheduleIssue(now) === null &&
			this.targetValid
		);
	}

	get intervalMinutes(): number {
		return this.intervalAmount * MINUTES_BY_UNIT[this.intervalUnit];
	}

	get intervalAmountMax(): number {
		return Math.floor(SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX / MINUTES_BY_UNIT[this.intervalUnit]);
	}

	get promptError(): string | null {
		if (!this.prompt.trim()) return m.scheduled_prompts_prompt_required();
		if (this.normalizedPrompt.length > SCHEDULED_PROMPT_MAX_LENGTH) {
			return m.scheduled_prompts_prompt_too_long();
		}
		if (!scheduledPromptFitsRenderedLimit(this.normalizedPrompt)) {
			return m.scheduled_prompts_prompt_rendered_too_long();
		}
		if (this.executionPolicy === 'conversation' && hasLeadingSlashCommand(this.prompt))
			return m.scheduled_prompts_slash_command_error();
		return null;
	}

	get nameError(): string | null {
		return normalizeScheduledPromptName(this.taskName) === null
			? m.scheduled_prompts_name_invalid()
			: null;
	}

	get titleError(): string | null {
		if (this.targetType !== 'new-chat' || !this.customTitleEnabled) return null;
		return normalizeScheduledChatTitleTemplate(this.customTitleTemplate) === null
			? m.scheduled_prompts_title_invalid()
			: null;
	}

	get snippetContext() {
		if (this.targetType === 'existing-chat') {
			const chatId = this.existingChatId;
			return chatId && this.sessions.hasChat(chatId) && !this.sessions.isDraft(chatId)
				? ({ type: 'scheduled-prompt', target: { type: 'chat', chatId } } as const)
				: null;
		}
		const { startup } = this;
		if (startup.validationStatus !== 'valid' || !startup.executorReady) return null;
		return {
			type: 'scheduled-prompt',
			target: {
				type: 'new-chat',
				projectPath: startup.nonblankPath,
				executorId: startup.executorId,
			},
		} as const;
	}

	get snippetContextKey() {
		const chat = this.sessions.byId[this.existingChatId ?? ''];
		const source =
			this.targetType === 'new-chat'
				? [this.startup.pathContextKey, this.startup.nonblankPath, this.startup.agentId]
				: [this.existingChatId, chat?.executorId, chat?.projectPath, chat?.agentId];
		return JSON.stringify([...source, this.executionPolicy]);
	}

	get executionPolicy(): 'literal' | 'conversation' | null {
		const selection =
			this.targetType === 'new-chat' ? this.startup : this.sessions.byId[this.existingChatId ?? ''];
		if (!selection) return null;
		const agent = this.modelCatalog.forExecutor(selection.executorId).getAgent(selection.agentId);
		return agent?.executionPolicy ?? null;
	}

	private get normalizedPrompt(): string {
		const text = this.prompt === this.#savedText ? this.#savedPrompt : this.prompt;
		return this.executionPolicy === 'conversation' ? text.trim() : text;
	}

	scheduleIssue(now = new Date()): ScheduleIssue | null {
		return this.#evaluateSchedule(now).issue;
	}

	schedulePreview(runCount: number, now = new Date()): SchedulePreview {
		const { schedule, issue, field } = this.#evaluateSchedule(now);
		if (!schedule) return { issue, field, upcomingRuns: [], endAt: null };
		if (schedule.type === 'once') {
			return { issue: null, upcomingRuns: [schedule.runAtUtc], endAt: null };
		}
		return {
			issue: null,
			upcomingRuns: recurringOccurrences(
				schedule.firstRunAtUtc,
				schedule.intervalMinutes,
				schedule.endAtUtc,
				runCount,
			),
			endAt: schedule.endAtUtc,
		};
	}

	setIntervalMinutes(intervalMinutes: number): void {
		if (intervalMinutes % MINUTES_BY_UNIT.weeks === 0) {
			this.intervalUnit = 'weeks';
			this.intervalAmount = intervalMinutes / MINUTES_BY_UNIT.weeks;
		} else if (intervalMinutes % MINUTES_BY_UNIT.days === 0) {
			this.intervalUnit = 'days';
			this.intervalAmount = intervalMinutes / MINUTES_BY_UNIT.days;
		} else if (intervalMinutes % MINUTES_BY_UNIT.hours === 0) {
			this.intervalUnit = 'hours';
			this.intervalAmount = intervalMinutes / MINUTES_BY_UNIT.hours;
		} else {
			this.intervalUnit = 'minutes';
			this.intervalAmount = intervalMinutes;
		}
	}

	get targetValid(): boolean {
		if (this.targetType === 'existing-chat') {
			return Boolean(
				this.existingChatId &&
				this.sessions.hasChat(this.existingChatId) &&
				!this.sessions.isDraft(this.existingChatId),
			);
		}
		return (
			this.executionPolicy !== null &&
			this.startup.settingsLoaded &&
			this.startup.executorReady &&
			this.startup.modelCatalogValidated &&
			this.options.selectableAgentIds.includes(this.startup.agentId) &&
			this.startup.validationStatus === 'valid' &&
			this.startup.resolvedModelSelection !== null
		);
	}

	dispose(): void {
		this.startup.dispose();
	}

	async initialize(
		scheduledPrompt: ScheduledPrompt | null,
		initialExistingChatId: string | null = null,
	): Promise<void> {
		this.error = null;
		this.saving = false;
		const defaultRunAt = nextLocalTimeUtcIso(this.time);
		if (defaultRunAt) this.date = localDateValue(new Date(defaultRunAt));
		if (scheduledPrompt) this.#fill(scheduledPrompt);
		else if (initialExistingChatId !== null) {
			this.targetType = 'existing-chat';
			this.existingChatId = initialExistingChatId;
		}
		this.#savedFields = this.#fields;
		await this.startup.loadSettingsAndModels();
		this.#savedNewChat = scheduledPrompt?.target.type === 'new-chat';
		this.#savedStartup = this.#startupFields();
		if (scheduledPrompt?.target.type === 'new-chat') this.startup.validateChangedPath();
	}

	#fill(scheduledPrompt: ScheduledPrompt): void {
		if (scheduledPrompt.target.type === 'published-workflow') return;
		this.#savedPrompt = scheduledPrompt.prompt;
		this.prompt = scheduledPrompt.prompt;
		this.taskName = scheduledPrompt.name ?? '';
		this.scheduleType = scheduledPrompt.schedule.type;
		const next = new Date(scheduledPrompt.schedule.nextRunAt);
		this.date = localDateValue(next);
		this.time = localTimeValue(next);
		if (scheduledPrompt.schedule.type === 'recurring') {
			this.setIntervalMinutes(scheduledPrompt.schedule.intervalMinutes);
			this.recurrenceEnd = scheduledPrompt.schedule.endAt ? 'until' : 'forever';
			this.endDate = scheduledPrompt.schedule.endAt
				? localDateValue(new Date(scheduledPrompt.schedule.endAt))
				: '';
		}
		this.#rememberSchedule(scheduledPrompt);

		this.targetType = scheduledPrompt.target.type;
		if (scheduledPrompt.target.type === 'existing-chat') {
			this.existingChatId = scheduledPrompt.target.chatId;
			this.busyBehavior = scheduledPrompt.target.busyBehavior;
			return;
		}
		this.customTitleEnabled = scheduledPrompt.target.chatTitleTemplate !== undefined;
		this.customTitleTemplate = scheduledPrompt.target.chatTitleTemplate ?? '';
		this.startup.restoreStartup(scheduledPrompt.target);
	}

	#rememberSchedule(
		{ schedule }: ScheduledPrompt,
		date = this.date,
		time = this.time,
		endDate = this.endDate,
	): void {
		const recurring = schedule.type === 'recurring' ? schedule : null;
		this.#originalNextRunAt = recurring?.nextRunAt ?? null;
		this.#originalLocalDate = recurring && date;
		this.#originalLocalTime = recurring && time;
		this.#originalEndAt = recurring?.endAt ?? null;
		this.#originalEndDate = (recurring && endDate) || null;
	}

	captureSave() {
		const fields = this.#fields;
		const startup = this.#startupFields(true);
		return (saved: ScheduledPrompt) => {
			this.#savedPrompt = saved.prompt;
			this.#savedNewChat = saved.target.type === 'new-chat';
			this.#savedStartup = startup;
			this.followSchedule(saved, fields);
		};
	}

	followSchedule(saved: ScheduledPrompt, fields = this.#savedFields): void {
		if (!fields) return;
		const next = new Date(saved.schedule.nextRunAt);
		const date = localDateValue(next);
		const time = localTimeValue(next);
		if (this.date === fields.date && this.time === fields.time) {
			this.date = date;
			this.time = time;
		}
		this.#rememberSchedule(
			saved,
			date,
			time,
			saved.schedule.type === 'recurring' && saved.schedule.endAt
				? localDateValue(new Date(saved.schedule.endAt))
				: '',
		);
		this.#savedFields = { ...fields, date, time };
	}

	get hasChanges(): boolean {
		const saved = this.#savedFields;
		return (
			!!saved &&
			(this.date !== saved.date ||
				this.time !== saved.time ||
				this.#values !== saved.values ||
				(this.targetType === 'new-chat' &&
					this.#savedStartup !== null &&
					this.#savedStartup !== this.#startupFields()))
		);
	}

	get #fields() {
		return { date: this.date, time: this.time, values: this.#values };
	}
	get draftKey() {
		const { date, time, values } = this.#fields;
		const original = date === this.#savedFields?.date && time === this.#savedFields.time;
		return JSON.stringify([
			original ? null : [date, time],
			values,
			this.targetType === 'new-chat' && this.#startupFields(),
		]);
	}

	get #values(): string {
		return JSON.stringify([
			this.taskName.trim(),
			this.normalizedPrompt,
			this.scheduleType,
			this.scheduleType === 'recurring' && [
				this.intervalMinutes,
				this.recurrenceEnd === 'until' && this.endDate,
			],
			this.targetType,
			this.targetType === 'existing-chat'
				? [this.existingChatId, this.busyBehavior]
				: this.customTitleEnabled && this.customTitleTemplate.trim(),
		]);
	}

	#startupFields(savedNewChat = this.#savedNewChat): string {
		const { startup } = this;
		const target = startup.modelSelectionTarget;
		return stableJsonStringify([
			startup.executorId,
			startup.nonblankPath,
			(savedNewChat || !startup.startupSelectionAutomatic) && [
				startup.agentId,
				target?.model ?? startup.modelValue,
				target?.apiProviderId ?? null,
				target?.modelEndpointId ?? null,
				target?.modelProtocol ?? null,
				startup.permissionMode,
				startup.thinkingMode,
				startup.agentSettingsById[startup.agentId] ?? null,
			],
			startup.chatTags,
			startup.preambles.choiceSnapshot,
		]);
	}

	buildDefinition(now = new Date()): ScheduledPromptDefinitionInput | null {
		const { schedule } = this.#evaluateSchedule(now);
		if (!schedule || !this.targetValid || this.promptError) return null;
		const name = normalizeScheduledPromptName(this.taskName);
		if (name === null || this.titleError) return null;
		if (this.targetType === 'existing-chat') {
			if (!this.existingChatId) return null;
			return {
				schedule,
				...(name ? { name } : {}),
				target: {
					type: 'existing-chat',
					chatId: this.existingChatId,
					busyBehavior: this.busyBehavior,
				},
				prompt: this.normalizedPrompt,
			};
		}
		const selection = this.startup.resolvedModelSelection;
		if (!selection) return null;
		return {
			schedule,
			...(name ? { name } : {}),
			target: {
				type: 'new-chat',
				...(this.customTitleEnabled ? { chatTitleTemplate: this.customTitleTemplate.trim() } : {}),
				...(this.startup.executorId === 'local' ? {} : { executorId: this.startup.executorId }),
				agentId: this.startup.agentId,
				projectPath: this.startup.nonblankPath,
				model: selection.model,
				apiProviderId: selection.apiProviderId,
				modelEndpointId: selection.modelEndpointId,
				modelProtocol: selection.modelProtocol,
				permissionMode: this.startup.permissionMode,
				thinkingMode: this.startup.thinkingMode,
				agentSettingsById: this.startup.agentSettingsById,
				tags: [...this.startup.chatTags],
				preambleChoice: this.startup.preambles.choiceSnapshot,
			},
			prompt: this.normalizedPrompt,
		};
	}

	private buildRecurringEndAtUtc(): string | null {
		if (this.recurrenceEnd !== 'until') return null;
		if (
			this.#originalEndAt &&
			this.#originalEndDate === this.endDate &&
			this.#originalLocalTime === this.time
		) {
			return this.#originalEndAt;
		}
		return localDateTimeToUtcIso(this.endDate, this.time);
	}

	#recurringFirstRunAt(
		anchor: string | null,
		intervalMinutes: number,
		minimumMs: number,
	): string | null {
		if (
			this.#originalNextRunAt &&
			this.#originalLocalDate === this.date &&
			this.#originalLocalTime === this.time
		) {
			return advanceRecurringAnchor(this.#originalNextRunAt, intervalMinutes, minimumMs);
		}
		return anchor;
	}

	#evaluateSchedule(now: Date): ScheduleEvaluation {
		const minimumMs = Math.floor(now.getTime() / 60_000) * 60_000 + 60_000;
		const anchor = localDateTimeToUtcIso(this.date, this.time);
		if (this.scheduleType === 'once') {
			if (!anchor) return invalidSchedule('incomplete', this.date ? 'time' : 'date');
			if (Date.parse(anchor) < minimumMs) return invalidSchedule('past', 'date');
			return { schedule: { type: 'once', runAtUtc: anchor }, issue: null };
		}
		const intervalMinutes = this.intervalMinutes;
		if (
			!Number.isSafeInteger(this.intervalAmount) ||
			!Number.isSafeInteger(intervalMinutes) ||
			intervalMinutes < SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN ||
			intervalMinutes > SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX
		) {
			return invalidSchedule('interval', 'interval');
		}
		const firstRunAtUtc = this.#recurringFirstRunAt(anchor, intervalMinutes, minimumMs);
		if (!firstRunAtUtc) return invalidSchedule('incomplete', this.date ? 'time' : 'date');
		if (Date.parse(firstRunAtUtc) < minimumMs) return invalidSchedule('past', 'date');
		const endAtUtc = this.buildRecurringEndAtUtc();
		if (this.recurrenceEnd === 'until') {
			if (!endAtUtc) return invalidSchedule('incomplete', 'end');
			if (endAtUtc < firstRunAtUtc) return invalidSchedule('end-before-start', 'end');
		}
		return {
			schedule: { type: 'recurring', firstRunAtUtc, intervalMinutes, endAtUtc },
			issue: null,
		};
	}
}
