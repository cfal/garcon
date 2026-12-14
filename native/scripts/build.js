import { marketingIcon, syncIconCatalog } from './ios-app.js';
import { PNG } from 'pngjs';
import { tmpdir } from 'node:os';
import { cp, mkdir, mkdtemp, readdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '..');
const output = resolve(root, 'dist');
const icon = resolve(root, '../web/static/icons/icon-512.f6870a9c2dc5.png');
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

const master = await Bun.file(resolve(root, '../docs/brand/garcon-fork-tail-carbon.svg')).text();
const temp = await mkdtemp(resolve(tmpdir(), 'garcon-icons-'));
try {
  const square = resolve(temp, 'carbon.svg');
  await Bun.write(square, master.replace(' rx="52"', ''));
  const generated = resolve(temp, 'carbon');
  const render = Bun.spawn(['bun', 'run', 'tauri', 'icon', square, '--output', generated], { cwd: root });
  if (await render.exited !== 0) throw new Error('Carbon icon generation failed');
  const directory = resolve(generated, 'ios');
  const files = (await readdir(directory)).filter(name => name.endsWith('.png'));
  if (!files.includes(marketingIcon)) throw new Error('Missing marketing icon');
  for (const name of files) {
    const pixels = PNG.sync.read(Buffer.from(await Bun.file(resolve(directory, name)).arrayBuffer()));
    if (name === marketingIcon && (pixels.width !== 1024 || pixels.height !== 1024 || pixels.data[0] > 50)) {
      throw new Error('Expected full-bleed 1024px Carbon icon');
    }
    if (pixels.data.some((value, i) => i % 4 === 3 && value !== 255)) throw new Error('Transparent iOS icon');
    const rgb = PNG.sync.write(pixels, { colorType: 2 });
    if (rgb[25] !== 2) throw new Error('Expected RGB icon without alpha');
    await Bun.write(resolve(root, 'src-tauri/icons/ios', name), rgb);
  }
  syncIconCatalog(root, files);
} finally {
  await rm(temp, { recursive: true, force: true });
}
