import { closeSync, fstatSync, mkdirSync, mkdtempSync, openSync, readSync, renameSync, rmSync } from 'node:fs';
import { join, resolve } from 'node:path';

const stopTimeout = 8_000;
const pullTimeout = 10_000;
const cleanupTimeout = 2_000;

function command(args, timeout) {
  const result = Bun.spawnSync(args, { timeout, killSignal: 'SIGKILL', stderr: 'inherit' });
  if (result.exitCode !== 0) throw new Error(`${args[0]} exited with ${result.signalCode ?? result.exitCode}`);
}

function validateMp4(file) {
  const fd = openSync(file, 'r');
  try {
    const length = fstatSync(fd).size;
    const header = Buffer.alloc(16);
    let movie = false;
    let media = false;
    for (let offset = 0; offset < length;) {
      if (readSync(fd, header, 0, 8, offset) !== 8) throw new Error('Truncated MP4 header');
      const type = header.toString('latin1', 4, 8);
      let size = header.readUInt32BE(0);
      let headerSize = 8;
      if (size === 1) {
        if (readSync(fd, header, 8, 8, offset + 8) !== 8) throw new Error('Truncated MP4 size');
        size = Number(header.readBigUInt64BE(8));
        headerSize = 16;
      } else if (size === 0) {
        size = length - offset;
      }
      if (size < headerSize || size > length - offset) throw new Error('Invalid MP4 box size');
      if (type === 'moov') movie = true;
      if (type === 'mdat' && size > headerSize) media = true;
      offset += size;
    }
    if (!movie || !media) throw new Error('Incomplete MP4 recording');
  } finally {
    closeSync(fd);
  }
}

function start(platform, device, file) {
  const options = { stdout: 'ignore', stderr: 'inherit' };
  if (platform === 'linux') {
    return Bun.spawn(['ffmpeg', '-hide_banner', '-loglevel', 'error', '-f', 'x11grab', '-framerate', '12',
      '-i', process.env.DISPLAY, '-t', '600', '-an', '-c:v', 'libx264', '-threads', '2', '-preset', 'ultrafast',
      '-pix_fmt', 'yuv420p', '-movflags', '+faststart', file], { ...options, stdin: 'pipe' });
  }
  if (platform === 'android') {
    const capture = String.raw`screenrecord --time-limit 180 ${file} &
      recorder=$!
      read -r stop
      if tr '\000' '\n' 2>/dev/null < "/proc/$recorder/cmdline" | grep -Fxq ${file}; then
        kill -INT "$recorder"
      fi
      wait "$recorder"`;
    return Bun.spawn(['adb', 'shell', '-T', capture], { ...options, stdin: 'pipe' });
  }
  return Bun.spawn(['xcrun', 'simctl', 'io', device, 'recordVideo', '--codec=h264', file], options);
}

async function finish(child, platform) {
  const timer = setTimeout(() => child.kill('SIGKILL'), stopTimeout);
  let interrupted = false;
  try {
    if (child.exitCode === null && !child.signalCode) {
      if (child.stdin) {
        child.stdin.write('q\n');
        await child.stdin.end();
      } else {
        interrupted = true;
        child.kill('SIGINT');
      }
    }
    const status = await child.exited;
    if (interrupted && (child.signalCode === 'SIGINT' || status === 130)) return;
    if (status !== 0) throw new Error(`${platform} recorder exited with ${child.signalCode ?? status}`);
  } finally {
    if (child.exitCode === null && !child.signalCode) child.kill('SIGKILL');
    await child.exited;
    clearTimeout(timer);
  }
}

export async function recordSmoke(platform, exercise, device) {
  const directory = process.env.GARCON_NATIVE_RECORD_DIR;
  if (!directory) return exercise();
  const report = error => console.warn(`Native recording (${platform}): ${error.message}`);
  let temporary;
  let child;
  const remote = platform === 'android' ? `/sdcard/garcon-${crypto.randomUUID()}.mp4` : undefined;
  function cleanUp() {
    if (temporary) {
      try { rmSync(temporary, { recursive: true, force: true }); } catch (error) { report(error); }
    }
    if (remote && child) {
      try { command(['adb', 'shell', 'rm', '-f', remote], cleanupTimeout); } catch (error) { report(error); }
    }
  }

  try {
    mkdirSync(directory, { recursive: true });
    temporary = mkdtempSync(resolve(directory, '.capture-'));
    child = start(platform, device, remote ?? join(temporary, 'clip.mp4'));
  } catch (error) {
    report(error);
    cleanUp();
    return exercise();
  }

  try {
    return await exercise();
  } finally {
    try {
      const file = join(temporary, 'clip.mp4');
      await finish(child, platform);
      if (remote) command(['adb', 'pull', remote, file], pullTimeout);
      validateMp4(file);
      renameSync(file, resolve(directory, `${platform}.mp4`));
    } catch (error) {
      report(error);
    } finally {
      cleanUp();
    }
  }
}
