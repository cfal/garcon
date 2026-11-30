import { copyFile, mkdir, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, join, relative, resolve } from 'node:path';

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

export async function retainSuiteEvidence(
  report: string, lane: string, file: string, sides: Record<'left' | 'right', { xml: string; stderr?: string }>,
): Promise<string> {
  const root = dirname(report);
  const raw = join(root, 'raw', basename(report, '.md'), lane, file);
  await mkdir(raw, { recursive: true });
  for (const [side, { xml, stderr }] of Object.entries(sides)) {
    const target = join(raw, `${side}.xml`);
    await copyFile(xml, target).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'ENOENT') throw error;
      return rm(target, { force: true }); // An incomplete run may not have produced JUnit.
    });
    const log = join(raw, `${side}.log`);
    if (stderr !== undefined) await writeFile(log, stderr);
    else await rm(log, { force: true });
  }
  return relative(root, raw);
}
