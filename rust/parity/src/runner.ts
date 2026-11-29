import { readFile } from 'node:fs/promises';
import { captureStep, isUnported, type Capture } from './capture.js';
import { startServer, type ServerBuild } from './environment.js';
import { diskNormalizer, normalizeCapture, volatileValues, type Normalization } from './normalize.js';
import {
  BlockedPlaceholder, dayPlaceholders, resolvePlaceholders, responseIdentifiers, stepTexts, type Placeholders,
} from './placeholders.js';
import { DISK_SNAPSHOT, type Scenario, type ScenarioStep } from './scenario.js';
import { diskSnapshot } from './snapshot.js';
import { expandTraps } from './traps.js';
import { isObject, type Json } from './wildcard.js';

export type UnavailableCase =
  | { kind: 'unported' }
  | { kind: 'blocked'; supplier: string };

export interface CaseRun {
  name: string;
  capture: Json;
  unavailable?: UnavailableCase;
  afterUnportedWrite?: string;
  unresolvedPlaceholder?: string;
  // Requests the build handed to the original instead of serving natively.
  fallbacks: string[];
}

function isWrite(step: ScenarioStep): boolean {
  return !step.http || !['GET', 'HEAD', 'OPTIONS'].includes(step.http.method.toUpperCase());
}

// Reads the fallback lines appended since `offset`, returning them and the
// new offset, so each step reads only what it added.
async function fallbacksSince(path: string, offset: number): Promise<{ lines: string[]; offset: number }> {
  const bytes = await readFile(path).catch(() => Buffer.alloc(0));
  const added = bytes.subarray(offset).toString('utf8');
  return { lines: added.split('\n').filter(Boolean), offset: bytes.length };
}

// Values the scenario fixed itself, in a seed, a path, or a request body: a
// timestamp, an identifier, or a number. On disk they compare as written,
// although they look like what the clock or the server made.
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
  // A seed can be JSON lines, so each line is tried on its own as well.
  for (const text of texts) {
    for (const part of new Set([text, ...text.split('\n')])) {
      try { addNumbers(JSON.parse(part) as Json); } catch { /* Not JSON. */ }
    }
  }
  return [...fixed];
}

// Starts a fresh server for the scenario and runs its steps and traps in order.
// Steps share the server, so state built by one step is visible to the next,
// and a later step can name a value of an earlier step's response. A restart
// step stops the server and starts it again on the same directories. The last
// case is what the server left in config/ and workspace/ after it stopped.
export async function runScenario(repoRoot: string, build: ServerBuild, scenario: Scenario): Promise<CaseRun[]> {
  let server = await startServer(repoRoot, build, scenario.server);
  try {
    const runs: CaseRun[] = [];
    let firstUnportedWrite: string | undefined;
    const append = (step: ScenarioStep, run: CaseRun) => {
      if (firstUnportedWrite !== undefined) run.afterUnportedWrite = firstUnportedWrite;
      else if (run.unavailable && isWrite(step)) firstUnportedWrite = step.name;
      runs.push(run);
    };
    let offset = (await fallbacksSince(server.fallbackLogPath, 0)).offset;
    // Every request the build handed to the original, which wrote to disk too.
    const fallbacks: string[] = [];
    // Each step's capture before normalization, for later response placeholders.
    const captures = new Map<string, Capture>();
    const unavailable = new Set<string>();
    // Values earlier responses gave to placeholders, which later responses repeat.
    const carried = new Map<string, string>();
    // The identifiers every response made, which the disk must keep consistent.
    const identifiers = new Map<string, string>();
    // One clock for the whole run, so a day does not change between a request and its response.
    const now = new Date();
    const days = dayPlaceholders(scenario.steps, now);
    // A request's own name of a value comes before the name its response gave it.
    const stoppedDisk = async (): Promise<Json> => {
      if (!(await server.shutdown())) throw new Error('the server did not stop within 10 s of SIGTERM');
      const named = [...carried, ...[...identifiers].filter(([value]) => !carried.has(value))];
      const normalize = diskNormalizer(server, { carried: named, days, fixed: fixedValues(scenario), clock: now });
      return diskSnapshot(server.dirs, normalize);
    };
    for (const step of expandTraps(scenario)) {
      if (step.restart) {
        // A stop right after a write leaves deferred saves to the shutdown.
        const capture = await stoppedDisk();
        server = await server.restart();
        append(step, { name: step.name, capture, fallbacks });
        continue;
      }
      let placeholders: Placeholders;
      try {
        placeholders = resolvePlaceholders(server, step, captures, now, unavailable);
      } catch (error) {
        if (error instanceof BlockedPlaceholder) {
          unavailable.add(step.name);
          append(step, { name: step.name, capture: null, fallbacks: [], unavailable: { kind: 'blocked', supplier: error.supplier } });
        } else {
          const message = error instanceof Error ? error.message : String(error);
          append(step, { name: step.name, capture: null, fallbacks: [], unresolvedPlaceholder: message });
        }
        continue;
      }
      for (const [value, placeholder] of placeholders.carried) carried.set(value, placeholder);
      let capture: Json;
      let unported = false;
      try {
        const raw = await captureStep(server, step, placeholders);
        captures.set(step.name, raw);
        if ('body' in raw && raw.body.kind === 'json') {
          for (const [value, placeholder] of responseIdentifiers(step.name, raw.body.value)) {
            identifiers.set(value, identifiers.get(value) ?? placeholder);
          }
        }
        capture = normalizeCapture(raw, server, { carried: [...carried], days });
        unported = isUnported(raw);
      } catch (error) {
        capture = { error: error instanceof Error ? error.message : String(error) };
      }
      const added = await fallbacksSince(server.fallbackLogPath, offset);
      fallbacks.push(...added.lines);
      if (unported) unavailable.add(step.name);
      append(step, { name: step.name, capture, fallbacks: added.lines, ...(unported ? { unavailable: { kind: 'unported' } } : {}) });
      offset = added.offset;
    }
    // Deferred writes land on their own before the last stop, so the snapshot
    // shows what the server had written without a shutdown to flush it.
    await Bun.sleep(build.settleMs ?? 0);
    const snapshot = await stoppedDisk();
    runs.push({
      name: DISK_SNAPSHOT,
      capture: snapshot,
      fallbacks,
      ...(firstUnportedWrite !== undefined ? { afterUnportedWrite: firstUnportedWrite } : {}),
    });
    return runs;
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new Error(`${build.label}: scenario ${scenario.name} failed: ${reason}\n${server.logs().slice(-4000)}`, { cause: error });
  } finally {
    await server.stop();
  }
}
