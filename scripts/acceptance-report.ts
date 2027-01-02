import { join } from 'node:path';
import { scenarios, type ScenarioSelection } from '../integration-tests/acceptance/catalog.js';

export function renderAcceptanceReport(
  { scenarios: selected, gaps }: ScenarioSelection,
  results: Record<string, string>,
  clips: readonly (string | undefined)[],
  source: { head: string; run: string },
): string {
  const passed = selected.every(({ id }) => results[id] === 'passed');
  const lines = [`## UI acceptance ${passed ? 'passed' : 'failed'}`, '', `Commit \`${source.head}\` · [Run](${source.run})`];
  for (const [index, { id, reason }] of selected.entries()) {
    const { title, expectation } = scenarios.find(entry => entry.id === id)!;
    const clip = clips[index] ? `[Watch clip](${clips[index]})` : 'No clip';
    lines.push('', `### ${title} · ${results[id] ?? 'did not run'} · ${clip}`, '', expectation, '',
      `Selected for: ${reason}`, '', `Reproduce: \`bun run acceptance --record --scenario ${id}\``);
  }
  for (const gap of gaps) lines.push('', gap);
  return lines.join('\n') + '\n';
}

if (import.meta.main) {
  const { SELECTION, STEPS, PR_HEAD_SHA, GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID } = process.env;
  const steps: Record<string, { outputs: Record<string, string> }> = JSON.parse(STEPS!);
  const selection: ScenarioSelection = JSON.parse(SELECTION!);
  const results = Bun.file(join(import.meta.dir, '../integration-tests/artifacts/acceptance/results.json'));
  console.log(renderAcceptanceReport(
    selection,
    await results.exists() ? await results.json() : {},
    selection.scenarios.map((_, index) => steps[`clip${index + 1}`]?.outputs['artifact-url']),
    { head: PR_HEAD_SHA!, run: `${GITHUB_SERVER_URL}/${GITHUB_REPOSITORY}/actions/runs/${GITHUB_RUN_ID}` },
  ));
}
