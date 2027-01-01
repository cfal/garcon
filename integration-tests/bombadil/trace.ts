import { createReadStream } from 'node:fs';
import { createInterface } from 'node:readline';

export interface TraceSummary {
  states: number;
  actions: number;
  actionsByKind: Record<string, number>;
  distinctTransitions: number | null;
  violations: number;
  violatedNames: string[];
  maxCaptureGapMs: number;
  observations: Record<string, unknown>[];
}

const MAX_TRACKED_TRANSITIONS = 50_000;

export function actionKind(action: unknown): string {
  if (typeof action === 'string') return action.slice(0, 60) || 'other';
  if (action && typeof action === 'object') {
    const keys = Object.keys(action);
    if (keys.length === 1) {
      const key = keys[0]!;
      if (key === 'Custom') {
        const custom = (action as { Custom?: unknown }).Custom;
        if (custom && typeof custom === 'object' && typeof (custom as { name?: unknown }).name === 'string') {
          return `custom:${(custom as { name: string }).name}`.slice(0, 80);
        }
      }
      return key.slice(0, 60);
    }
  }
  return 'other';
}

export async function readTrace(path: string): Promise<TraceSummary> {
  const summary: TraceSummary = {
    states: 0, actions: 0, actionsByKind: {}, distinctTransitions: 0,
    violations: 0, violatedNames: [], maxCaptureGapMs: 0, observations: [],
  };
  const violated = new Set<string>();
  const transitions = new Set<string>();
  let previous = 0;
  let previousHash: number | string | null = null;
  let previousStage: number | null = null;
  let previousChat: string | null = null;
  let canKeyTransitions = false;
  let entries = 0;
  const lines = createInterface({ input: createReadStream(path), crlfDelay: Infinity });
  try {
    for await (const line of lines) {
      const entry = JSON.parse(line);
      if (!Number.isFinite(entry.timestamp) || !Array.isArray(entry.snapshots)
        || !Array.isArray(entry.violations) || typeof entry.state?.url !== 'string' || !('action' in entry)
        || (entry.action !== null && typeof entry.action !== 'string' && typeof entry.action !== 'object')) {
        throw new Error('Invalid Bombadil 0.7.10 trace entry');
      }
      summary.states++;
      if (entry.action !== null) {
        summary.actions++;
        const kind = actionKind(entry.action);
        summary.actionsByKind[kind] = (summary.actionsByKind[kind] ?? 0) + 1;
      }
      for (const violation of entry.violations) {
        if (typeof violation?.name === 'string' && violated.size < 64) violated.add(violation.name);
      }
      let currentStage: number | null = null;
      let currentChat: string | null = null;
      for (const snapshot of entry.snapshots) {
        if (snapshot.value?.kind === 'garcon-bombadil-v1') {
          summary.observations.push(snapshot.value);
          if (summary.observations.length > 10_000) throw new Error('Bombadil observation budget exceeded');
          if (currentStage === null) {
            currentStage = typeof snapshot.value.stage === 'number' ? snapshot.value.stage : null;
            currentChat = typeof snapshot.value.chatId === 'string' ? snapshot.value.chatId : null;
          }
        }
      }
      const currentHash = entry.state.hash_current ?? null;
      if (entries > 0 && transitions.size < MAX_TRACKED_TRANSITIONS) {
        if (currentHash !== null && previousHash !== null) {
          transitions.add(`${previousHash}:${actionKind(entry.action)}:${currentHash}`);
          canKeyTransitions = true;
        } else if (currentStage !== null && currentChat !== null && previousStage !== null && previousChat !== null) {
          transitions.add(`${previousStage}:${previousChat}:${actionKind(entry.action)}:${currentStage}:${currentChat}`);
          canKeyTransitions = true;
        }
      }
      entries++;
      previousHash = currentHash;
      previousStage = currentStage;
      previousChat = currentChat;
      summary.violations += entry.violations.length;
      if (previous) summary.maxCaptureGapMs = Math.max(summary.maxCaptureGapMs, (entry.timestamp - previous) / 1_000);
      previous = entry.timestamp;
    }
  } finally { lines.close(); }
  if (!summary.states) throw new Error('Empty Bombadil trace');
  summary.distinctTransitions = canKeyTransitions ? transitions.size : null;
  summary.violatedNames = [...violated].sort();
  return summary;
}

export async function readActionKinds(path: string): Promise<string[]> {
  const kinds: string[] = [];
  const lines = createInterface({ input: createReadStream(path), crlfDelay: Infinity });
  try {
    for await (const line of lines) {
      const entry = JSON.parse(line);
      if (entry?.action !== null && entry?.action !== undefined) {
        kinds.push(actionKind(entry.action));
        if (kinds.length > 200_000) throw new Error('Bombadil action sequence budget exceeded');
      }
    }
  } finally { lines.close(); }
  return kinds;
}

export function requireCoverage(summary: TraceSummary): void {
  if (summary.violations) throw new Error(`Bombadil recorded ${summary.violations} violations`);
  if (summary.states < 3 || summary.actions < 2
    || summary.observations.at(-1)?.complete !== true) {
    throw new Error('Bombadil did not complete the required workflow');
  }
}
