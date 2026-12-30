import { createHash } from 'node:crypto';
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { version } from '../../package.json';
import { AndroidReleaseError, artifact, buildTool, run, temporaryRoot, verifyAndroidRelease } from './verify-android-release';

const root = realpathSync(resolve(import.meta.dir, '../..'));
const gradle = '-Dorg.gradle.workers.max=1 -Dorg.gradle.daemon=false -Dorg.gradle.configuration-cache=false';

export function options(args: string[]) {
  const { values } = parseArgs({ args, options: {
    sha: { type: 'string' }, 'version-code': { type: 'string' }, output: { type: 'string' },
  } });
  const code = values['version-code'];
  if (!values.sha || !/^[a-f0-9]{40}$/.test(values.sha) || !code || !/^[1-9]\d*$/.test(code)
    || Number(code) > 2100000000 || !values.output?.trim()) throw new AndroidReleaseError('Invalid release arguments');
  return { sha: values.sha, versionCode: Number(code), output: resolve(values.output) };
}

function outside(path: string) {
  const real = realpathSync(path);
  if (real === root || real.startsWith(root + sep)) throw new AndroidReleaseError('Expected external path');
  return real;
}

export function signingInputs(env: Record<string, string | undefined>) {
  function required(name: string) {
    const value = env[name];
    if (!value?.trim()) throw new AndroidReleaseError('Missing ' + name);
    return value;
  }
  function file(name: string, password = false) {
    const path = required(name);
    const stat = lstatSync(path, { throwIfNoEntry: false });
    if (!stat?.isFile() || !stat.size || (stat.mode & 0o077)) throw new AndroidReleaseError('Expected private signing file');
    if (password) {
      const value = readFileSync(path, 'utf8').replace(/[\r\n]+$/, '');
      if (!value || /[\r\n\0]/.test(value)) throw new AndroidReleaseError('Invalid password file');
    }
    return outside(path);
  }
  const expectedCertSha256 = required('ANDROID_SIGNING_CERT_SHA256').toLowerCase();
  const alias = required('ANDROID_KEY_ALIAS');
  if (!/^[a-f0-9]{64}$/.test(expectedCertSha256) || alias.startsWith('-')) throw new AndroidReleaseError('Invalid signing identity');
  return { keystore: file('ANDROID_KEYSTORE_FILE'), alias, expectedCertSha256,
    store: file('ANDROID_STORE_PASSWORD_FILE', true), key: file('ANDROID_KEY_PASSWORD_FILE', true) };
}

type ApkSigning = { keystore: string; alias: string; store: string; key: string; out: string; input: string };

export function apksignerArgs({ keystore, alias, store, key, out, input }: ApkSigning) {
  const args = [buildTool('apksigner'), 'sign', '--ks', keystore, '--ks-key-alias', alias, '--ks-pass', 'file:' + store];
  if (key !== store) args.push('--key-pass', 'file:' + key);
  return [...args, '--out', out, input];
}

export function buildArguments(versionCode: number) {
  return ['bun', 'run', '--cwd', 'native', 'tauri', 'android', 'build', '--ci', '--apk', '--aab',
    '--target', 'aarch64', '--target', 'x86_64', '--config', JSON.stringify({ bundle: { android: { versionCode } } })];
}

function release() {
  process.umask(0o077);
  const { sha, versionCode, output } = options(Bun.argv.slice(2));
  const { keystore, alias, store, key, expectedCertSha256 } = signingInputs(process.env);
  for (const name of Object.keys(process.env)) {
    if (/^ANDROID_(KEY|STORE_PASSWORD|SIGNING)/.test(name)) delete process.env[name];
  }
  process.env.TMPDIR = temporaryRoot;
  process.chdir(root);
  if (run(['git', 'rev-parse', 'HEAD']).toString().trim() !== sha || run(['git', 'status', '--porcelain']).length
    || JSON.parse(readFileSync('native/package.json', 'utf8')).version !== version) throw new AndroidReleaseError('Checkout mismatch');
  if (!lstatSync(output, { throwIfNoEntry: false })) {
    outside(resolve(output, '..'));
    mkdirSync(output, { mode: 0o700 });
  }
  if (!lstatSync(output).isDirectory() || readdirSync(outside(output)).length) throw new AndroidReleaseError('Expected empty output directory');
  const generated = resolve('native/src-tauri/gen');
  if (lstatSync(generated, { throwIfNoEntry: false }) && realpathSync(generated) !== generated) throw new AndroidReleaseError('Unexpected generated path');
  rmSync('native/src-tauri/gen/android', { recursive: true, force: true });
  const native = ['bun', 'run', '--cwd', 'native'];
  run([...native, 'build']);
  run([...native, 'test']);
  run([...native, 'tauri', 'android', 'init', '--ci', '--skip-targets-install']);
  run(['bun', 'native/scripts/android-prepare.js']);
  run(buildArguments(versionCode), { GRADLE_OPTS: gradle });
  const dir = mkdtempSync(join(temporaryRoot, 'garcon-sign-'));
  try {
    const aligned = join(dir, 'aligned.apk');
    const name = 'Garcon-' + version + '-' + versionCode;
    const apk = join(dir, name + '-universal.apk');
    const aab = join(dir, name + '.aab');
    run([buildTool('zipalign'), '-P', '16', '-f', '4', artifact('apk'), aligned]);
    run(apksignerArgs({ keystore, alias, store, key, out: apk, input: aligned }));
    run(['jarsigner', '-keystore', keystore, '-storepass:file', store, '-keypass:file', key,
      '-digestalg', 'SHA-256', '-signedjar', aab, artifact('aab'), alias]);
    const signerCertificateSha256 = verifyAndroidRelease({ apk, aab, expectedVersion: version, expectedVersionCode: versionCode, expectedCertSha256 });
    const artifacts = [apk, aab].map(path => {
      const file = basename(path);
      const target = join(output, file);
      copyFileSync(path, target);
      const data = readFileSync(target);
      return { file, bytes: data.length, sha256: createHash('sha256').update(data).digest('hex') };
    });
    const receipt = { sha, version, versionCode, signerCertificateSha256, artifacts };
    writeFileSync(join(output, 'receipt.json'), JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx' });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  try { release(); } catch (error) {
    console.error(error instanceof AndroidReleaseError ? error.message : 'Android release failed. Check checkout, signing inputs, toolchain and artifacts.');
    process.exitCode = 1;
  }
}
