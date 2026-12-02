import { readdirSync, readFileSync } from 'node:fs';
import { appendFile, mkdir } from 'node:fs/promises';
import { join } from 'node:path';

/** A process that still carries a fixture's configuration root after the fixture stopped. */
export interface FixtureStray {
  pid: number;
  startTimeTicks: number;
  command: string;
  /** The configuration-root marker the process carries. */
  marker: string;
}

export type StraySide = 'controller' | 'worker' | 'shared';

/** Which side exported each marker, which sides run Rust, and the latest crash. */
export interface StrayAttribution {
  controllerMarker: string;
  workerMarker: string;
  inProcess: boolean;
  controllerRust: boolean;
  workerRust: boolean;
  crashBoundaryTicks: number | null;
}

export interface ClassifiedStray extends FixtureStray {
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

/** The current time in the same units as a process start time. */
export function linuxUptimeTicks(): number | null {
  try {
    const seconds = Number(readFileSync('/proc/uptime', 'utf8').split(/\s+/)[0]);
    return Number.isFinite(seconds) ? Math.floor(seconds * USER_HZ) : null;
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
    let command = '';
    try {
      command = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').join(' ').trim();
    } catch {
      // Keeps the PID when the command line is no longer readable.
    }
    strays.push({ pid, startTimeTicks: stat.startTimeTicks, command, marker });
  }
  return strays;
}

/**
 * Waits briefly for marked processes to exit on their own, then SIGKILLs the
 * ones that remain and returns them. A PID whose start time changed belongs to
 * a new process and is left alone.
 */
export async function reapFixtureStrays(
  markers: readonly string[],
  graceMs = REAP_GRACE_MS,
): Promise<FixtureStray[]> {
  let strays = findFixtureStrays(markers);
  const deadline = Date.now() + graceMs;
  while (strays.length > 0 && Date.now() < deadline) {
    await Bun.sleep(REAP_POLL_MS);
    strays = findFixtureStrays(markers);
  }
  for (const stray of strays) {
    if (processStartTicks(stray.pid)?.startTimeTicks !== stray.startTimeTicks) continue;
    try {
      process.kill(stray.pid, 'SIGKILL');
    } catch {
      // Exited between the check and the signal.
    }
  }
  return strays;
}

/**
 * Attributes each stray to the side whose marker it carries. A shared marker,
 * an in-process runtime or a shared configuration root, is Rust only when
 * every side that exports it runs Rust. A stray that started no later than
 * the latest crash may belong to the crashed generation.
 */
export function classifyStrays(
  strays: readonly FixtureStray[],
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
    const beforeCrash = attribution.crashBoundaryTicks !== null
      && stray.startTimeTicks <= attribution.crashBoundaryTicks;
    return { ...stray, side, rust, beforeCrash };
  });
}

/**
 * The strays that fail a test when failing is enabled: those on a Rust side
 * that cannot belong to a crashed generation.
 */
export function failingStrays(
  strays: readonly ClassifiedStray[],
  failOnStrays: boolean,
): ClassifiedStray[] {
  return failOnStrays ? strays.filter(({ rust, beforeCrash }) => rust && !beforeCrash) : [];
}

export function strayLine(stray: ClassifiedStray): string {
  const crash = stray.beforeCrash ? ' before-crash' : '';
  return `pid=${stray.pid} side=${stray.side} stack=${stray.rust ? 'rust' : 'original'}${crash} command=${stray.command}`;
}

/**
 * Appends stray lines to the suites runner's stray log, which it keeps with a
 * suite's evidence, and under the suite's trace directory, which it copies
 * when it keeps raw captures; trace reading ignores that file.
 */
export async function recordStrays(
  lines: readonly string[],
  traceDir = process.env.GARCON_TEST_TRACE_DIR,
  strayLog = process.env[SUITE_STRAY_LOG],
): Promise<void> {
  if (lines.length === 0) return;
  const text = `${lines.join('\n')}\n`;
  if (strayLog) await appendFile(strayLog, text);
  if (!traceDir) return;
  const directory = join(traceDir, 'diagnostics');
  await mkdir(directory, { recursive: true });
  await appendFile(join(directory, 'strays.log'), text);
}
