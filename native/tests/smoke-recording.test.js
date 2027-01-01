import { expect, test } from 'bun:test';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const recorder = resolve(import.meta.dir, '../scripts/smoke-recording.js');
const fixture = `
import { once } from 'node:events';
import { appendFileSync } from 'node:fs';
import { recordSmoke } from '${recorder}';
const { MODE, PLATFORM } = process.env;
const ready = once(process, 'SIGUSR1');
const interrupt = once(process, 'SIGINT');
const listeners = process.listenerCount('SIGTERM');
const result = await recordSmoke(PLATFORM, async () => {
  if (!['disabled', 'missing'].includes(MODE)) await ready;
  appendFileSync('trace', 'exercise\\n');
  if (MODE === 'interrupt') {
    process.kill(process.pid, 'SIGINT');
    await interrupt;
    appendFileSync('trace', 'handled\\n');
  }
  if (process.listenerCount('SIGTERM') !== listeners) throw new Error('unexpected signal handler');
  if (MODE === 'failure') throw new Error('original smoke error');
  return 42;
}, 'device-id');
console.log('smoke result', result);
`;

function box(type, payload = '', extended = false) {
  const header = Buffer.alloc(extended ? 16 : 8);
  const size = header.length + payload.length;
  header.writeUInt32BE(extended ? 1 : size);
  header.write(type, 4);
  if (extended) header.writeBigUInt64BE(BigInt(size), 8);
  return Buffer.concat([header, Buffer.from(payload)]);
}

const complete = Buffer.concat([box('ftyp', 'isom'), box('mdat', 'frames', true), box('moov')]);
const toEnd = box('mdat', 'frames');
toEnd.writeUInt32BE(0);
const expired = Buffer.concat([box('moov'), toEnd]);
const invalid = {
  missingMovie: box('mdat', 'moov'),
  emptyMedia: Buffer.concat([box('moov'), box('mdat')]),
  missingMedia: box('moov', 'mdat'),
  truncated: complete.subarray(0, -1),
  truncatedSize: box('mdat', '', true).subarray(0, 10),
  oversized: Buffer.concat([complete, box('free', 'padding').subarray(0, 8)]),
  undersized: Buffer.concat([complete, Buffer.from([0, 0, 0, 4, 0, 0, 0, 0])]),
};

function exercise(platform, mode = 'normal') {
  const cwd = mkdtempSync(join(tmpdir(), 'native-recorder-'));
  const tool = (name, body) => writeFileSync(join(cwd, name), '#!/bin/bash\nset -eu\n' + body, { mode: 0o755 });
  try {
    writeFileSync(join(cwd, 'sample'), invalid[mode] ?? (mode === 'expired' ? expired : complete));
    if (mode !== 'missing') tool('ffmpeg', `
echo "$*" >> trace
for file; do :; done
kill -USR1 "$PPID"
if [[ "$MODE" = crash ]]; then echo broken > "$file"; exit 9; fi
read -r stop
[[ "$stop" = q ]]
echo stop >> trace
/bin/cp sample "$file"
`);
    tool('xcrun', `
echo "$*" >> trace
for file; do :; done
trap 'echo interrupt >> trace; /bin/cp sample "$file"; exit 0' INT
kill -USR1 "$PPID"
while true; do /bin/sleep 0.02; done
`);
    tool('adb', `
echo "$*" >> trace
if [[ "$2" = -T ]]; then
  export OWNER=$PPID
  exec /bin/bash -c "$3"
elif [[ "$1" = pull ]]; then
  /bin/cp remote "$3"
elif [[ "$MODE" = hang ]]; then
  trap '' TERM
  exec /bin/sleep 8
fi
`);
    writeFileSync(join(cwd, 'screenrecord'), `#!${process.execPath}
const finish = () => {
  require('node:fs').appendFileSync('trace', 'stop\\n');
  require('node:fs').copyFileSync('sample', 'remote');
  process.exit(0);
};
if (process.env.MODE === 'expired') {
  require('node:fs').copyFileSync('sample', 'remote');
  process.kill(Number(process.env.OWNER), 'SIGUSR1');
  process.exit(0);
}
process.on('SIGINT', finish);
process.kill(Number(process.env.OWNER), 'SIGUSR1');
setTimeout(() => process.exit(9), 2000);
`, { mode: 0o755 });
    tool('tr', 'exec /usr/bin/tr "$@"');
    tool('grep', 'exec /usr/bin/grep "$@"');
    const child = Bun.spawnSync([process.execPath, '-e', fixture], {
      cwd, timeout: 5000, killSignal: 'SIGKILL',
      env: { ...process.env, PATH: cwd, DISPLAY: ':fixture', PLATFORM: platform, MODE: mode,
        GARCON_NATIVE_RECORD_DIR: mode === 'disabled' ? '' : join(cwd, 'clips') },
    });
    const clip = join(cwd, 'clips', platform + '.mp4');
    return {
      code: child.exitCode, signal: child.signalCode, stdout: child.stdout.toString(), stderr: child.stderr.toString(),
      trace: readFileSync(join(cwd, 'trace'), 'utf8'),
      files: existsSync(join(cwd, 'clips')) ? readdirSync(join(cwd, 'clips')) : [],
      clip: existsSync(clip) ? readFileSync(clip) : null,
    };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

const check = test.skipIf(process.platform === 'win32');

check('no recording directory leaves the smoke alone', () => {
  const result = exercise('linux', 'disabled');
  expect(result.trace).toBe('exercise\n');
  expect(result.stdout).toContain('smoke result 42');
});

check('Linux records the dedicated display until the smoke finishes', () => {
  const result = exercise('linux');
  expect(result.code, result.stderr).toBe(0);
  expect(result.trace).toMatch(/x11grab .* -i :fixture -t 600 .*\nexercise\nstop/);
  expect(result.files).toEqual(['linux.mp4']);
  expect(result.clip).toEqual(complete);
});

for (const mode of ['missing', 'crash', ...Object.keys(invalid)]) {
  check(`recorder failure (${mode}) leaves no clip and preserves the smoke result`, () => {
    const result = exercise('linux', mode);
    expect(result.code, result.stderr).toBe(0);
    expect(result.stdout).toContain('smoke result 42');
    expect(result.stderr).toContain('Native recording');
    expect(result.files).toEqual([]);
  });
}

for (const family of ['iphone', 'ipad']) {
  check(`${family} waits for simctl to finalize a partial clip after failure`, () => {
    const result = exercise(family, 'failure');
    expect(result.code).toBe(1);
    expect(result.stderr).toContain('original smoke error');
    expect(result.trace).toMatch(/simctl io device-id recordVideo .*\nexercise\ninterrupt/);
    expect(result.clip).toEqual(complete);
  });
}

test.skipIf(process.platform !== 'linux')('Android pulls only after screenrecord stops and removes the device copy', () => {
  const result = exercise('android');
  expect(result.code, result.stderr).toBe(0);
  expect(result.trace).toMatch(/screenrecord --time-limit 180 .*kill -INT .*wait .*\nexercise\nstop\npull .*\nshell rm -f/s);
  expect(result.clip).toEqual(complete);
});

test.skipIf(process.platform !== 'linux')('Android keeps a clip when the recorder reaches its own time limit', () => {
  const result = exercise('android', 'expired');
  expect(result.code, result.stderr).toBe(0);
  expect(result.clip).toEqual(expired);
});

check('a smoke handles its own interrupt and completes cleanup', () => {
  const result = exercise('linux', 'interrupt');
  expect(result.code, result.stderr).toBe(0);
  expect(result.trace).toContain('exercise\nhandled\nstop');
  expect(result.clip).toEqual(complete);
});

test.skipIf(process.platform !== 'linux')('stuck device cleanup cannot block the smoke result', () => {
  const result = exercise('android', 'hang');
  expect(result.code, result.stderr).toBe(0);
  expect(result.stderr).toContain('Native recording');
  expect(result.clip).toEqual(complete);
});
