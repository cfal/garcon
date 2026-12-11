import type { JsonObject, JsonValue } from '$shared/json';
import type {
	WorkflowFixture,
	WorkflowObservation,
	WorkflowSchema,
} from '$shared/workflow-types';
import { workflowPreset, type WorkflowPresetId } from './workflow-presets.js';

export interface WorkflowScenarioSnapshot {
	readonly presetId: WorkflowPresetId | null;
	readonly inputs: Readonly<Record<string, string>>;
	readonly fixtures: readonly WorkflowFixture[];
}

export type WorkflowInputsResult =
	| { readonly ok: true; readonly value: JsonObject }
	| { readonly ok: false; readonly field: string };

const OBSERVATION_KEYS = new Set([
	'agent',
	'shell',
	'decision',
	'signal',
	'close',
	'failure',
	'unknown',
	'stopped',
]);

function isPlainRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseFixture(value: unknown): WorkflowFixture | null {
	if (!isPlainRecord(value)) return null;
	const { branchPath, actionId, occurrence, observation } = value;
	if (
		!Array.isArray(branchPath) ||
		!branchPath.every((segment) => typeof segment === 'string') ||
		typeof actionId !== 'string' ||
		typeof occurrence !== 'number' ||
		!Number.isSafeInteger(occurrence) ||
		occurrence < 1 ||
		!isPlainRecord(observation)
	) {
		return null;
	}
	const keys = Object.keys(observation);
	if (keys.length !== 1 || !OBSERVATION_KEYS.has(keys[0]) || !isPlainRecord(observation[keys[0]])) {
		return null;
	}
	return {
		branchPath: branchPath as string[],
		actionId,
		occurrence,
		observation: observation as unknown as WorkflowObservation,
	};
}

export function parseScenarioSnapshot(value: unknown): WorkflowScenarioSnapshot | null {
	if (!isPlainRecord(value)) return null;
	const presetId = workflowPreset(String(value.presetId))?.id ?? null;
	const inputs: Record<string, string> = {};
	if (isPlainRecord(value.inputs)) {
		for (const [key, entry] of Object.entries(value.inputs)) {
			if (typeof entry === 'string') inputs[key] = entry;
		}
	}
	const fixtures = Array.isArray(value.fixtures)
		? value.fixtures.flatMap((entry) => {
				const fixture = parseFixture(entry);
				return fixture ? [fixture] : [];
			})
		: [];
	return { presetId, inputs, fixtures };
}

export function fixtureKey(fixture: Pick<WorkflowFixture, 'branchPath' | 'actionId' | 'occurrence'>): string {
	return JSON.stringify([fixture.branchPath, fixture.actionId, fixture.occurrence]);
}

export function observationKind(observation: WorkflowObservation): keyof WorkflowObservation & string {
	return Object.keys(observation)[0] as keyof WorkflowObservation & string;
}

export function convertFieldValue(
	type: WorkflowSchema[string] | undefined,
	raw: string,
): { ok: true; value: JsonValue } | { ok: false } {
	switch (type) {
		case 'number': {
			const value = Number(raw.trim());
			return raw.trim() !== '' && Number.isFinite(value) ? { ok: true, value } : { ok: false };
		}
		case 'boolean':
			return raw === 'true' || raw === 'false' ? { ok: true, value: raw === 'true' } : { ok: false };
		case 'json':
			try {
				return { ok: true, value: JSON.parse(raw) as JsonValue };
			} catch {
				return { ok: false };
			}
		default:
			return { ok: true, value: raw };
	}
}

export class WorkflowScenarioState {
	presetId = $state<WorkflowPresetId | null>(null);
	inputs = $state.raw<Readonly<Record<string, string>>>({});
	fixtures = $state.raw<readonly WorkflowFixture[]>([]);
	revision = $state(0);

	constructor(
		snapshot: WorkflowScenarioSnapshot | null,
		private readonly onChange: () => void = () => {},
	) {
		if (snapshot) {
			this.presetId = snapshot.presetId;
			this.inputs = snapshot.inputs;
			this.fixtures = snapshot.fixtures;
		}
	}

	applyPreset(id: WorkflowPresetId): void {
		const preset = workflowPreset(id);
		if (!preset) return;
		this.presetId = preset.id;
		this.inputs = { ...preset.inputs };
		this.fixtures = [...preset.fixtures];
		this.#changed();
	}

	setInput(name: string, value: string): void {
		if (this.inputs[name] === value) return;
		this.inputs = { ...this.inputs, [name]: value };
		this.#changed();
	}

	appendFixture(fixture: WorkflowFixture): void {
		const key = fixtureKey(fixture);
		this.fixtures = [...this.fixtures.filter((entry) => fixtureKey(entry) !== key), fixture];
		this.presetId = null;
		this.#changed();
	}

	replaceObservationFor(key: string, observation: WorkflowObservation): boolean {
		const index = this.fixtures.findIndex((fixture) => fixtureKey(fixture) === key);
		if (index < 0) return false;
		const next = [...this.fixtures];
		next[index] = { ...next[index], observation };
		this.fixtures = next;
		this.presetId = null;
		this.#changed();
		return true;
	}

	removeFixtureFor(key: string): void {
		const next = this.fixtures.filter((fixture) => fixtureKey(fixture) !== key);
		if (next.length === this.fixtures.length) return;
		this.fixtures = next;
		this.presetId = null;
		this.#changed();
	}

	clear(): void {
		this.presetId = null;
		this.fixtures = [];
		this.#changed();
	}

	inputsFor(schema: WorkflowSchema | null): WorkflowInputsResult {
		const value: Record<string, JsonValue> = {};
		const names = schema ? Object.keys(schema) : Object.keys(this.inputs);
		for (const name of names) {
			const converted = convertFieldValue(schema?.[name], this.inputs[name] ?? '');
			if (!converted.ok) return { ok: false, field: name };
			value[name] = converted.value;
		}
		return { ok: true, value };
	}

	snapshot(): WorkflowScenarioSnapshot {
		return { presetId: this.presetId, inputs: this.inputs, fixtures: this.fixtures };
	}

	#changed(): void {
		this.revision += 1;
		this.onChange();
	}
}
