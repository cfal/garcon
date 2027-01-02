import { join } from 'node:path';
import { parseArgs } from 'node:util';
import type { ScenarioSelection } from '../integration-tests/acceptance/catalog.js';
import type { AcceptanceReport } from '../integration-tests/acceptance/report.js';

interface Artifact {
  name: string;
  id: number;
  expired: boolean;
}

interface Revision {
  head: string;
  tested: string;
  server: string;
  repository: string;
  run: string;
  attempt: string;
}

function plain(value: string): string {
  const escaped = value.replace(/[\s\p{Cc}\p{Cf}]+/gu, ' ').trim().slice(0, 500)
    .replace(/^[=\-]|:(?=\/\/)|[.&<>`*_{}\[\]()#+!|@~\\$]/gu, character => `&#${character.charCodeAt(0)};`);
  return `<code>${escaped}</code>`;
}

function summary(values: string[]): string {
  const lines = values.slice(0, 4).map(plain);
  if (values.length > lines.length) lines.push(`and ${values.length - lines.length} more`);
  return lines.join(', ');
}

export function renderAcceptanceReport(
  report: AcceptanceReport, plan: ScenarioSelection, artifacts: Artifact[], revision: Revision,
): string {
  const { head, tested, server, repository, run, attempt } = revision;
  if (![head, tested].every(sha => /^[0-9a-f]{40}$/i.test(sha))
    || !/^https:\/\/[\w.-]+(?::\d+)?$/.test(server) || !/^[\w.-]+\/[\w.-]+$/.test(repository)
    || !/^\d+$/.test(run) || !/^[1-9]\d*$/.test(attempt)) throw new Error('Invalid GitHub run identity');
  const url = `${server}/${repository}/actions/runs/${run}`;
  const lines = ['## UI acceptance', '', `Head \`${head}\` · Tested \`${tested}\` · [Run ${run}](${url})`];
  const bundleName = `acceptance-${head}-${attempt}`;
  const missing = plan.scenarios.filter(item => !report.scenarios.some(result => result.id === item.id));
  for (const { id, reasons } of missing) {
    lines.push('', `### ${plain(id)} · No result · Clip missing`, '', `**Selected for**  ${summary(reasons)}`);
  }
  const results = [...report.scenarios].sort((a, b) => Number(b.result === 'failed') - Number(a.result === 'failed'));
  for (const { id, title, expectation, viewport, backend, result, error, clip } of results) {
    if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(id)) throw new Error('Invalid scenario id');
    const index = plan.scenarios.findIndex(scenario => scenario.id === id);
    const reasons = plan.scenarios[index]?.reasons ?? [];
    const bundled = index >= 6;
    const name = bundled ? bundleName : `acceptance-${id}-${head.slice(0, 7)}-${attempt}.webm`;
    const artifact = artifacts.find(item => item.name === name && Number.isSafeInteger(item.id) && item.id > 0);
    const evidence = clip !== id + '.webm' || !artifact
      ? 'Clip missing' : artifact.expired ? 'Clip expired' : `[${bundled ? 'Download bundle' : 'Watch clip'}](${url}/artifacts/${artifact.id})`;
    lines.push('', `### ${plain(title)} · ${plain(result)} · ${evidence}`, '',
      `${plain(viewport.width + ' × ' + viewport.height)} · ${plain(backend)}`, '');
    if (result === 'failed') lines.push(`**Last error**  ${plain(error || 'See the test log')}`, '');
    lines.push(`**Expected**  ${plain(expectation)}`, '',
      `**Selected for**  ${summary(reasons) || 'Baseline coverage'}`, '',
      `\`bun run acceptance --scenario ${id} --record\``);
  }
  if (plan.gaps.length) lines.push('', '### Coverage gaps', '', summary(plan.gaps));
  return lines.join('\n');
}

export async function listArtifacts(
  request: () => { exitCode: number | null; stdout: Buffer }, pauses = [5_000, 15_000],
): Promise<Artifact[]> {
  for (const pause of [0, ...pauses]) {
    await Bun.sleep(pause);
    const reply = request();
    if (reply.exitCode !== 0) continue;
    const pages: { artifacts: Artifact[] }[] = JSON.parse(reply.stdout.toString());
    return pages.flatMap(page => page.artifacts);
  }
  throw new Error('Could not list acceptance artifacts');
}

if (import.meta.main) {
  const { values } = parseArgs({ options: { plan: { type: 'string' } } });
  if (!values.plan) throw new Error('Usage: bun scripts/acceptance-report.ts --plan FILE');
  const report: AcceptanceReport = await Bun.file(join(import.meta.dir, '../integration-tests/artifacts/acceptance/report.json')).json();
  const { acceptance }: { acceptance: ScenarioSelection } = await Bun.file(values.plan).json();
  const { PR_HEAD_SHA: head, GITHUB_SHA: tested, GITHUB_SERVER_URL: server,
    GITHUB_REPOSITORY: repository, GITHUB_RUN_ID: run, GITHUB_RUN_ATTEMPT: attempt } = process.env;
  if (!head || !tested || !server || !repository || !run || !attempt) throw new Error('Missing GitHub run identity');
  const artifacts = await listArtifacts(() => Bun.spawnSync(['gh', 'api', '--paginate', '--slurp',
    `repos/${repository}/actions/runs/${run}/artifacts?per_page=100`]));
  console.log(renderAcceptanceReport(report, acceptance, artifacts, { head, tested, server, repository, run, attempt }));
}
