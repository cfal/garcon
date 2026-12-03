import { execFileSync } from 'node:child_process';
import { posix, resolve } from 'node:path';
import { layoutPaths, layoutRoot } from '../../../scripts/layout-paths.ts';
import { CASES_FILE, MANIFEST_FILE } from './cases.js';
import { replayUnit } from './replay.js';

const crateLayouts = layoutPaths('rust');

function recordingFiles(repoRoot: string, revision: string): Map<string, string> {
  const paths = execFileSync('git', ['ls-tree', '-r', '-z', '--name-only', '--end-of-options', revision, '--', ...crateLayouts], {
    cwd: repoRoot, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
  });
  const recordings = new Map<string, string>();
  for (const path of paths.split('\0')) {
    const root = layoutRoot(path);
    if (!root || !crateLayouts.includes(root)) continue;
    const identity = path.slice(root.length + 1);
    if (!/^[^/]+\/tests\/cases\//.test(identity)
      || ![CASES_FILE, MANIFEST_FILE].includes(posix.basename(path))) continue;
    if (recordings.has(identity)) throw new Error(`Duplicate recorded corpus file in ${revision}: ${identity}`);
    recordings.set(identity, path);
  }
  return recordings;
}

export async function replayAllUnits(repoRoot: string, base: string): Promise<{ summary: string; failures: string[] }> {
  const baseline = recordingFiles(repoRoot, base);
  if (!baseline.size) throw new Error(`No recorded unit corpora in ${base}.`);
  const current = recordingFiles(repoRoot, 'HEAD');
  // A directory deleted by the change still has to appear in the census.
  const directories = [...new Set([...baseline.keys(), ...current.keys()].map(path => posix.dirname(path)))].sort();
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
