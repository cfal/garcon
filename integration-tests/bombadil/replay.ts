import { lstat, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright';
import { campaignCases, EXECUTION_BACKENDS, type ReplayBackend } from './campaign-catalog.js';
import { BOMBADIL_VERSION } from './run.js';
import { readTrace } from './trace.js';

type ReplayOutcome = 'reproduced' | 'diverged' | 'incompatible' | 'expired' | 'runner-only';
type Category = 'violation' | 'unfinished' | 'assertion';
type Json = Record<string, unknown>;

const EXIT_CODES: Record<ReplayOutcome, number> = { reproduced: 1, diverged: 2, incompatible: 3, expired: 4, 'runner-only': 5 };
const REPLAY_CAMPAIGNS = ['navigation', 'submission', 'queue', 'active'];
const DEFAULT_REPO = 'cfal/garcon';
const WORKFLOW_NAME = 'Bombadil Exploration';
const MAX_JSON_BYTES = 2 * 1024 * 1024;
const MAX_TRACE_BYTES = 64 * 1024 * 1024;
const ROOT = resolve(import.meta.dir, '../..');

class ReplayFailure extends Error {
  constructor(readonly outcome: ReplayOutcome, message: string) { super(message); }
}

interface Options { runId: string; backend: ReplayBackend; campaign: string; instrument: boolean; repo: string }
interface LocalInfo { commit: string; bombadil: string; chrome: string; webHash: string | null }

function parseArgs(argv: readonly string[]): Options {
  const values: Record<string, string> = {};
  let instrument = false;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg === '--') continue;
    if (arg === '--instrument') { instrument = true; continue; }
    if (['--run', '--backend', '--campaign', '--repo'].includes(arg)) {
      const next = argv[i + 1];
      if (next === undefined || next.startsWith('--')) throw new Error(`Missing value for ${arg}`);
      values[arg.slice(2)] = next;
      i++;
      continue;
    }
    throw new Error(`Unknown argument: ${arg}`);
  }
  const runId = values.run ?? '', backend = values.backend ?? '', campaign = values.campaign ?? '', repo = values.repo ?? DEFAULT_REPO;
  if (!/^[1-9][0-9]{0,17}$/.test(runId)) throw new Error('--run must be a positive numeric run id');
  if (!(EXECUTION_BACKENDS as readonly string[]).includes(backend)) throw new Error(`Invalid --backend: ${backend}`);
  if (!REPLAY_CAMPAIGNS.includes(campaign)) throw new Error(`--campaign must be one of ${REPLAY_CAMPAIGNS.join(', ')}`);
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) throw new Error('--repo must be owner/name');
  return { runId, backend: backend as ReplayBackend, campaign, instrument, repo };
}

async function runCommand(args: string[], cwd: string, env: Record<string, string | undefined>, timeoutMs: number) {
  const child = Bun.spawn(args, { cwd, env, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe' });
  let output = '';
  let timedOut = false;
  const pump = async (stream: ReadableStream<Uint8Array>) => {
    const decoder = new TextDecoder();
    for await (const chunk of stream) output = (output + decoder.decode(chunk, { stream: true })).slice(-64_000);
  };
  const timer = setTimeout(() => { timedOut = true; child.kill('SIGKILL'); }, timeoutMs);
  try {
    const [code] = await Promise.all([child.exited, pump(child.stdout), pump(child.stderr)]);
    return { code, output, timedOut };
  } finally {
    clearTimeout(timer);
  }
}

async function readRegularFile(path: string, maxBytes: number): Promise<Uint8Array> {
  const stat = await lstat(path).catch(() => null);
  if (!stat || !stat.isFile() || stat.isSymbolicLink() || stat.size === 0 || stat.size > maxBytes) {
    throw new ReplayFailure('incompatible', `missing, non-regular or oversized file: ${path}`);
  }
  const bytes = new Uint8Array(await readFile(path));
  if (bytes.byteLength > maxBytes) throw new ReplayFailure('incompatible', `oversized file: ${path}`);
  return bytes;
}

async function readJsonFile(path: string): Promise<Json> {
  const bytes = await readRegularFile(path, MAX_JSON_BYTES);
  let value: unknown;
  try { value = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)); } catch {
    throw new ReplayFailure('incompatible', `malformed JSON in ${path}`);
  }
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new ReplayFailure('incompatible', `expected JSON object in ${path}`);
  return value as Json;
}

function categoryOf(manifest: Json): Category | null {
  const summary = manifest.summary as { violations?: unknown } | undefined;
  if (manifest.canceled === true) return null;
  if (manifest.exitCode === 2 || (typeof summary?.violations === 'number' && summary.violations > 0)) return 'violation';
  if (typeof manifest.failure === 'string' && manifest.failure.includes('required workflow')) return 'unfinished';
  if (manifest.failure == null && manifest.exitCode === 0) return 'assertion';
  return null;
}

function violatedNamesOf(manifest: Json): string[] {
  const names = (manifest.summary as { violatedNames?: unknown } | undefined)?.violatedNames;
  return Array.isArray(names) ? names.filter((name): name is string => typeof name === 'string') : [];
}

async function realDirectories(path: string): Promise<string[]> {
  const entries = await readdir(path, { withFileTypes: true }).catch(() => []);
  return entries.filter(entry => entry.isDirectory() && !entry.isSymbolicLink()).map(entry => entry.name).slice(0, 100);
}

async function findSelectedRun(dir: string, options: Options) {
  const base = join(dir, options.backend);
  const names = (await realDirectories(base)).filter(name => name.startsWith(`${options.campaign}-`)).sort();
  const matches: Array<{ runDir: string; manifest: Json; fixture: Json }> = [];
  for (const name of names) {
    const runDir = join(base, name);
    try {
      const manifest = await readJsonFile(join(runDir, 'run.json'));
      const fixture = await readJsonFile(join(runDir, 'fixture.json'));
      if (manifest.instrument === options.instrument && fixture.backend === options.backend && fixture.campaign === options.campaign) {
        matches.push({ runDir, manifest, fixture });
      }
    } catch (error) {
      if (names.length === 1) throw error;
    }
  }
  if (!matches.length) throw new ReplayFailure('incompatible', `no failed ${options.campaign} campaign recorded for ${options.backend}`);
  return { ...matches[0]!, count: matches.length };
}

async function localInfo(): Promise<LocalInfo> {
  const git = await runCommand(['git', 'rev-parse', 'HEAD'], ROOT, process.env, 10_000);
  const chrome = await runCommand([chromium.executablePath(), '--version'], ROOT, process.env, 10_000);
  let webHash: string | null = null;
  try {
    const marker = JSON.parse(await readFile(join(ROOT, 'web/build/.garcon-build-input-hash'), 'utf8')) as { hash?: unknown };
    if (typeof marker.hash === 'string') webHash = marker.hash;
  } catch { webHash = null; }
  return { commit: git.output.trim(), bombadil: BOMBADIL_VERSION, chrome: chrome.output.trim(), webHash };
}

const escapeRegExp = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

function formatReport(lines: string[], reason: string, outcome: ReplayOutcome) {
  return { outcome, exitCode: EXIT_CODES[outcome], reason, report: [...lines, `Reason: ${reason}`, `Outcome: ${outcome}`].join('\n') };
}

async function replayFailure(options: Options) {
  const lines: string[] = [`Run: ${options.runId} (${options.repo})`, `Requested: backend=${options.backend}, campaign=${options.campaign}, instrument=${options.instrument}`];
  try {
    const view = await runCommand(['gh', 'run', 'view', options.runId, '--repo', options.repo, '--json', 'workflowName,headSha'], ROOT, process.env, 20_000);
    if (view.code !== 0) throw new ReplayFailure('expired', `run metadata unavailable: ${view.output.split('\n')[0]}`);
    const viewJson = JSON.parse(view.output) as Json;
    if (viewJson.workflowName !== WORKFLOW_NAME) throw new ReplayFailure('incompatible', `wrong workflow: ${String(viewJson.workflowName)}`);
    const tmp = await mkdtemp(join(tmpdir(), 'bombadil-replay-'));
    try {
      const downloadDir = join(tmp, 'download');
      await mkdir(downloadDir, { recursive: true, mode: 0o700 });
      const dl = await runCommand(['gh', 'run', 'download', options.runId, '--repo', options.repo, '--name', 'bombadil', '--dir', downloadDir], ROOT, process.env, 120_000);
      if (dl.code !== 0) throw new ReplayFailure('expired', `GitHub artifact unavailable: ${dl.output.split('\n')[0]}`);

      const { runDir, manifest, fixture, count } = await findSelectedRun(downloadDir, options);
      const summaryOk = !!manifest.summary && typeof manifest.summary === 'object';
      const exitOk = manifest.exitCode === null || typeof manifest.exitCode === 'number';
      if (typeof manifest.garconRevision !== 'string' || typeof manifest.bombadilVersion !== 'string'
        || typeof manifest.chromeVersion !== 'string' || typeof manifest.instrument !== 'boolean'
        || !Array.isArray(manifest.viewport) || manifest.viewport.length !== 2 || !exitOk || !summaryOk) {
        throw new ReplayFailure('incompatible', 'run.json is missing required fields');
      }
      const recipe = (fixture.recipe ?? {}) as Json, webBuild = (fixture.webBuild ?? {}) as Json;
      if (typeof recipe.turnsPerChat !== 'number' || typeof webBuild.hash !== 'string') throw new ReplayFailure('incompatible', 'fixture.json is missing required fields');
      lines.push(
        `Recorded failures: ${count}, replaying the one at ${manifest.viewport.join('x')}`,
        `Original commit: ${manifest.garconRevision} (run headSha ${String(viewJson.headSha)})`,
        `Versions: Bombadil ${manifest.bombadilVersion}, Chrome ${manifest.chromeVersion}`,
        `Fixture: backend=${String(fixture.backend)}, campaign=${String(fixture.campaign)}, turnsPerChat=${recipe.turnsPerChat}, webBuildHash=${webBuild.hash}`,
      );
      if (manifest.garconRevision !== viewJson.headSha) throw new ReplayFailure('incompatible', 'recorded commit differs from run headSha');

      const traceDir = join(tmp, 'input', 'trace');
      await mkdir(traceDir, { recursive: true, mode: 0o700 });
      const traceBytes = await readRegularFile(join(runDir, 'trace', 'trace.jsonl'), MAX_TRACE_BYTES);
      await writeFile(join(traceDir, 'trace.jsonl'), traceBytes, { flag: 'wx', mode: 0o600 });
      let originalTrace;
      try { originalTrace = await readTrace(join(traceDir, 'trace.jsonl')); } catch (error) {
        throw new ReplayFailure('incompatible', `malformed trace: ${error instanceof Error ? error.message.split('\n')[0] : String(error)}`);
      }
      if (originalTrace.actions === 0) throw new ReplayFailure('incompatible', 'trace has no actions to replay');

      const local = await localInfo();
      lines.push(`Local checkout: commit=${local.commit}, Bombadil=${local.bombadil}, Chrome=${local.chrome}, webBuildHash=${local.webHash ?? 'missing'}`);
      if (manifest.garconRevision !== local.commit) throw new ReplayFailure('incompatible', `recorded commit differs from local checkout commit ${local.commit}`);
      if (manifest.bombadilVersion !== local.bombadil) throw new ReplayFailure('incompatible', `Bombadil version differs from local ${local.bombadil}`);
      if (manifest.chromeVersion !== local.chrome) throw new ReplayFailure('incompatible', `Chrome version differs from local ${local.chrome}`);
      if (webBuild.hash !== local.webHash) throw new ReplayFailure('incompatible', 'web build differs from local build hash');

      const originalFailure = typeof manifest.failure === 'string' ? manifest.failure : 'campaign assertion failed after exploration';
      lines.push(`Original failure: ${originalFailure.split('\n')[0]}`);
      const originalCategory = categoryOf(manifest);
      if (!originalCategory) throw new ReplayFailure('runner-only', 'recorded failure is not a property violation, unfinished workflow or campaign assertion');
      lines.push(`Failure category: ${originalCategory}`);

      const viewport = manifest.viewport as number[];
      const testCase = campaignCases.find(entry => entry.campaign === options.campaign && entry.instrument === options.instrument
        && entry.viewport.width === viewport[0] && entry.viewport.height === viewport[1]);
      if (!testCase) throw new ReplayFailure('incompatible', 'no campaign test case matches recorded campaign/instrument/viewport');

      const artifactsDir = join(tmp, 'replay-artifacts');
      const env: Record<string, string | undefined> = {
        ...process.env, GARCON_TEST_EXECUTION_BACKEND: options.backend, BOMBADIL_REPRODUCE: traceDir, BOMBADIL_ARTIFACT_DIR: artifactsDir,
      };
      delete env.BOMBADIL_SUMMARY_FILE;
      const replay = await runCommand(
        ['bun', 'test', '--max-concurrency=1', '--timeout=180000', 'tests/bombadil/campaigns.test.ts', '-t', `^${escapeRegExp(testCase.title)}$`],
        join(ROOT, 'integration-tests'), env, testCase.timeoutMs + 30_000,
      );
      if (replay.code === 0) throw new ReplayFailure('diverged', replay.timedOut ? 'replay timed out; failure is NOT fixed' : 'replay passed on a fresh fixture; failure did not reproduce and is NOT fixed');

      let replayManifest: Json | null = null;
      for (const name of (await realDirectories(artifactsDir)).filter(entry => entry.startsWith(`${options.campaign}-`))) {
        try {
          const candidate = await readJsonFile(join(artifactsDir, name, 'run.json'));
          if (candidate.instrument === options.instrument) { replayManifest = candidate; break; }
        } catch { continue; }
      }
      const replayCategory = replayManifest ? categoryOf(replayManifest) : null;
      if (!replayCategory || replayCategory !== originalCategory) {
        throw new ReplayFailure('diverged', `replay did not fail in the same category (original ${originalCategory}, replay ${replayCategory ?? 'none'}); failure is NOT fixed`);
      }
      if (originalCategory === 'violation') {
        const names = replayManifest ? violatedNamesOf(replayManifest) : [];
        if (!originalTrace.violatedNames.some(name => names.includes(name))) {
          throw new ReplayFailure('diverged', `violated properties differ (original ${originalTrace.violatedNames.join(',')}, replay ${names.join(',')}); failure is NOT fixed`);
        }
      }
      return formatReport(lines, `replay failed in the same ${originalCategory} category on a fresh fixture; failure still reproduces and is NOT fixed`, 'reproduced');
    } finally {
      await rm(tmp, { recursive: true, force: true });
    }
  } catch (error) {
    const outcome = error instanceof ReplayFailure ? error.outcome : 'incompatible';
    const message = error instanceof Error ? error.message.split('\n')[0]! : String(error);
    return formatReport(lines, message, outcome);
  }
}

if (import.meta.main) {
  let result: ReturnType<typeof formatReport>;
  try { result = await replayFailure(parseArgs(Bun.argv.slice(2))); } catch (error) {
    result = formatReport([], error instanceof Error ? error.message : String(error), 'incompatible');
  }
  console.log(result.report);
  process.exit(result.exitCode);
}
