import { createHash, X509Certificate } from 'node:crypto';
import { copyFileSync, lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { basename, join, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { version } from '../../package.json';
import { AndroidReleaseError, artifact, buildTool, run, scratch, temporaryRoot, verifyAndroidRelease } from './verify-android-release';

const root = realpathSync(resolve(import.meta.dir, '../..'));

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
      const value = readFileSync(path, 'utf8').replace(/\r\n$|[\r\n]$/, '');
      if (!value || /[\r\n\0]/.test(value)) throw new AndroidReleaseError('Invalid password file');
    }
    return outside(path);
  }
  const expectedCertSha256 = required('ANDROID_SIGNING_CERT_SHA256').toLowerCase();
  const alias = required('ANDROID_KEY_ALIAS');
  if (!/^[a-f0-9]{64}$/.test(expectedCertSha256) || alias.startsWith('-')) throw new AndroidReleaseError('Invalid signing identity');
  return { keystore: file('ANDROID_KEYSTORE_FILE'), alias, expectedCertSha256, store: file('ANDROID_STORE_PASSWORD_FILE', true) };
}

type ApkSigning = { keystore: string; alias: string; store: string; out: string; input: string };

export function apksignerArgs({ keystore, alias, store, out, input }: ApkSigning) {
  return [buildTool('apksigner'), 'sign', '--ks', keystore, '--ks-key-alias', alias, '--ks-pass', 'file:' + store,
    '--out', out, input];
}

export function apkSignerFingerprint(output: string) {
  const lines = output.split(/\r?\n/);
  const counts = lines.filter(line => line.startsWith('Number of signers:'));
  const certificates = lines.filter(line => line.includes('certificate SHA-256 digest')
    && !/^Source Stamp Signer: certificate SHA-256 digest: [a-fA-F0-9]{64}$/.test(line));
  const fingerprint = certificates.length === 1
    ? /^(?:V1|V2|V3\.0) Signer: certificate SHA-256 digest: ([a-fA-F0-9]{64})$/.exec(certificates[0])?.[1]
    : undefined;
  if (counts.length !== 1 || counts[0] !== 'Number of signers: 1' || !fingerprint) {
    throw new AndroidReleaseError('Expected exactly one verified APK signer certificate');
  }
  return fingerprint.toLowerCase();
}

function signer(actual: string, expected: string) {
  if (!/^[a-f0-9]{64}$/.test(actual) || actual !== expected.toLowerCase()) throw new AndroidReleaseError('Wrong Android signer');
  return actual;
}

function bundleSignerFingerprint(output: string) {
  const blocks = output.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g);
  if (blocks?.length !== 1) throw new AndroidReleaseError('Expected one bundle certificate');
  return new X509Certificate(blocks[0]).fingerprint256.replaceAll(':', '').toLowerCase();
}

type SignedArtifacts = { apk: string; aab: string; keystore: string; alias: string; store: string; expectedCertSha256: string };

export function verifySignatures({ apk, aab, keystore, alias, store, expectedCertSha256 }: SignedArtifacts, exec = run) {
  exec([buildTool('zipalign'), '-c', '-P', '16', '4', apk]);
  const apkFingerprint = signer(apkSignerFingerprint(exec([buildTool('apksigner'), 'verify', '--verbose', '--print-certs', apk]).toString()), expectedCertSha256);
  signer(bundleSignerFingerprint(exec(['keytool', '-printcert', '-rfc', '-jarfile', aab]).toString()), expectedCertSha256);
  exec(['jarsigner', '-verify', '-strict', '-keystore', keystore, '-storepass:file', store, aab, alias]);
  return apkFingerprint;
}

export function buildArguments(versionCode: number) {
  return ['native/android/gradlew', '-p', 'native/android', '--no-daemon', '--max-workers=1', ':app:testDebugUnitTest',
    ':app:assembleRelease', ':app:bundleRelease', '-Pgarcon.versionCode=' + versionCode];
}

function release() {
  process.umask(0o077);
  const { sha, versionCode, output } = options(Bun.argv.slice(2));
  const { keystore, alias, store, expectedCertSha256 } = signingInputs(process.env);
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
  run(buildArguments(versionCode));
  scratch(dir => {
    const name = 'Garcon-' + version + '-' + versionCode;
    const apk = join(dir, name + '.apk');
    const aab = join(dir, name + '.aab');
    run(apksignerArgs({ keystore, alias, store, out: apk, input: artifact('apk') }));
    run(['jarsigner', '-keystore', keystore, '-storepass:file', store,
      '-digestalg', 'SHA-256', '-signedjar', aab, artifact('aab'), alias]);
    const signerCertificateSha256 = verifySignatures({ apk, aab, keystore, alias, store, expectedCertSha256 });
    verifyAndroidRelease({ apk, aab, expectedVersion: version, expectedVersionCode: versionCode });
    const artifacts = [apk, aab].map(path => {
      const file = basename(path);
      const target = join(output, file);
      copyFileSync(path, target);
      const data = readFileSync(target);
      return { file, bytes: data.length, sha256: createHash('sha256').update(data).digest('hex') };
    });
    const receipt = { sha, version, versionCode, signerCertificateSha256, artifacts };
    writeFileSync(join(output, 'receipt.json'), JSON.stringify(receipt, null, 2) + '\n', { flag: 'wx' });
  });
}

if (import.meta.main) {
  try { release(); } catch (error) {
    console.error(error instanceof AndroidReleaseError ? error.message : 'Android release failed. Check checkout, signing inputs, toolchain and artifacts.');
    process.exitCode = 1;
  }
}
