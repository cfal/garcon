import { launcherIcon } from './launcher-icon.js';
import { cp, mkdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(import.meta.dir, '..');
const output = resolve(root, 'dist');
const icon = fileURLToPath(launcherIcon);
await mkdir(output, { recursive: true });
const result = await Bun.build({
  entrypoints: [resolve(root, 'src/main.js')],
  outdir: output,
  naming: 'launcher.js',
  target: 'browser',
  minify: true,
});
if (!result.success) throw new AggregateError(result.logs, 'Launcher build failed');
await cp(resolve(root, 'src/index.html'), resolve(output, 'index.html'));
await cp(resolve(root, 'src/launcher.css'), resolve(output, 'launcher.css'));
await cp(icon, resolve(output, 'icon.png'));
const icons = Bun.spawn(['bun', 'run', 'tauri', 'icon', icon, '--output', 'src-tauri/icons'], {
  cwd: root, stdout: 'inherit', stderr: 'inherit',
});
if (await icons.exited !== 0) throw new Error('Native icon generation failed');
await rm(resolve(root, 'src-tauri/icons/android'), { recursive: true, force: true });
await rm(resolve(root, 'src-tauri/icons/ios'), { recursive: true, force: true });
