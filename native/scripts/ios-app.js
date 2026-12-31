import { readFileSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { PNG } from 'pngjs';
import { bundle, plist, run, version } from './ios-device';

export const bundleId = bundle;

export const iconVariants = [
  {
    filename: 'AppIcon-512@2x.png',
    background: [255, 255, 255],
    left: [0, 86, 77],
    right: [7, 151, 106],
  },
  {
    filename: 'AppIcon-Dark-512@2x.png',
    background: [20, 23, 25],
    left: [15, 157, 126],
    right: [52, 211, 153],
    appearances: [{ appearance: 'luminosity', value: 'dark' }],
  },
  {
    filename: 'AppIcon-Tinted-512@2x.png',
    background: [0, 0, 0],
    left: [184, 184, 184],
    right: [255, 255, 255],
    appearances: [{ appearance: 'luminosity', value: 'tinted' }],
  },
];

export function chooseSimulator(catalog, family = 'iPhone') {
  const runtimes = catalog.runtimes.filter(item => {
    const [major, minor = 0] = item.version.split('.').map(Number);
    return item.isAvailable && item.identifier.includes('.iOS-') && (major > 17 || (major === 17 && minor >= 4));
  }).sort((a, b) => b.version.localeCompare(a.version, undefined, { numeric: true })
    || (b.supportedDeviceTypes?.length ?? 0) - (a.supportedDeviceTypes?.length ?? 0));
  if (runtimes.length === 0) throw new Error('No supported iOS simulator runtime installed');
  for (const runtime of runtimes) {
    const deviceType = catalog.devicetypes.find(item => item.name.startsWith(family)
      && runtime.supportedDeviceTypes?.some(supported => supported.identifier === item.identifier));
    if (deviceType) return { runtime: runtime.identifier, deviceType: deviceType.identifier };
  }
  const details = runtimes.map(runtime => `${runtime.identifier}, ${runtime.supportedDeviceTypes?.length ?? 0} supported device types`).join('; ');
  throw new Error(`No compatible ${family} simulator device type (${details})`);
}

export function findSimulatorApp(root) {
  return resolve(root, 'ios/build/App/Build/Products/debug-iphonesimulator/Garcon.app');
}

export function validateSimulatorMetadata(info, version) {
  const platforms = info.CFBundleSupportedPlatforms;
  if (info.CFBundleIdentifier !== bundleId || info.CFBundleShortVersionString !== version
    || info.CFBundleExecutable !== 'Garcon' || !Array.isArray(platforms) || platforms.length !== 1
    || platforms[0] !== 'iPhoneSimulator') {
    throw new Error('Expected the matching Garcon simulator bundle, not an iPhone distribution app');
  }
}

function matchesColor(data, offset, expected) {
  return Math.abs(data[offset] - expected[0]) <= 2
    && Math.abs(data[offset + 1] - expected[1]) <= 2
    && Math.abs(data[offset + 2] - expected[2]) <= 2;
}

function assertOpaque({ data }) {
  for (let offset = 3; offset < data.length; offset += 4) {
    if (data[offset] !== 255) throw new Error('Transparent iOS icon');
  }
}

export function validateIcon(pixels, variant) {
  if (pixels.width !== 1024 || pixels.height !== 1024) throw new Error('Expected a 1024px iOS marketing icon');
  assertOpaque(pixels);
  const { data } = pixels;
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

export function checkIconCatalog(root) {
  const directory = resolve(root, 'ios/Garcon/Resources/Assets.xcassets/AppIcon.appiconset');
  const contents = JSON.parse(readFileSync(resolve(directory, 'Contents.json'), 'utf8'));
  const images = iconVariants.map(variant => {
    const entry = { filename: variant.filename, idiom: 'universal', platform: 'ios', size: '1024x1024' };
    if (variant.appearances) entry.appearances = variant.appearances;
    return entry;
  });
  if (!isDeepStrictEqual(contents.images, images)) throw new Error('Expected the Single Size iOS icon catalog');
  const filenames = new Set(images.map(image => image.filename));
  const pngs = readdirSync(directory).filter(name => name.endsWith('.png'));
  if (pngs.length !== filenames.size || pngs.some(name => !filenames.has(name))) {
    throw new Error('Unexpected legacy iOS icon PNG');
  }
  for (const variant of iconVariants) {
    const path = resolve(directory, variant.filename);
    const bytes = readFileSync(path);
    if (bytes[25] !== 2 || bytes.readUInt32BE(16) !== 1024 || bytes.readUInt32BE(20) !== 1024) {
      throw new Error(`Unexpected iOS marketing icon: ${variant.filename}`);
    }
    validateIcon(PNG.sync.read(bytes), variant);
  }
}

if (import.meta.main) checkIconCatalog(resolve(import.meta.dir, '..'));

export async function validateSimulatorApp(app) {
  validateSimulatorMetadata(plist(resolve(app, 'Info.plist')), version);
  const build = run('xcrun', 'vtool', '-show-build', resolve(app, 'Garcon'));
  if (!/platform IOSSIMULATOR\b/.test(build) || /platform IOS\b/.test(build)) {
    throw new Error('Garcon executable is not an iOS simulator binary');
  }
}

export function checkScreen({ width, height, data }, background) {
  const columns = new Set(background ? [] : Array.from({ length: width }, (_, x) => x));
  for (let x = 0; x < width; x++) {
    for (let y = 0; y < height; y++) {
      const i = (y * width + x) * 4;
      if (background && matchesColor(data, i, background)) {
        columns.add(x);
        break;
      }
    }
  }
  let colored = 0;
  for (let y = 0; y < height; y++) {
    let black = 0;
    for (const x of columns) {
      const i = (y * width + x) * 4;
      const r = data[i], g = data[i + 1], b = data[i + 2];
      if (Math.max(r, g, b) < 10) black++;
      if (background && matchesColor(data, i, background)) colored++;
    }
    if (y > height * .7 && columns.size > 0 && black > columns.size * .92) throw new Error('Black bottom gap');
  }
  if (colored <= width * height / 3) throw new Error('Expected route background missing');
}
