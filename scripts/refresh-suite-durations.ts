const shardJob = /^(?:Server protocol integration \/ .* \/ server-\d+-of-\d+|Chromium E2E \/ \d+ of \d+)$/;
const shortestSeconds = 10;

export function suiteDurations(log: string): Record<string, number> {
  const durations: Record<string, number> = {};
  let file: string | undefined;
  let started = 0;
  for (const line of log.split('\n')) {
    const [, time, message] = /^(\S+Z) (.*?)\r?$/.exec(line) ?? [];
    const suite = /^##\[group\](tests\/\S+\.test\.ts):$/.exec(message ?? '')?.[1];
    if (suite) {
      file = suite;
      started = Date.parse(time!);
    } else if (file && message === '##[endgroup]') {
      durations[file] = Math.round((Date.parse(time!) - started) / 1000);
      file = undefined;
    }
  }
  return durations;
}

if (import.meta.main) {
  const run = process.argv[2];
  if (!run) throw new Error('Usage: bun scripts/refresh-suite-durations.ts RUN_ID');
  const jobs = await Bun.$`gh api --paginate repos/{owner}/{repo}/actions/runs/${run}/jobs --jq '.jobs[] | select(.conclusion == "success") | [.id, .name] | @tsv'`.text();
  const logs = await Promise.all(jobs.trim().split('\n').map(line => line.split('\t'))
    .filter(([, name]) => shardJob.test(name!))
    .map(([id]) => Bun.$`gh api --allow-escape-sequences repos/{owner}/{repo}/actions/jobs/${id}/logs`.text()));
  const longest: Record<string, number> = {};
  for (const [file, seconds] of logs.flatMap(log => Object.entries(suiteDurations(log)))) {
    if (seconds >= shortestSeconds) longest[file] = Math.max(seconds, longest[file] ?? 0);
  }
  const sorted = Object.fromEntries(Object.entries(longest).sort(([left], [right]) => left < right ? -1 : 1));
  await Bun.write(new URL('./suite-durations.json', import.meta.url), JSON.stringify(sorted, null, 2) + '\n');
  console.log(`${Object.keys(sorted).length} suites from ${logs.length} jobs`);
}
