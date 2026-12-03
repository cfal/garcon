import { appendFile, copyFile, link, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { basename, dirname, join, relative, resolve } from 'node:path';

const flakeIndex = 'flakes.md';
interface FlakeRerun { test: string; cause: string }

interface EvidenceAttempt {
  commit: string;
  baseline: string;
  report: string;
  raw: string;
  rerun?: FlakeRerun;
}

export async function prepareEvidenceAttempt(
  repoRoot: string, commit: string, output?: string, rerun?: FlakeRerun,
): Promise<EvidenceAttempt> {
  const baseline = evidencePath(repoRoot, commit, output);
  const first = await readFile(baseline, 'utf8').catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
  });
  if (first !== undefined && !rerun) {
    throw new Error(`Evidence already exists at ${baseline}; use --rerun-test and --rerun-cause to record a separate attempt.`);
  }
  if (rerun && !first?.startsWith(`# Suite parity at ${commit}\n`)) throw new Error(`No first report at ${baseline}.`);
  let report = baseline;
  if (rerun) {
    const reruns = join(dirname(baseline), 'reruns');
    await mkdir(reruns, { recursive: true });
    report = join(await mkdtemp(join(reruns, `${basename(baseline, '.md')}-`)), basename(baseline));
  }
  const rawRoot = join(dirname(report), 'raw', basename(report, '.md'));
  await mkdir(rawRoot, { recursive: true });
  return { commit, baseline, report, raw: await mkdtemp(join(rawRoot, 'run-')), rerun };
}

export async function writeSuiteReport(
  repoRoot: string, report: string, selectors: readonly string[], output?: string, evidence?: EvidenceAttempt,
): Promise<void> {
  if (!evidence) {
    if (output) await writeFile(resolve(repoRoot, output), report);
    return;
  }
  const { commit, baseline, report: path, raw, rerun } = evidence;
  const staged = join(raw, 'report.pending');
  await writeFile(staged, [
    `# Suite parity at ${commit}`,
    '',
    `Suite selectors: ${JSON.stringify(selectors)}.`,
    '',
    ...(rerun ? [`Flake investigation: ${rerun.test}. Cause: ${rerun.cause}.`,
      `First [report](${relative(dirname(path), baseline)}).`, ''] : []),
    report,
  ].join('\n'));
  try {
    // Publish only a complete report, without replacing an earlier attempt.
    await link(staged, path);
  } finally {
    await rm(staged, { force: true });
  }
  if (rerun) {
    const root = dirname(baseline);
    const index = join(root, flakeIndex);
    await writeFile(index, '# Flake investigations\n\n## Reruns\n\n', { flag: 'wx' }).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'EEXIST') throw error;
    });
    await appendFile(index, `- ${rerun.test} at \`${commit}\`. Cause: ${rerun.cause}. [First report](${basename(baseline)}); [rerun](${relative(root, path)}).\n`);
  }
}

export function evidencePath(repoRoot: string, commit: string, file = 'suite-outcomes.md'): string {
  if (!/^[0-9a-f]{40}$/.test(commit)) throw new Error('--evidence requires a full lowercase Git commit SHA.');
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._-]*\.md$/.test(file) || file === flakeIndex) {
    throw new Error('--report with --evidence requires a Markdown filename, not a path.');
  }
  return join(repoRoot, 'server/parity/evidence', commit, file);
}

export async function retainSuiteEvidence(
  evidence: EvidenceAttempt, lane: string, file: string, sides: Record<'left' | 'right', { xml: string; stderr?: string }>,
): Promise<string> {
  const raw = join(evidence.raw, lane, file);
  await mkdir(raw, { recursive: true });
  for (const [side, { xml, stderr }] of Object.entries(sides)) {
    for (const suffix of ['', '.launches', '.strays']) {
      const target = join(raw, `${side}.xml${suffix}`);
      await copyFile(xml + suffix, target).catch((error: NodeJS.ErrnoException) => {
        if (error.code !== 'ENOENT') throw error;
        return rm(target, { force: true }); // An incomplete or in-process run can have no such artifact.
      });
    }
    const log = join(raw, `${side}.log`);
    if (stderr !== undefined) await writeFile(log, stderr);
    else await rm(log, { force: true });
  }
  return relative(dirname(evidence.report), raw);
}
