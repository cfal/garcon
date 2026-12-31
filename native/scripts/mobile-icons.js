import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, resolve } from 'node:path';
import { PNG } from 'pngjs';
import { iconVariants, validateIcon } from './ios-app.js';

const root = resolve(import.meta.dir, '..');
const densities = ['mdpi', 'hdpi', 'xhdpi', 'xxhdpi', 'xxxhdpi'];
const scales = [1, 1.5, 2, 3, 4];

async function save(path, data) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, data);
}

function hex(rgb) {
  return '#' + Buffer.from(rgb).toString('hex');
}

function square(master, variant, width) {
  const scale = 1024 * width / 1066.8;
  const x = (1024 - 1066.8 * scale) / 2;
  const y = (1024 - 653.28 * scale) / 2;
  const background = variant.background ? `<rect width="1024" height="1024" fill="${hex(variant.background)}"/>` : '';
  return master
    .replace(/^<svg[^>]+>/, `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">\n${background}\n<g transform="translate(${x} ${y}) scale(${scale})">`)
    .replaceAll('#00564D', hex(variant.left))
    .replaceAll('#07976A', hex(variant.right))
    .replace('</svg>', '</g>\n</svg>');
}

async function render(temp, svg, sizes) {
  const source = resolve(temp, 'jade.svg');
  await writeFile(source, svg);
  const args = sizes.flatMap(size => ['--png', String(size)]);
  const result = Bun.spawn(['bun', 'run', 'tauri', 'icon', source, '--output', temp, ...args], { cwd: root, stderr: 'inherit' });
  if (await result.exited !== 0) throw new Error('Jade icon generation failed');
  return Promise.all(sizes.map(size => readFile(resolve(temp, size + 'x' + size + '.png'))));
}

function logoTile(master) {
  const artwork = master.replace(/width="[^"]+" height="[^"]+"/, 'x="6" width="88" height="100"');
  return `<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100" viewBox="0 0 100 100">\n<rect width="100" height="100" rx="20" fill="#ffffff"/>\n${artwork.trim()}\n</svg>\n`;
}

async function logoImageset(assets, master, temp) {
  const directory = resolve(assets, 'Logo.imageset');
  const info = { author: 'xcode', version: 1 };
  const files = [['Logo.png', '1x'], ['Logo@2x.png', '2x'], ['Logo@3x.png', '3x']];
  const rendered = await render(temp, logoTile(master), [48, 96, 144]);
  const images = [];
  for (const [index, [filename, scale]] of files.entries()) {
    await save(resolve(directory, filename), rendered[index]);
    images.push({ filename, idiom: 'universal', scale });
  }
  await save(resolve(directory, 'Contents.json'), JSON.stringify({ images, info }, null, 2) + '\n');
}

async function iosIcons(output, master, temp) {
  const assets = resolve(output, 'ios/Garcon/Resources/Assets.xcassets');
  const directory = resolve(assets, 'AppIcon.appiconset');
  const info = { author: 'xcode', version: 1 };
  const images = [];
  for (const variant of iconVariants) {
    const [image] = await render(temp, square(master, variant, .72), [1024]);
    const pixels = PNG.sync.read(image);
    validateIcon(pixels, variant);
    const rgb = PNG.sync.write(pixels, { colorType: 2 });
    if (rgb[25] !== 2) throw new Error('Expected RGB icon without alpha');
    await save(resolve(directory, variant.filename), rgb);
    images.push({ filename: variant.filename, idiom: 'universal', platform: 'ios', size: '1024x1024', appearances: variant.appearances });
  }
  await save(resolve(assets, 'Contents.json'), JSON.stringify({ info }, null, 2) + '\n');
  await save(resolve(directory, 'Contents.json'), JSON.stringify({ images, info }, null, 2) + '\n');
  await logoImageset(assets, master, temp);
}

async function androidIcons(output, master, temp) {
  const res = resolve(output, 'android/app/src/main/res');
  const { left, right } = iconVariants[0];
  const white = [255, 255, 255];
  const layers = [
    ['ic_launcher', 48, square(master, iconVariants[0], .72)],
    ['ic_launcher_foreground', 108, square(master, { left, right }, .52)],
    ['ic_launcher_monochrome', 108, square(master, { left: white, right: white }, .52)],
  ];
  for (const [name, dp, svg] of layers) {
    const images = await render(temp, svg, scales.map(scale => dp * scale));
    for (const [index, image] of images.entries()) {
      await save(resolve(res, 'mipmap-' + densities[index], name + '.png'), image);
    }
  }
  for (const api of [26, 33]) {
    const monochrome = api === 33 ? '    <monochrome android:drawable="@mipmap/ic_launcher_monochrome" />\n' : '';
    await save(resolve(res, 'mipmap-anydpi-v' + api, 'ic_launcher.xml'), `<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@android:color/white" />
    <foreground android:drawable="@mipmap/ic_launcher_foreground" />
${monochrome}</adaptive-icon>
`);
  }
}

export async function generateMobileIcons(platform, output = root) {
  if (!['ios', 'android', 'all'].includes(platform)) throw new Error('Expected ios, android or all');
  const master = await readFile(resolve(root, '../docs/brand/garcon-jade.svg'), 'utf8');
  if (!master.startsWith('<svg xmlns="http://www.w3.org/2000/svg" width="1066.8" height="653.28" viewBox="0 0 1066.8 653.28">')) {
    throw new Error('Unexpected Jade vector dimensions');
  }
  const scratch = process.env.TMPDIR || (process.platform === 'linux' ? '/var/tmp' : tmpdir());
  const temp = await mkdtemp(resolve(scratch, 'garcon-jade-icons-'));
  try {
    if (platform !== 'android') await iosIcons(output, master, temp);
    if (platform !== 'ios') await androidIcons(output, master, temp);
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
}

if (import.meta.main) await generateMobileIcons(Bun.argv[2] ?? 'all');
