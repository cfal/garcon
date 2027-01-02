import { mkdirSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';

const deviceFile = '/sdcard/garcon-smoke.mp4';

function recorderCommand(platform, file, device) {
  if (platform === 'linux') {
    return ['ffmpeg', '-loglevel', 'error', '-f', 'x11grab', '-framerate', '12', '-i', process.env.DISPLAY,
      '-c:v', 'libx264', '-preset', 'ultrafast', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', file];
  }
  if (platform === 'android') return ['adb', 'shell', 'screenrecord', deviceFile];
  return ['xcrun', 'simctl', 'io', device, 'recordVideo', '--codec=h264', file];
}

function run(...command) {
  const { exitCode } = Bun.spawnSync(command, { timeout: 10_000, stderr: 'inherit' });
  if (exitCode !== 0) throw new Error(`${command.slice(0, 3).join(' ')} exited with ${exitCode}`);
}

async function stop(recorder, platform, file) {
  const timer = setTimeout(() => recorder.kill('SIGKILL'), 8_000);
  try {
    if (platform !== 'android') recorder.kill('SIGINT');
    else if (recorder.exitCode === null) run('adb', 'shell', 'pkill', '-INT', 'screenrecord');
    await recorder.exited;
    if (platform === 'android') run('adb', 'pull', deviceFile, file);
    if (!readFileSync(file).includes('moov')) throw new Error('recording is unfinished');
  } finally {
    clearTimeout(timer);
    recorder.kill('SIGKILL');
  }
}

export function recordSmoke(platform, device) {
  const directory = process.env.GARCON_NATIVE_RECORD_DIR;
  if (!directory) return { async [Symbol.asyncDispose]() {} };
  const file = join(directory, `native-${platform}-${process.env.GITHUB_RUN_ATTEMPT}.mp4`);
  const warn = error => console.warn(`No ${platform} recording: ${error.message}`);
  let recorder;
  try {
    mkdirSync(directory, { recursive: true });
    rmSync(file, { force: true });
    recorder = Bun.spawn(recorderCommand(platform, file, device), { stdin: 'ignore', stdout: 'ignore', stderr: 'inherit' });
  } catch (error) {
    warn(error);
  }
  return {
    async [Symbol.asyncDispose]() {
      await (recorder && stop(recorder, platform, file).catch(error => {
        warn(error);
        rmSync(file, { force: true });
      }));
    },
  };
}
