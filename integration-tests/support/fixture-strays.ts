import { readdirSync, readFileSync } from 'node:fs';
import { appendFile, mkdir } from 'node:fs/promises';
import { basename, join } from 'node:path';

export interface FixtureStray {
  pid: number;
  startTimeTicks: number;
  executable: string;
  marker: string;
}

export type StrayOutcome = { kind: 'killed' } | { kind: 'unsignalled'; error: string };

export interface ReapedStray extends FixtureStray {
  outcome: StrayOutcome;
}

export interface StrayProcessTable {
  find(markers: readonly string[]): FixtureStray[];
  startTimeTicks(pid: number): number | null;
  carriesMarker(pid: number, marker: string): boolean;
  kill(pid: number): void;
}

export type StraySide = 'controller' | 'worker' | 'shared';

export interface StrayAttribution {
  controllerMarker: string;
  workerMarker: string;
  local: boolean;
  controllerRust: boolean;
  workerRust: boolean;
  controllerCrashTicks: number | null;
  workerCrashTicks: number | null;
}

export interface ClassifiedStray extends ReapedStray {
  side: StraySide;
  rust: boolean;
  beforeCrash: boolean;
}

export const SUITE_STRAY_LOG = 'GARCON_TEST_SUITE_STRAY_LOG';

const USER_HZ = 100;
const REAP_GRACE_MS = 2_000;
const REAP_POLL_MS = 50;

export function configDirMarker(configDir: string): string {
  return `GARCON_CONFIG_DIR=${configDir}`;
}

export function linuxUptimeTicks(): number | null {
  try {
    const seconds = Number(readFileSync('/proc/uptime', 'utf8').split(/\s+/)[0]);
    return Number.isFinite(seconds) ? Math.ceil(seconds * USER_HZ) + 1 : null;
  } catch {
    return null;
  }
}

function processStartTicks(pid: number): { zombie: boolean; startTimeTicks: number } | null {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const fields = stat.slice(stat.lastIndexOf(') ') + 2).trim().split(/\s+/);
    const startTimeTicks = Number(fields[19]);
    if (!Number.isInteger(startTimeTicks)) return null;
    return { zombie: fields[0] === 'Z', startTimeTicks };
  } catch {
    return null;
  }
}

function carriesMarker(pid: number, marker: string): boolean {
  try {
    return readFileSync(`/proc/${pid}/environ`, 'utf8').split('\0').includes(marker);
  } catch {
    return false;
  }
}

function executableName(pid: number): string {
  try {
    const name = basename(readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0')[0] ?? '');
    if (name) return name;
  } catch {
  }
  try {
    return readFileSync(`/proc/${pid}/comm`, 'utf8').trim();
  } catch {
    return '';
  }
}

export function findFixtureStrays(markers: readonly string[]): FixtureStray[] {
  if (process.platform !== 'linux' || markers.length === 0) return [];
  const strays: FixtureStray[] = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    if (pid === process.pid) continue;
    let environment: string[];
    try {
      environment = readFileSync(`/proc/${pid}/environ`, 'utf8').split('\0');
    } catch {
      continue;
    }
    const marker = markers.find((candidate) => environment.includes(candidate));
    if (marker === undefined) continue;
    const stat = processStartTicks(pid);
    if (!stat || stat.zombie) continue;
    strays.push({ pid, startTimeTicks: stat.startTimeTicks, executable: executableName(pid), marker });
  }
  return strays;
}

const linuxProcessTable: StrayProcessTable = {
  find: findFixtureStrays,
  startTimeTicks: (pid) => processStartTicks(pid)?.startTimeTicks ?? null,
  carriesMarker,
  kill: (pid) => process.kill(pid, 'SIGKILL'),
};

export async function reapFixtureStrays(
  markers: readonly string[],
  graceMs = REAP_GRACE_MS,
  processes: StrayProcessTable = linuxProcessTable,
): Promise<ReapedStray[]> {
  let strays = processes.find(markers);
  const deadline = Date.now() + graceMs;
  while (strays.length > 0 && Date.now() < deadline) {
    await Bun.sleep(REAP_POLL_MS);
    strays = processes.find(markers);
  }
  const reaped: ReapedStray[] = [];
  for (const stray of strays) {
    if (processes.startTimeTicks(stray.pid) !== stray.startTimeTicks) continue;
    if (!processes.carriesMarker(stray.pid, stray.marker)) continue;
    try {
      processes.kill(stray.pid);
      reaped.push({ ...stray, outcome: { kind: 'killed' } });
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === 'ESRCH') continue;
      reaped.push({ ...stray, outcome: { kind: 'unsignalled', error: code ?? 'unknown' } });
    }
  }
  return reaped;
}

export function classifyStrays(
  strays: readonly ReapedStray[],
  attribution: StrayAttribution,
): ClassifiedStray[] {
  const shared = attribution.controllerMarker === attribution.workerMarker;
  return strays.map((stray) => {
    const side: StraySide = shared
      ? attribution.local ? 'controller' : 'shared'
      : stray.marker === attribution.controllerMarker ? 'controller' : 'worker';
    const rust = side === 'controller'
      ? attribution.controllerRust
      : side === 'worker'
        ? attribution.workerRust
        : attribution.controllerRust && attribution.workerRust;
    const crashes = side === 'controller'
      ? [attribution.controllerCrashTicks]
      : side === 'worker'
        ? [attribution.workerCrashTicks]
        : [attribution.controllerCrashTicks, attribution.workerCrashTicks];
    const boundary = Math.max(...crashes.map((ticks) => ticks ?? -1));
    const beforeCrash = boundary >= 0 && stray.startTimeTicks <= boundary;
    return { ...stray, side, rust, beforeCrash };
  });
}

export function failingStrays(
  strays: readonly ClassifiedStray[],
  environment: NodeJS.ProcessEnv = process.env,
): ClassifiedStray[] {
  return environment.GARCON_TEST_FAIL_ON_STRAYS === '0'
    ? []
    : strays.filter(({ rust, beforeCrash }) => rust && !beforeCrash);
}

function encodeControl(text: string): string {
  return Array.from(text, (character) => {
    const code = character.charCodeAt(0);
    if (character === '\\') return '\\\\';
    if (code < 0x20 || code === 0x7f) return `\\x${code.toString(16).padStart(2, '0')}`;
    return character;
  }).join('');
}

function outcomeFields(outcome: StrayOutcome): string {
  return outcome.kind === 'killed' ? 'outcome=killed' : `outcome=unsignalled error=${outcome.error}`;
}

export function strayLine(stray: ClassifiedStray): string {
  const crash = stray.beforeCrash ? ' before-crash' : '';
  const stack = stray.rust ? 'rust' : 'original';
  const executable = encodeControl(stray.executable);
  return `pid=${stray.pid} side=${stray.side} stack=${stack}${crash} ${outcomeFields(stray.outcome)} executable=${executable}`;
}

export interface StraySinks {
  strayLog?: string;
  traceDir?: string;
}

export function suiteStraySinks(environment: NodeJS.ProcessEnv = process.env): StraySinks {
  return { strayLog: environment[SUITE_STRAY_LOG], traceDir: environment.GARCON_TEST_TRACE_DIR };
}

export async function recordStrays(lines: readonly string[], sinks: StraySinks): Promise<void> {
  const { strayLog, traceDir } = sinks;
  if (lines.length === 0) return;
  const text = `${lines.join('\n')}\n`;
  if (strayLog) await appendFile(strayLog, text);
  if (!traceDir) return;
  const directory = join(traceDir, 'diagnostics');
  await mkdir(directory, { recursive: true });
  await appendFile(join(directory, 'strays.log'), text);
}
