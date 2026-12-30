import {
	PREAMBLE_CONTENT_MAX_LENGTH,
	PREAMBLE_AGENT_FILTER_MAX_COUNT,
	PREAMBLE_FILE_CONTEXT_SEPARATOR,
	PREAMBLE_PATH_RULE_MAX_COUNT,
	PREAMBLE_SCRIPT_MAX_BYTES,
	PREAMBLE_TAG_FILTER_MAX_COUNT,
	PREAMBLE_TAG_MAX_CODE_POINTS,
	PREAMBLE_TITLE_MAX_CODE_POINTS,
	type ScriptPreamblePreview,
	type Preamble,
	type PreambleDefinitionInput,
	type PreambleScope,
	type PreambleTagMatchMode,
} from '$shared/preambles';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { canonicalLfText } from '$lib/workflows/source/workflow-source-offsets.js';
import { ApiError } from '$lib/api/client.js';
import { previewScriptPreamble } from '$lib/api/preambles.js';
import type { AgentId } from '$shared/agents';
import { SNIPPET_SHORT_NAME_PATTERN } from '$shared/snippets';
import { normalizeTagSlug } from '$lib/utils/tags.js';
import { createRandomId } from '$lib/utils/random-id.js';
import { effectiveExecutorId } from '$shared/executors';
import * as m from '$lib/paraglide/messages.js';

const utf8Encoder = new TextEncoder();

export interface PreamblePathRuleDraft {
	executorId?: string | null;
	readonly key: string;
	projectPath: string;
	includeNested: boolean;
}

export class PreambleFormState {
	enabled = $state(true);
	title = $state('');
	snippetShortName = $state('');
	readingFile = $state(false);
	#unchanged = $state('');
	scopeType = $state<'global' | 'project-paths'>('global');
	pathRules = $state<PreamblePathRuleDraft[]>([]);
	agentIds = $state<AgentId[]>([]);
	tagFilterMode = $state<PreambleTagMatchMode>('any');
	tagFilterTags = $state<string[]>([]);
	saving = $state(false);
	error = $state<string | null>(null);
	readonly isScript: boolean;
	readonly buffer: WorkflowSourceBuffer;

	constructor(preamble: Preamble | null = null, python = false) {
		this.isScript = preamble ? preamble.script !== undefined : python;
		this.buffer = new WorkflowSourceBuffer(
			this.isScript ? 'preamble.py' : 'preamble.md',
			canonicalLfText(preamble?.script ?? preamble?.content ?? ''),
		);
		this.reset(preamble);
	}

	get titleError(): string | null {
		const title = this.title.trim();
		if (!title) return m.preambles_title_required();
		if (/\r|\n/u.test(title)) return m.preambles_title_one_line();
		if (Array.from(title).length > PREAMBLE_TITLE_MAX_CODE_POINTS) {
			return m.preambles_title_too_long();
		}
		return null;
	}

	readonly contentError = $derived.by((): string | null => {
		const text = this.buffer.content;
		if (!text.trim()) return m.preambles_content_required();
		if (this.isScript) {
			return text.length > PREAMBLE_SCRIPT_MAX_BYTES ||
				utf8Encoder.encode(text).length > PREAMBLE_SCRIPT_MAX_BYTES
				? m.preambles_script_size_limit()
				: null;
		}
		if (text.length > PREAMBLE_CONTENT_MAX_LENGTH) return m.preambles_content_too_long();
		if (text.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)) {
			return m.preambles_content_reserved_separator();
		}
		return null;
	});

	get snippetShortNameError(): string | null {
		if (this.isScript || !this.snippetShortName) return null;
		if (!SNIPPET_SHORT_NAME_PATTERN.test(this.snippetShortName)) {
			return m.preambles_snippet_short_name_invalid();
		}
		return null;
	}

	get scopeError(): string | null {
		return (
			this.scopeGroupError ??
			this.pathRules.map((rule) => this.pathRuleError(rule.key)).find(Boolean) ??
			null
		);
	}

	get scopeGroupError(): string | null {
		if (this.scopeType === 'global') return null;
		if (this.pathRules.length === 0) return m.preambles_path_required();
		if (this.pathRules.length > PREAMBLE_PATH_RULE_MAX_COUNT) {
			return m.preambles_too_many_paths();
		}
		return null;
	}

	get problem(): string | null {
		return this.titleError ?? this.contentError ?? this.snippetShortNameError ?? this.scopeError;
	}

	get canSave(): boolean {
		return !this.saving && !this.readingFile && !this.problem;
	}

	readonly hasChanges = $derived.by(
		() => this.buffer.dirty || this.#settings() !== this.#unchanged,
	);

	get canAddPath(): boolean {
		return this.pathRules.length < PREAMBLE_PATH_RULE_MAX_COUNT;
	}

	pathRuleError(key: string): string | null {
		if (this.scopeType !== 'project-paths') return null;
		const rule = this.pathRules.find((candidate) => candidate.key === key);
		const projectPath = rule?.projectPath ?? '';
		if (!projectPath.trim()) return m.preambles_path_required();
		const matchingPathCount = this.pathRules.filter(
			(candidate) =>
				candidate.projectPath === projectPath &&
				effectiveExecutorId(candidate.executorId) === effectiveExecutorId(rule?.executorId),
		).length;
		if (matchingPathCount > 1) return m.preambles_duplicate_path();
		return null;
	}

	reset(preamble: Preamble | null): void {
		this.enabled = preamble?.enabled ?? !this.isScript;
		this.title = preamble?.title ?? '';
		this.snippetShortName = preamble?.snippetShortName ?? '';
		this.scopeType = preamble?.scope.type ?? 'global';
		this.pathRules =
			preamble?.scope.type === 'project-paths'
				? preamble.scope.rules.map((rule) => ({ key: createRandomId(), ...rule }))
				: [];
		this.agentIds = preamble ? [...preamble.agentIds] : [];
		this.tagFilterMode = preamble?.tagFilter.mode ?? 'any';
		this.tagFilterTags = preamble ? [...preamble.tagFilter.tags] : [];
		this.#unchanged = this.#settings();
	}

	#settings(): string {
		return JSON.stringify([
			this.enabled,
			this.title,
			this.snippetShortName,
			this.scopeType,
			this.pathRules,
			this.agentIds,
			this.tagFilterMode,
			this.tagFilterTags,
		]);
	}

	addPath(projectPath = ''): string | null {
		if (this.pathRules.length >= PREAMBLE_PATH_RULE_MAX_COUNT) return null;
		const key = createRandomId();
		this.pathRules.push({ key, projectPath, includeNested: false });
		return key;
	}

	removePath(key: string): void {
		this.pathRules = this.pathRules.filter((rule) => rule.key !== key);
	}

	toggleAgent(agentId: AgentId): boolean {
		if (this.agentIds.includes(agentId)) {
			this.agentIds = this.agentIds.filter((candidate) => candidate !== agentId);
			return true;
		}
		if (this.agentIds.length >= PREAMBLE_AGENT_FILTER_MAX_COUNT) return false;
		this.agentIds = [...this.agentIds, agentId];
		return true;
	}

	addTag(raw: string): boolean {
		const tag = normalizeTagSlug(raw);
		const invalid =
			!tag ||
			Array.from(tag).length > PREAMBLE_TAG_MAX_CODE_POINTS ||
			this.tagFilterTags.includes(tag) ||
			this.tagFilterTags.length >= PREAMBLE_TAG_FILTER_MAX_COUNT;
		if (invalid) return false;
		this.tagFilterTags = [...this.tagFilterTags, tag];
		return true;
	}

	removeTag(tag: string): void {
		this.tagFilterTags = this.tagFilterTags.filter((candidate) => candidate !== tag);
	}

	buildDefinition(): PreambleDefinitionInput {
		const text = this.buffer.content;
		return {
			enabled: this.enabled,
			title: this.title.trim(),
			...(this.isScript
				? { content: '', script: text }
				: {
						content: text,
						...(this.snippetShortName && { snippetShortName: this.snippetShortName }),
					}),
			agentIds: [...this.agentIds],
			tagFilter: { mode: this.tagFilterMode, tags: [...this.tagFilterTags] },
			scope: this.#buildScope(),
		};
	}

	#buildScope(): PreambleScope {
		if (this.scopeType === 'global') return { type: 'global' };
		return {
			type: 'project-paths',
			rules: this.pathRules.map((rule) => ({
				...(effectiveExecutorId(rule.executorId) === 'local'
					? {}
					: { executorId: rule.executorId }),
				projectPath: rule.projectPath,
				includeNested: rule.includeNested,
			})),
		};
	}
}

export function isManualOnly(preamble: Preamble | null): boolean {
	return (
		preamble?.id === '5bdf6aa6-6abe-4e97-8e40-be733a45c340' &&
		(preamble.builtIn === true ||
			preamble.content ===
				'Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.')
	);
}

export class ScriptCheck {
	preview = $state.raw<ScriptPreamblePreview | null>(null);
	problem = $state<string | null>(null);
	checking = $state(true);
	#pending?: Promise<boolean>;

	constructor(private readonly source: string) {}

	run(): Promise<boolean> {
		return (this.#pending ??= this.#check());
	}

	async #check(): Promise<boolean> {
		try {
			this.preview = await previewScriptPreamble(this.source);
		} catch (error) {
			if (error instanceof ApiError && error.status === 400) {
				this.problem = error.message;
				return false;
			}
			this.#pending = undefined;
		} finally {
			this.checking = false;
		}
		return true;
	}
}
