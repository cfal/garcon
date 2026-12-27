import { copyFileSync, existsSync, readFileSync, readdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { dirname, resolve, sep } from 'node:path';
import { PNG } from 'pngjs';

export const marketingIcon = 'AppIcon-512@2x.png';
export const darkMarketingIcon = 'AppIcon-Dark-512@2x.png';
export const tintedMarketingIcon = 'AppIcon-Tinted-512@2x.png';

export const iconVariants = [
  {
    filename: marketingIcon,
    background: [255, 255, 255],
    left: [0, 86, 77],
    right: [7, 151, 106],
  },
  {
    filename: darkMarketingIcon,
    background: [20, 23, 25],
    left: [15, 157, 126],
    right: [52, 211, 153],
    appearances: [{ appearance: 'luminosity', value: 'dark' }],
  },
  {
    filename: tintedMarketingIcon,
    background: [0, 0, 0],
    left: [184, 184, 184],
    right: [255, 255, 255],
    appearances: [{ appearance: 'luminosity', value: 'tinted' }],
  },
];

export function chooseSimulator(catalog, family = 'iPhone') {
  const runtime = catalog.runtimes.filter(item => {
    const [major, minor = 0] = item.version.split('.').map(Number);
    return item.isAvailable && item.identifier.includes('.iOS-') && (major > 17 || (major === 17 && minor >= 4));
  }).sort((a, b) => b.version.localeCompare(a.version, undefined, { numeric: true }))[0];
  if (!runtime) throw new Error('No supported iOS simulator runtime installed');
  const deviceType = catalog.devicetypes.find(item => item.name.startsWith(family)
    && runtime.supportedDeviceTypes?.some(supported => supported.identifier === item.identifier));
  if (!deviceType) throw new Error(`No compatible ${family} simulator device type`);
  return { runtime: runtime.identifier, deviceType: deviceType.identifier };
}

export function findSimulatorApp(root) {
  const apps = [...new Bun.Glob('src-tauri/gen/apple/build/**/*.app').scanSync({
    cwd: root, onlyFiles: false, absolute: true,
  })].filter(path => !path.includes('.xcarchive/') && path.endsWith('/Garcon.app'));
  if (apps.length !== 1) throw new Error(`Expected one exported simulator app, found ${apps.length}`);
  return apps[0];
}

export function validateSimulatorMetadata(info, version) {
  const platforms = info.CFBundleSupportedPlatforms;
  if (info.CFBundleIdentifier !== 'com.garconcode.garcon' || info.CFBundleShortVersionString !== version
    || info.CFBundleExecutable !== 'Garcon' || !Array.isArray(platforms) || platforms.length !== 1
    || platforms[0] !== 'iPhoneSimulator') {
    throw new Error('Expected the matching Garcon simulator bundle, not an iPhone distribution app');
  }
}

function iconCatalog(root) {
  const directory = resolve(root, 'src-tauri/gen/apple');
  if (!existsSync(directory)) return null;
  const catalogs = [...new Bun.Glob('**/*.appiconset/Contents.json').scanSync({ cwd: directory, absolute: true })]
    .filter(path => !path.startsWith(resolve(directory, 'build') + sep));
  if (!catalogs.length) return null;
  if (catalogs.length !== 1) throw new Error('Expected one Apple icon catalog');
  const contents = JSON.parse(readFileSync(catalogs[0], 'utf8'));
  const marketing = contents.images.filter(image => image.size === '1024x1024' && image.filename && !image.appearances);
  if (marketing.length !== 1) throw new Error('Missing unique iOS marketing icon');
  if (!/^[^/\\:]+\.png$/i.test(marketing[0].filename)) throw new Error('Invalid marketing icon filename');
  return { directory: dirname(catalogs[0]), contents };
}

function iconEntry(variant) {
  const entry = {
    filename: variant.filename,
    idiom: 'universal',
    platform: 'ios',
    size: '1024x1024',
  };
  if (variant.appearances) entry.appearances = variant.appearances;
  return entry;
}

export function syncIconCatalog(root) {
  const catalog = iconCatalog(root);
  if (!catalog) return;
  const source = resolve(root, 'src-tauri/icons/ios');
  for (const variant of iconVariants) {
    copyFileSync(resolve(source, variant.filename), resolve(catalog.directory, variant.filename));
  }
  const allowed = new Set(iconVariants.map(variant => variant.filename));
  for (const name of readdirSync(catalog.directory)) {
    if (name.endsWith('.png') && !allowed.has(name)) unlinkSync(resolve(catalog.directory, name));
  }
  const images = iconVariants.map(iconEntry);
  writeFileSync(resolve(catalog.directory, 'Contents.json'), JSON.stringify({ ...catalog.contents, images }, null, 2) + '\n');
  checkIconCatalog(root);
}

function matchesColor(data, offset, expected) {
  return Math.abs(data[offset] - expected[0]) <= 2
    && Math.abs(data[offset + 1] - expected[1]) <= 2
    && Math.abs(data[offset + 2] - expected[2]) <= 2;
}

export function validateIcon(pixels, variant) {
  if (pixels.width !== 1024 || pixels.height !== 1024) throw new Error('Expected a 1024px iOS marketing icon');
  const { data } = pixels;
  for (let offset = 3; offset < data.length; offset += 4) {
    if (data[offset] !== 255) throw new Error('Transparent iOS icon');
  }
  for (const [x, y] of [[0, 0], [1023, 0], [0, 1023], [1023, 1023]]) {
    if (!matchesColor(data, (y * pixels.width + x) * 4, variant.background)) {
      throw new Error('Unexpected iOS icon background');
    }
  }
  let left = 0;
  let right = 0;
  for (let y = 256; y < 768; y++) {
    for (let x = 256; x < 768; x++) {
      const offset = (y * pixels.width + x) * 4;
      if (matchesColor(data, offset, variant.left)) left++;
      if (matchesColor(data, offset, variant.right)) right++;
    }
  }
  if (left < 100 || right < 100) throw new Error('Missing centered Jade mark');
}

function sameIconEntry(actual, expected) {
  const keys = new Set([...Object.keys(actual), ...Object.keys(expected)]);
  return [...keys].every(key => JSON.stringify(actual[key]) === JSON.stringify(expected[key]));
}

export function checkIconCatalog(root) {
  const catalog = iconCatalog(root);
  if (!catalog) throw new Error('Expected one Apple icon catalog');
  if (catalog.contents.images.length !== 3) throw new Error('Expected the Single Size iOS icon catalog');
  const allowed = new Set(iconVariants.map(variant => variant.filename));
  const pngs = readdirSync(catalog.directory).filter(name => name.endsWith('.png'));
  if (pngs.length !== 3 || pngs.some(name => !allowed.has(name))) {
    throw new Error('Unexpected legacy iOS icon PNG');
  }
  for (const variant of iconVariants) {
    const entries = catalog.contents.images.filter(image => image.filename === variant.filename);
    if (entries.length !== 1 || !sameIconEntry(entries[0], iconEntry(variant))) {
      throw new Error(`Unexpected iOS icon catalog entry: ${variant.filename}`);
    }
    const path = resolve(catalog.directory, variant.filename);
    const bytes = readFileSync(path);
    if (bytes[25] !== 2 || bytes.readUInt32BE(16) !== 1024 || bytes.readUInt32BE(20) !== 1024
      || !bytes.equals(readFileSync(resolve(root, 'src-tauri/icons/ios', variant.filename)))) {
      throw new Error(`Unexpected iOS marketing icon: ${variant.filename}`);
    }
    validateIcon(PNG.sync.read(bytes), variant);
  }
}

if (import.meta.main) checkIconCatalog(resolve(import.meta.dir, '..'));

export async function validateSimulatorApp(app, root) {
  checkIconCatalog(root);
  const result = Bun.spawnSync(['plutil', '-convert', 'json', '-o', '-', resolve(app, 'Info.plist')]);
  if (result.exitCode !== 0) throw new Error('Unable to read simulator Info.plist');
  const version = (await Bun.file(resolve(root, '../package.json')).json()).version;
  validateSimulatorMetadata(JSON.parse(result.stdout.toString()), version);
  const executable = resolve(app, 'Garcon');
  const build = Bun.spawnSync(['xcrun', 'vtool', '-show-build', executable]);
  if (build.exitCode !== 0 || !/platform IOSSIMULATOR\b/.test(build.stdout.toString()) || /platform IOS\b/.test(build.stdout.toString())) {
    throw new Error('Garcon executable is not an iOS simulator binary');
  }
}

export function checkScreen({ width, height, data }) {
  const runs = [];
  let previous;
  for (let y = 0; y < height; y++) {
    let left = width;
    let right = -1;
    let black = 0;
    let light = 0;
    let accent = 0;
    let surface = 0;
    for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      const r = data[i], g = data[i + 1], b = data[i + 2];
      if (Math.max(r, g, b) < 10) black++;
      if (r > 240 && g > 240 && b > 240) light++;
      const button = g - r > 35 && g - b > 15;
      const field = (r > 252 && g > 252 && b > 252)
        || (Math.abs(r - 32) < 4 && Math.abs(g - 38) < 4 && Math.abs(b - 42) < 4);
      if (button) accent++;
      if (field) surface++;
      if (field || button) {
        left = Math.min(left, x);
        right = x;
      }
    }
    if (y > height * .7 && black > width * .92) throw new Error('Black bottom gap');
    if (light >= width * .98 && left === 0 && right === width - 1) {
      throw new Error('Uncovered safe area');
    }
    if (right - left < width * .24 || Math.max(accent, surface) < width * .18) continue;
    const submit = accent > surface;
    if (Math.abs(width - right - left) > width * .04 || left < width * .02) throw new Error('Clipped control');
    if (!previous || previous.end + 1 !== y || previous.submit !== submit) {
      previous = { start: y, submit };
      runs.push(previous);
    }
    previous.end = y;
  }
  const controls = runs.filter(run => run.end - run.start > width * .03 && run.end < height - 1);
  if (controls.findIndex(run => run.submit) < 2) {
    throw new Error('Missing launcher controls');
  }
}
