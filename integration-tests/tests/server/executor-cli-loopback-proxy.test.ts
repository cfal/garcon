import { expect, test } from 'bun:test';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { proxyEnvironment, startRecordingProxy } from '../../support/recording-proxy.js';

for (const executionBackend of remoteBackendsForTrace()) {
  test(`CLI reaches the executor's loopback gateway directly despite proxy variables (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-loopback-proxy-${executionBackend}`, async fixture => {
      const proxy = startRecordingProxy();
      try {
        const result = await runCli(fixture, ['list', 'agents', '--json'], 'executor', proxyEnvironment(proxy.url));
        expect({ ...result, proxied: proxy.connections() }, result.stderr)
          .toMatchObject({ exitCode: 0, stderr: '', proxied: 0 });
        expect(JSON.parse(result.stdout)).toBeTruthy();
      } finally {
        proxy.stop();
      }
    }, { executionBackend });
  }, 60_000);
}
