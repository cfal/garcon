import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const tool = `#!/bin/sh
case "$*" in
  *pkill*) [ "$MODE" = stuck ] && exit 1; touch stopped; exit ;;
  pull*) cp device.mp4 "$3"; exit ;;
  *screenrecord*) file=device.mp4 ;;
  *) for file; do :; done ;;
esac
touch started
[ "$MODE" = early ] && { echo partial > "$file"; exit 1; }
[ "$MODE" = refusing ] && exit 1
[ "$MODE" = limit ] && { echo "moov of $*" > "$file"; exit; }
trap 'touch stopped' INT
while [ ! -e stopped ]; do sleep 0.02; done
[ "$MODE" = unfinished ] && echo frames > "$file" || echo "moov of $*" > "$file"
`;
const smoke = `
import { existsSync } from 'node:fs';
import { recordSmoke } from '${join(import.meta.dir, '../scripts/smoke-recording.js')}';
await using _ = recordSmoke(process.env.PLATFORM, 'device-id');
while (process.env.MODE !== 'missing' && !existsSync('started')) await Bun.sleep(10);
await Bun.sleep(['early', 'limit', 'refusing'].includes(process.env.MODE) ? 100 : 0);
if (process.env.MODE === 'failing') throw new Error('smoke failed');
`;

function record(platform, mode) {
  const cwd = mkdtempSync(join(tmpdir(), 'smoke-recording-'));
  try {
    for (const name of mode === 'missing' ? [] : ['ffmpeg', 'adb', 'xcrun']) writeFileSync(join(cwd, name), tool, { mode: 0o755 });
    mkdirSync(join(cwd, 'clips'));
    writeFileSync(join(cwd, `clips/native-${platform}-2.mp4`), 'moov of an earlier run');
    const { exitCode, stderr } = Bun.spawnSync([process.execPath, '-e', smoke], {
      cwd, stderr: 'pipe', timeout: 5_000,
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
  for (const mode of ['passing', 'failing', 'limit']) {
    const { exitCode, clips } = record(platform, mode);
    expect(exitCode).toBe(mode === 'failing' ? 1 : 0);
    expect(clips).toEqual([[`native-${platform}-2.mp4`, expect.stringContaining(source)]]);
  }
});

test.skipIf(process.platform === 'win32').each([
  ['early', 'linux'], ['missing', 'linux'], ['refusing', 'linux'], ['unfinished', 'linux'], ['stuck', 'android'],
])('a recorder that is %s does not fail or delay the smoke test and leaves no file', (mode, platform) => {
  const { exitCode, stderr, clips } = record(platform, mode);
  expect(exitCode, stderr).toBe(0);
  expect(stderr).toContain(`No ${platform} recording`);
  expect(clips).toEqual([]);
});
