import { readdirSync, readFileSync } from 'node:fs';

/** A process that still carries a fixture's configuration root after the fixture stopped. */
export interface FixtureStray {
  pid: number;
  startTimeTicks: number;
  command: string;
}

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
    if (!markers.some((marker) => environment.includes(marker))) continue;
    const stat = processStartTicks(pid);
    if (!stat || stat.zombie) continue;
    let command = '';
    try {
      command = readFileSync(`/proc/${pid}/cmdline`, 'utf8').split('\0').join(' ').trim();
    } catch {
      // Keeps the PID when the command line is no longer readable.
    }
    strays.push({ pid, startTimeTicks: stat.startTimeTicks, command });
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
