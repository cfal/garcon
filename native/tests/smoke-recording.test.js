import { expect, test } from 'bun:test';
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const tool = `#!/bin/sh
case "$*" in
  *pkill*) touch stopped; exit ;;
  pull*) cp device.mp4 "$3"; exit ;;
  *screenrecord*) file=device.mp4 ;;
  *) for file; do :; done ;;
esac
touch started
[ "$MODE" = early ] && { echo partial > "$file"; exit 1; }
trap 'touch stopped' INT
while [ ! -e stopped ]; do sleep 0.02; done
[ "$MODE" = unfinished ] && echo frames > "$file" || echo "moov of $*" > "$file"
`;
const smoke = `
import { existsSync } from 'node:fs';
import { recordSmoke } from '${join(import.meta.dir, '../scripts/smoke-recording.js')}';
await using _ = recordSmoke(process.env.PLATFORM, 'device-id');
while (process.env.MODE !== 'missing' && !existsSync('started')) await Bun.sleep(10);
await Bun.sleep(process.env.MODE === 'early' ? 100 : 0);
if (process.env.MODE === 'failing') throw new Error('smoke failed');
`;

function record(platform, mode) {
  const cwd = mkdtempSync(join(tmpdir(), 'smoke-recording-'));
  try {
    for (const name of mode === 'missing' ? [] : ['ffmpeg', 'adb', 'xcrun']) writeFileSync(join(cwd, name), tool, { mode: 0o755 });
    const { exitCode, stderr } = Bun.spawnSync([process.execPath, '-e', smoke], {
      cwd, stderr: 'pipe', timeout: 10_000,
      env: {
        PATH: mode === 'missing' ? cwd : `${cwd}:${process.env.PATH}`, PLATFORM: platform, MODE: mode, DISPLAY: ':1',
        GARCON_NATIVE_RECORD_DIR: join(cwd, 'clips'), GITHUB_RUN_ATTEMPT: '2',
      },
    });
    return {
      exitCode, stderr: stderr.toString(),
      clips: readdirSync(join(cwd, 'clips')).map(file => [file, readFileSync(join(cwd, 'clips', file), 'utf8')]),
    };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

test.skipIf(process.platform === 'win32').each([
  ['linux', 'x11grab'], ['android', 'screenrecord'], ['iphone', 'device-id recordVideo'],
])('a %s smoke test keeps its recording, also when it fails', (platform, source) => {
  for (const mode of ['passing', 'failing']) {
    const { exitCode, clips } = record(platform, mode);
    expect(exitCode).toBe(mode === 'passing' ? 0 : 1);
    expect(clips).toEqual([[`native-${platform}-2.mp4`, expect.stringContaining(source)]]);
  }
});

test.skipIf(process.platform === 'win32').each(['early', 'missing', 'unfinished'])('a recording that is %s neither fails the smoke test nor leaves a file', mode => {
  const { exitCode, stderr, clips } = record('linux', mode);
  expect(exitCode, stderr).toBe(0);
  expect(stderr).toContain('No linux recording');
  expect(clips).toEqual([]);
});
