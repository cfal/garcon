import { expect, test } from 'bun:test';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { proxyEnvironment, startRecordingProxy } from '../../support/recording-proxy.js';

test('garcon-cli reaches its loopback controller directly despite proxy variables', async () => {
  await withCliFixture('garcon-cli-loopback-proxy', async fixture => {
    const proxy = startRecordingProxy();
    try {
      const result = await runCli(fixture, ['list', 'agents', '--json'], 'controller', proxyEnvironment(proxy.url));
      expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
      expect(JSON.parse(result.stdout)).toBeTruthy();
      expect(proxy.connections()).toBe(0);
    } finally {
      proxy.stop();
    }
  });
});
