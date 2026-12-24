import type {
	WorkflowFixture,
	WorkflowObservation,
	WorkflowObservationKind,
	WorkflowProgram,
	WorkflowRunDefaults,
} from '$shared/workflow-types';
import { convertFields, type WorkflowFieldsResult } from '../fields/workflow-field-values.js';
import { workflowPreset, type WorkflowPresetId } from './workflow-presets.js';

export interface WorkflowScenarioSnapshot {
	readonly presetId: WorkflowPresetId | null;
	readonly inputs: Readonly<Record<string, string>>;
	readonly fixtures: readonly WorkflowFixture[];
}

const OBSERVATION_KEYS = new Set([
	'agent',
	'agentStarted',
	'receipt',
	'turn',
	'refused',
	'shell',
	'decision',
	'signal',
	'close',
	'timerFired',
	'workspace',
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

export function observationKind(observation: WorkflowObservation): WorkflowObservationKind {
	if ('timerFired' in observation) return 'timer-fired';
	if ('agentStarted' in observation) return 'agent-started';
	return Object.keys(observation)[0] as WorkflowObservationKind;
}

export class WorkflowScenarioState {
	presetId = $state<WorkflowPresetId | null>(null);
	inputs = $state.raw<Readonly<Record<string, string>>>({});
	fixtures = $state.raw<readonly WorkflowFixture[]>([]);
	revision = $state(0);
	inputRevision = $state(0);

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
		this.inputRevision += 1;
		this.fixtures = [...preset.fixtures];
		this.#changed();
	}

	setInput(name: string, value: string): void {
		if (this.inputs[name] === value) return;
		this.inputs = { ...this.inputs, [name]: value };
		this.inputRevision += 1;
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
		this.inputRevision += 1;
		this.presetId = null;
		this.fixtures = [];
		this.#changed();
	}

	inputValues(program: WorkflowProgram | undefined, defaults?: WorkflowRunDefaults): Record<string, string> {
		const raw = { ...this.inputs };
		if (!program) return raw;
		for (const [name, type] of Object.entries(program.inputs)) {
			if (Object.hasOwn(raw, name)) continue;
			const saved = defaults?.inputDefaults?.[name];
			if (saved !== undefined) raw[name] = type === 'text' || type === 'number' || type === 'boolean' ? String(saved) : JSON.stringify(saved);
			else if (type === 'project' || typeof type === 'object') raw[name] = JSON.stringify({ kind: 'project', executorId: 'local', projectPath: '/mock' });
			else if (type === 'model') raw[name] = JSON.stringify({ kind: 'model', executorId: 'local', agentId: 'mock', model: 'mock', apiProviderId: null, modelEndpointId: null, thinkingMode: null });
		}
		return raw;
	}

	inputsFor(program: WorkflowProgram | undefined, defaults?: WorkflowRunDefaults): WorkflowFieldsResult {
		return convertFields(program?.inputs ?? null, this.inputValues(program, defaults));
	}

	snapshot(): WorkflowScenarioSnapshot {
		return { presetId: this.presetId, inputs: this.inputs, fixtures: this.fixtures };
	}

	#changed(): void {
		this.revision += 1;
		this.onChange();
	}
}
