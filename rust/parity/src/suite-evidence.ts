import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';

export async function writeSuiteReport(
  repoRoot: string, report: string, selectors: readonly string[], output?: string, commit?: string,
): Promise<void> {
  if (!commit) {
    if (output) await writeFile(resolve(repoRoot, output), report);
    return;
  }
  const path = evidencePath(repoRoot, commit, output);
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, [
    `# Suite parity at ${commit}`,
    '',
    `Suite selectors: ${JSON.stringify(selectors)}.`,
    '',
    report,
  ].join('\n'));
}

export function evidencePath(repoRoot: string, commit: string, file = 'suite-outcomes.md'): string {
  if (!/^[0-9a-f]{40}$/.test(commit)) throw new Error('--evidence requires a full lowercase Git commit SHA.');
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*\.md$/.test(file)) {
    throw new Error('--report with --evidence requires a Markdown filename, not a path.');
  }
  return join(repoRoot, 'rust/parity/evidence', commit, file);
}
