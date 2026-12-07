import { execFileSync } from 'node:child_process';
import { posix, resolve } from 'node:path';
import { layoutPaths, layoutRoot } from '../../../scripts/layout-paths.ts';
import { CASES_FILE, MANIFEST_FILE } from './cases.js';
import { replayUnit } from './replay.js';

const crateLayouts = layoutPaths('rust');

function recordingIdentity(path: string): string | undefined {
  const root = layoutRoot(path);
  if (!root || !crateLayouts.includes(root)) return;
  const identity = path.slice(root.length + 1);
  if (/^[^/]+\/tests\/cases\//.test(identity)
    && [CASES_FILE, MANIFEST_FILE].includes(posix.basename(identity))) return identity;
}

function recordingFiles(repoRoot: string, revision: string): Map<string, string> {
  const paths = execFileSync('git', ['ls-tree', '-r', '-z', '--name-only', '--end-of-options', revision, '--', ...crateLayouts], {
    cwd: repoRoot, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
  });
  const recordings = new Map<string, string>();
  for (const path of paths.split('\0')) {
    const identity = recordingIdentity(path);
    if (!identity) continue;
    if (recordings.has(identity)) throw new Error(`Duplicate recorded corpus file in ${revision}: ${identity}`);
    recordings.set(identity, path);
  }
  return recordings;
}

function relocatedDirectories(repoRoot: string, base: string, baselineDirs: Set<string>, currentDirs: Set<string>): Set<string> {
  const relocated = new Set<string>();
  if (![...baselineDirs].some(dir => !currentDirs.has(dir))
    || ![...currentDirs].some(dir => !baselineDirs.has(dir))) return relocated;

  const renames = execFileSync('git', [
    'diff', '--no-ext-diff', '--find-renames', '--diff-filter=R', '--name-status', '-z',
    '--end-of-options', base, 'HEAD', '--', ...crateLayouts,
  ], { cwd: repoRoot, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 }).split('\0');
  const caseSources = new Map<string, string | null>();
  const manifestTargets = new Map<string, string>();
  for (let i = 0; i + 2 < renames.length; i += 3) {
    if (!renames[i]!.startsWith('R')) continue;
    const before = recordingIdentity(renames[i + 1]!);
    const after = recordingIdentity(renames[i + 2]!);
    if (!before || !after || posix.basename(before) !== posix.basename(after)) continue;
    const oldDir = posix.dirname(before);
    const newDir = posix.dirname(after);
    if (currentDirs.has(oldDir) || baselineDirs.has(newDir)) continue;
    if (posix.basename(before) === CASES_FILE) {
      caseSources.set(newDir, caseSources.has(newDir) ? null : oldDir);
    } else {
      manifestTargets.set(oldDir, newDir);
    }
  }
  // A rewritten manifest need not meet Git's rename threshold.
  for (const [newDir, oldDir] of caseSources) {
    if (oldDir && (manifestTargets.get(oldDir) ?? newDir) === newDir) relocated.add(oldDir);
  }
  return relocated;
}

export async function replayAllUnits(repoRoot: string, base: string): Promise<{ summary: string; failures: string[] }> {
  const baseline = recordingFiles(repoRoot, base);
  if (!baseline.size) throw new Error(`No recorded unit corpora in ${base}.`);
  const current = recordingFiles(repoRoot, 'HEAD');
  const baselineDirs = new Set([...baseline.keys()].map(path => posix.dirname(path)));
  const currentDirs = new Set([...current.keys()].map(path => posix.dirname(path)));
  const relocated = relocatedDirectories(repoRoot, base, baselineDirs, currentDirs);
  const directories = [...new Set([...baselineDirs, ...currentDirs])].filter(dir => !relocated.has(dir)).sort();
  const failures: string[] = [];
  let matchedCorpora = 0;
  let cases = 0;
  let matchedCases = 0;
  for (const identity of directories) {
    const files = [CASES_FILE, MANIFEST_FILE];
    const path = (name: string) => `${identity}/${name}`;
    const found = files.map(name => current.get(path(name))).find(Boolean)
      ?? files.map(name => baseline.get(path(name))).find(Boolean);
    const directory = posix.dirname(found!);
    const missing = files.filter(name => !current.has(path(name)));
    if (missing.length) {
      failures.push(`${directory}: missing from HEAD: ${missing.join(', ')}`);
      continue;
    }
    try {
      const result = await replayUnit(repoRoot, resolve(repoRoot, directory));
      if (result.missingGolden || !result.cases.length) {
        failures.push(`${directory}: no cases replayed`);
        continue;
      }
      const mismatches = result.cases.filter(entry => entry.difference !== null);
      cases += result.cases.length;
      matchedCases += result.cases.length - mismatches.length;
      const first = mismatches[0];
      if (first) {
        const { path, kind, expected, actual } = first.difference!;
        failures.push(`${directory}: ${mismatches.length} mismatches; first: ${first.name} at ${path} (${kind}): expected ${expected}, got ${actual}`);
      } else {
        matchedCorpora++;
      }
    } catch (error) {
      failures.push(`${directory}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
  return {
    summary: `Original unit replay: ${matchedCorpora}/${directories.length} corpora, ${matchedCases}/${cases} cases matched`,
    failures,
  };
}
