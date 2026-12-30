import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';

const root = resolve(import.meta.dir, '..');

function patchTag(xml, pattern, attributes) {
  const tags = xml.match(pattern);
  if (tags?.length !== 1) throw new Error('Unexpected Android manifest structure');
  let tag = tags[0];
  for (const [name, value] of Object.entries(attributes)) {
    const attr = 'android:' + name + '="' + value + '"';
    const current = new RegExp('android:' + name + '\\s*=\\s*"[^"]*"');
    tag = current.test(tag) ? tag.replace(current, attr) : tag.replace(/\/?>$/, ' ' + attr + '$&');
  }
  return xml.replace(tags[0], () => tag);
}

export function patchManifest(xml) {
  const activity = /<activity\b(?=[^>]*\bandroid:name="\.MainActivity")[^>]*>/g;
  const changes = xml.match(activity)?.[0].match(/android:configChanges="([^"]+)"/)?.[1].split('|');
  for (const value of ['orientation', 'keyboardHidden', 'keyboard', 'screenSize', 'locale', 'smallestScreenSize', 'screenLayout', 'uiMode']) {
    if (!changes?.includes(value)) throw new Error('Missing configChanges ' + value);
  }
  if (!/<uses-permission\s+[^>]*android:name="android\.permission\.ACCESS_LOCAL_NETWORK"/.test(xml)) {
    xml = xml.replace(/<application\b/, '<uses-permission android:name="android.permission.ACCESS_LOCAL_NETWORK" />\n    <application');
  }
  const patched = patchTag(xml, /<application\b[^>]*>/g, {
    allowBackup: 'false', dataExtractionRules: '@xml/data_extraction_rules', networkSecurityConfig: '@xml/network_security_config',
  });
  return patchTag(patched, activity, { windowSoftInputMode: 'adjustResize' });
}

export async function prepareAndroidProject(app = resolve(root, 'src-tauri/gen/android/app'), overlay = resolve(root, 'android')) {
  const gradle = await readFile(resolve(app, 'build.gradle.kts'), 'utf8');
  if (!gradle.includes('id("com.android.application")') || !gradle.includes('namespace = "com.garconcode.garcon"')
    || !/\bcompileSdk = 37\b/.test(gradle) || !/\btargetSdk = 37\b/.test(gradle)) throw new Error('Unexpected Android Gradle template');
  const manifest = resolve(app, 'src/main/AndroidManifest.xml');
  const patched = patchManifest(await readFile(manifest, 'utf8'));
  for (const name of ['src/MainActivity.kt', 'src/GarconWebViewClient.kt', 'src/GarconAndroidBridge.kt',
    'res/xml/network_security_config.xml', 'res/xml/data_extraction_rules.xml', 'garcon-proguard.pro']) {
    const path = name.replace(/^src\//, 'src/main/java/com/garconcode/garcon/').replace(/^res\//, 'src/main/res/');
    await mkdir(dirname(resolve(app, path)), { recursive: true });
    await cp(resolve(overlay, name), resolve(app, path));
  }
  await writeFile(manifest, patched);
}

if (import.meta.main) await prepareAndroidProject();
