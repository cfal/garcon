import { execFileSync } from 'node:child_process';
import { posix, resolve } from 'node:path';
import { CASES_FILE, MANIFEST_FILE } from './cases.js';
import { replayUnit } from './replay.js';

function recordingFiles(repoRoot: string, revision: string): string[] {
  const paths = execFileSync('git', ['ls-tree', '-r', '-z', '--name-only', '--end-of-options', revision, '--', 'server/crates'], {
    cwd: repoRoot, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
  });
  return paths.split('\0').filter(path => /^server\/crates\/[^/]+\/tests\/cases\//.test(path)
    && [CASES_FILE, MANIFEST_FILE].includes(posix.basename(path)));
}

export async function replayAllUnits(repoRoot: string, base: string): Promise<{ summary: string; failures: string[] }> {
  const baseline = recordingFiles(repoRoot, base);
  if (!baseline.length) throw new Error(`No recorded unit corpora in ${base}.`);
  const current = new Set(recordingFiles(repoRoot, 'HEAD'));
  // A directory deleted by the change still has to appear in the census.
  const directories = [...new Set([...baseline, ...current].map(path => posix.dirname(path)))].sort();
  const failures: string[] = [];
  let matchedCorpora = 0;
  let cases = 0;
  let matchedCases = 0;
  for (const directory of directories) {
    const missing = [CASES_FILE, MANIFEST_FILE].filter(name => !current.has(`${directory}/${name}`));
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
