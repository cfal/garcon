import { captureStep, IncompleteWebSocketCapture, type Capture, type HeadLengthEvidence, type ReloadCaptureEvidence } from './capture.js';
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
  headLengthEvidence?: HeadLengthEvidence;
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
export async function runScenario(repoRoot: string, build: ServerBuild, scenario: Scenario,
  witnessHeads?: ReadonlySet<string>, witnessReload?: (step: string, evidence: ReloadCaptureEvidence) => Promise<void>): Promise<CaseRun[]> {
  let server = await startServer(repoRoot, build, scenario.server);
  try {
    const runs: CaseRun[] = [];
    // Each step's capture before normalization, for later response placeholders.
    const captures = new Map<string, Capture>();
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
      let headLengthEvidence: HeadLengthEvidence | undefined;
      let reloadEvidence: ReloadCaptureEvidence | undefined;
      try {
        const raw = await captureStep(server, step, placeholders, {
          ...(witnessHeads?.has(step.name) && { head: evidence => { headLengthEvidence = evidence; } }),
          ...(witnessReload && { reload: evidence => { reloadEvidence = evidence; } }),
        });
        captures.set(step.name, raw);
        if ('body' in raw && raw.body.kind === 'json') {
          for (const [value, placeholder] of responseIdentifiers(step.name, raw.body.value)) {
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
      runs.push({ name: step.name, capture, ...(headLengthEvidence && { headLengthEvidence }) });
    }
    // Deferred writes land on their own before the last stop, so the snapshot
    // shows what the server had written without a shutdown to flush it.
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
