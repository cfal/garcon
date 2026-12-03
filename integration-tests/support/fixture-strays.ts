import { readdirSync, readFileSync } from 'node:fs';
import { appendFile, mkdir } from 'node:fs/promises';
import { basename, join } from 'node:path';

/** A process that still carries a fixture's configuration root after the fixture stopped. */
export interface FixtureStray {
  pid: number;
  startTimeTicks: number;
  /** The executable's file name; arguments are never recorded. */
  executable: string;
  /** The configuration-root marker the process carries. */
  marker: string;
}

/** SIGKILL was delivered, or a process that still matched refused it with this error code. */
export type StrayOutcome = { kind: 'killed' } | { kind: 'unsignalled'; error: string };

/** A stray that reaping signalled, or tried to signal after confirming it is the same process. */
export interface ReapedStray extends FixtureStray {
  outcome: StrayOutcome;
}

/** The process operations reaping uses; tests substitute a double. */
export interface StrayProcessTable {
  find(markers: readonly string[]): FixtureStray[];
  /** The PID's current start time, or null when no such process exists. */
  startTimeTicks(pid: number): number | null;
  carriesMarker(pid: number, marker: string): boolean;
  /** Sends SIGKILL, throwing the platform error when it is refused. */
  kill(pid: number): void;
}

export type StraySide = 'controller' | 'worker' | 'shared';

/** Which side exported each marker, which sides run Rust, and the latest crash. */
export interface StrayAttribution {
  controllerMarker: string;
  workerMarker: string;
  inProcess: boolean;
  controllerRust: boolean;
  workerRust: boolean;
  /** When each side last crashed, or null when it only ever stopped gracefully. */
  controllerCrashTicks: number | null;
  workerCrashTicks: number | null;
}

export interface ClassifiedStray extends ReapedStray {
  side: StraySide;
  rust: boolean;
  beforeCrash: boolean;
}

/** The file a suites runner names for a suite's stray lines; set only by the runner. */
export const SUITE_STRAY_LOG = 'GARCON_TEST_SUITE_STRAY_LOG';

// Linux reports process start times in USER_HZ, which is 100 on every supported architecture.
const USER_HZ = 100;
const REAP_GRACE_MS = 2_000;
const REAP_POLL_MS = 50;

/** The environment entry Garcon exports to its children for a configuration root. */
export function configDirMarker(configDir: string): string {
  return `GARCON_CONFIG_DIR=${configDir}`;
}

/**
 * An upper bound, in process start-time ticks, on the start of any process
 * that started before this call. /proc/uptime and /proc/<pid>/stat round the
 * same clock differently, so a process started just before this read can
 * report a start one tick later; the bound rounds up and adds that tick.
 */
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
    // Falls back to the kernel's short name below.
  }
  try {
    return readFileSync(`/proc/${pid}/comm`, 'utf8').trim();
  } catch {
    return '';
  }
}

/** Live processes, other than this one, whose environment carries any of the markers. */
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
      // Exited between the listing and the read, or owned by another user.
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

/**
 * Waits briefly for marked processes to exit on their own, then SIGKILLs the
 * ones that remain and returns those it signalled. Each PID's start time and
 * marker are read again just before its signal, and a mismatch means a new
 * process that is left alone and not reported. A still-matching process that
 * refuses the signal is reported with the refusal. A PID can still be reused
 * between that check and the signal; closing the window needs a process
 * handle, which this cleanup does not use.
 */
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
      // Exited between the check and the signal.
      if (code === 'ESRCH') continue;
      reaped.push({ ...stray, outcome: { kind: 'unsignalled', error: code ?? 'unknown' } });
    }
  }
  return reaped;
}

/**
 * Attributes each stray to the side whose marker it carries. A shared marker,
 * an in-process runtime or a shared configuration root, is Rust only when
 * every side that exports it runs Rust. A stray that started no later than its
 * side's latest crash may belong to the crashed generation; a shared marker
 * takes the later of the two crashes.
 */
export function classifyStrays(
  strays: readonly ReapedStray[],
  attribution: StrayAttribution,
): ClassifiedStray[] {
  const shared = attribution.controllerMarker === attribution.workerMarker;
  return strays.map((stray) => {
    const side: StraySide = shared
      ? attribution.inProcess ? 'controller' : 'shared'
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

/** Fails Rust-side strays that cannot belong to a crashed generation unless explicitly disabled. */
export function failingStrays(
  strays: readonly ClassifiedStray[],
  environment: NodeJS.ProcessEnv = process.env,
): ClassifiedStray[] {
  return environment.GARCON_TEST_FAIL_ON_STRAYS === '0'
    ? []
    : strays.filter(({ rust, beforeCrash }) => rust && !beforeCrash);
}

// Keeps one record per line whatever the executable name contains.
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

/** Where stray lines go; an empty or absent sink is disabled. */
export interface StraySinks {
  /** The suites runner's stray log, kept with a suite's evidence. */
  strayLog?: string;
  /** The suite trace directory, copied when the runner keeps raw captures. */
  traceDir?: string;
}

/** The sinks the suites runner names for this test process. */
export function suiteStraySinks(environment: NodeJS.ProcessEnv = process.env): StraySinks {
  return { strayLog: environment[SUITE_STRAY_LOG], traceDir: environment.GARCON_TEST_TRACE_DIR };
}

/** Appends stray lines to each enabled sink; trace reading ignores the trace file. */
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
