import { copyFileSync, existsSync, readFileSync } from 'node:fs';
import { dirname, resolve, sep } from 'node:path';

export function chooseSimulator(catalog, family = 'iPhone') {
  const runtimes = catalog.runtimes.filter(item => {
    const [major, minor = 0] = item.version.split('.').map(Number);
    return item.isAvailable && item.identifier.includes('.iOS-') && (major > 17 || (major === 17 && minor >= 4));
  }).sort((a, b) => b.version.localeCompare(a.version, undefined, { numeric: true }));
  if (!runtimes.length) throw new Error('No supported iOS simulator runtime installed');
  for (const runtime of runtimes) {
    const deviceType = catalog.devicetypes.find(item => item.name.startsWith(family)
      && runtime.supportedDeviceTypes?.some(supported => supported.identifier === item.identifier));
    if (deviceType) return { runtime: runtime.identifier, deviceType: deviceType.identifier };
  }
  throw new Error(`No compatible ${family} simulator device type`);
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
  if (info.CFBundleIdentifier !== 'com.garconcloud.garcon' || info.CFBundleShortVersionString !== version
    || info.CFBundleExecutable !== 'Garcon' || !Array.isArray(platforms) || platforms.length !== 1
    || platforms[0] !== 'iPhoneSimulator') {
    throw new Error('Expected the matching Garcon simulator bundle, not an iPhone distribution app');
  }
}

export const marketingIcon = 'AppIcon-512@2x.png';

function iconCatalog(root) {
  const directory = resolve(root, 'src-tauri/gen/apple');
  if (!existsSync(directory)) return null;
  const catalogs = [...new Bun.Glob('**/*.appiconset/Contents.json').scanSync({ cwd: directory, absolute: true })]
    .filter(path => !path.startsWith(resolve(directory, 'build') + sep));
  if (!catalogs.length) return null;
  if (catalogs.length !== 1) throw new Error('Expected one Apple icon catalog');
  const images = JSON.parse(readFileSync(catalogs[0], 'utf8')).images;
  const marketing = images.filter(image => image.size === '1024x1024' && image.filename);
  if (marketing.length !== 1) throw new Error('Missing unique iOS marketing icon');
  const filename = marketing[0].filename;
  if (!/^[^/\\:]+\.png$/i.test(filename)) throw new Error('Invalid marketing icon filename');
  return { directory: dirname(catalogs[0]), filename };
}

export function syncIconCatalog(root, names) {
  const catalog = iconCatalog(root);
  if (!catalog) return;
  const source = resolve(root, 'src-tauri/icons/ios');
  for (const name of names) {
    copyFileSync(resolve(source, name), resolve(catalog.directory, name));
  }
  if (catalog.filename !== marketingIcon) {
    copyFileSync(resolve(source, marketingIcon), resolve(catalog.directory, catalog.filename));
  }
  checkIconCatalog(root);
}

export function checkIconCatalog(root) {
  const catalog = iconCatalog(root);
  if (!catalog) throw new Error('Expected one Apple icon catalog');
  const bytes = readFileSync(resolve(catalog.directory, catalog.filename));
  if (bytes[25] !== 2 || bytes.readUInt32BE(16) !== 1024 || bytes.readUInt32BE(20) !== 1024
    || !bytes.equals(readFileSync(resolve(root, 'src-tauri/icons/ios', marketingIcon)))) {
    throw new Error('Unexpected iOS marketing icon');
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
    let accent = 0;
    let surface = 0;
    for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      const r = data[i], g = data[i + 1], b = data[i + 2];
      if (Math.max(r, g, b) < 10) black++;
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
