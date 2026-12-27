import { iconVariants, marketingIcon, syncIconCatalog, validateIcon } from './ios-app.js';
import { launcherIcon } from './launcher-icon.js';
import { PNG } from 'pngjs';
import { tmpdir } from 'node:os';
import { cp, mkdir, mkdtemp, readdir, rm } from 'node:fs/promises';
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

const master = await Bun.file(resolve(root, '../docs/brand/garcon-jade.svg')).text();
if (!master.startsWith('<svg xmlns="http://www.w3.org/2000/svg" width="1066.8" height="653.28" viewBox="0 0 1066.8 653.28">')) {
  throw new Error('Unexpected Jade vector dimensions');
}
const temp = await mkdtemp(resolve(tmpdir(), 'garcon-jade-icons-'));
try {
  for (const [index, variant] of iconVariants.entries()) {
    const scale = 1024 * .72 / 1066.8;
    const x = (1024 - 1066.8 * scale) / 2;
    const y = (1024 - 653.28 * scale) / 2;
    const background = '#' + variant.background.map(value => value.toString(16).padStart(2, '0')).join('');
    const left = '#' + variant.left.map(value => value.toString(16).padStart(2, '0')).join('');
    const right = '#' + variant.right.map(value => value.toString(16).padStart(2, '0')).join('');
    const square = master
      .replace(/^<svg[^>]+>/, `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">\n<rect width="1024" height="1024" fill="${background}"/>\n<g transform="translate(${x} ${y}) scale(${scale})">`)
      .replaceAll('#00564D', left)
      .replaceAll('#07976A', right)
      .replace('</svg>', '</g>\n</svg>');
    const source = resolve(temp, `jade-${index}.svg`);
    await Bun.write(source, square);
    const generated = resolve(temp, `jade-${index}`);
    const render = Bun.spawn(['bun', 'run', 'tauri', 'icon', source, '--output', generated], {
      cwd: root, stdout: 'inherit', stderr: 'inherit',
    });
    if (await render.exited !== 0) throw new Error('Jade icon generation failed');
    const directory = resolve(generated, 'ios');
    const files = (await readdir(directory)).filter(name => name.endsWith('.png'));
    if (!files.includes(marketingIcon)) throw new Error('Missing marketing icon');
    const selected = index === 0 ? files : [marketingIcon];
    for (const name of selected) {
      const pixels = PNG.sync.read(Buffer.from(await Bun.file(resolve(directory, name)).arrayBuffer()));
      if (name === marketingIcon) validateIcon(pixels, variant);
      if (pixels.data.some((value, i) => i % 4 === 3 && value !== 255)) throw new Error('Transparent iOS icon');
      const rgb = PNG.sync.write(pixels, { colorType: 2 });
      if (rgb[25] !== 2) throw new Error('Expected RGB icon without alpha');
      const destination = index === 0 ? name : variant.filename;
      await Bun.write(resolve(root, 'src-tauri/icons/ios', destination), rgb);
    }
  }
  syncIconCatalog(root);
} finally {
  await rm(temp, { recursive: true, force: true });
}
