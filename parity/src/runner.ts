import { captureStep, IncompleteWebSocketCapture, type Capture, type ReloadCaptureEvidence } from './capture.js';
import { startServer, type ServerBuild } from './environment.js';
import { InvalidHttpFraming } from './http-framing.js';
import { diskNormalizer, normalizeCapture, volatileValues, type Normalization } from './normalize.js';
import {
  dayPlaceholders, resolvePlaceholders, responseIdentifiers, stepTexts, type Placeholders,
} from './placeholders.js';
import { DISK_SNAPSHOT, type Scenario } from './scenario.js';
import { diskSnapshot } from './snapshot.js';
import { expandTraps } from './traps.js';
import { isObject, type Json } from './wildcard.js';

export interface CaseRun {
  name: string;
  capture: Json;
  unresolvedPlaceholder?: string;
}

function fixedValues(scenario: Scenario): Normalization['fixed'] {
  const texts = [
    ...Object.entries(scenario.server?.files ?? {}).flatMap(([path, contents]) => [path, contents]),
    ...expandTraps(scenario).flatMap(stepTexts),
  ];
  const fixed = new Set<string | number>(texts.flatMap(volatileValues));
  const addNumbers = (value: Json): void => {
    if (typeof value === 'number') fixed.add(value);
    else if (Array.isArray(value)) value.forEach(addNumbers);
    else if (isObject(value)) Object.values(value).forEach(addNumbers);
  };
  for (const text of texts) {
    for (const part of new Set([text, ...text.split('\n')])) {
      try { addNumbers(JSON.parse(part) as Json); } catch { }
    }
  }
  return [...fixed];
}

export async function runScenario(repoRoot: string, build: ServerBuild, scenario: Scenario,
  witnessReload?: (step: string, evidence: ReloadCaptureEvidence) => Promise<void>): Promise<CaseRun[]> {
  let server = await startServer(repoRoot, build, scenario.server);
  try {
    const runs: CaseRun[] = [];
    const captures = new Map<string, Capture>();
    const carried = new Map<string, string>();
    const identifiers = new Map<string, string>();
    const now = new Date();
    const days = dayPlaceholders(scenario.steps, now);
    const stoppedDisk = async (): Promise<Json> => {
      if (!(await server.shutdown())) throw new Error('the server did not stop within 10 s of SIGTERM');
      const named = [...carried, ...[...identifiers].filter(([value]) => !carried.has(value))];
      const normalize = diskNormalizer(server, { carried: named, days, fixed: fixedValues(scenario), clock: now });
      return diskSnapshot(server.dirs, normalize);
    };
    for (const step of expandTraps(scenario)) {
      if (step.restart) {
        const capture = await stoppedDisk();
        server = await server.restart();
        runs.push({ name: step.name, capture });
        continue;
      }
      let placeholders: Placeholders;
      try {
        placeholders = resolvePlaceholders(server, step, captures, now);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        runs.push({ name: step.name, capture: null, unresolvedPlaceholder: message });
        continue;
      }
      for (const [value, placeholder] of placeholders.carried) carried.set(value, placeholder);
      let capture: Json;
      let reloadEvidence: ReloadCaptureEvidence | undefined;
      try {
        const raw = await captureStep(server, step, placeholders, witnessReload ? evidence => {
          reloadEvidence = evidence;
        } : undefined);
        captures.set(step.name, raw);
        if ('body' in raw && raw.body.kind === 'json') {
          for (const [value, placeholder] of responseIdentifiers(step.name, raw.body.value)) {
            if (step.http?.path === '/api/v1/workflows/runs' && step.http.method === 'POST'
              && placeholder === `{{${step.name}.body.run.runId}}` && /^\d{16}$/.test(value) && !carried.has(value)) {
              carried.set(value, placeholder);
            }
            identifiers.set(value, identifiers.get(value) ?? placeholder);
          }
        }
        capture = normalizeCapture(raw, server, { carried: [...carried], days });
      } catch (error) {
        if (error instanceof InvalidHttpFraming || error instanceof IncompleteWebSocketCapture) {
          throw new Error(`${step.name}: ${error.message}`, { cause: error });
        }
        capture = { error: error instanceof Error ? error.message : String(error) };
      } finally {
        if (witnessReload && reloadEvidence) await witnessReload(step.name, reloadEvidence);
      }
      runs.push({ name: step.name, capture });
    }
    await Bun.sleep(build.settleMs ?? 0);
    const snapshot = await stoppedDisk();
    runs.push({ name: DISK_SNAPSHOT, capture: snapshot });
    return runs;
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new Error(`${build.label}: scenario ${scenario.name} failed: ${reason}\n${server.logs().slice(-4000)}`, { cause: error });
  } finally {
    await server.stop();
  }
}
