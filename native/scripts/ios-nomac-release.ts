import { createHash, createPrivateKey, randomBytes } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { version } from '../../package.json';
import { AppStore, SafeReleaseError } from './ios-asc';
import { NoMac } from './ios-nomac';
import { artifacts } from './ios-seal';

type Release = { sha: string; build: string; output: string; buildId?: string };

function required(name: string) {
  const value = process.env[name];
  if (!value) throw new SafeReleaseError('Missing ' + name);
  return value;
}

function readKey(name: string) {
  const path = required(name);
  try {
    return readFileSync(path, 'utf8').trim();
  } catch {
    throw new SafeReleaseError('Cannot read ' + name);
  }
}

export function options(args: string[]) {
  const { values } = parseArgs({ args, strict: true, options: {
    sha: { type: 'string' }, 'build-number': { type: 'string' }, 'next-build-number': { type: 'boolean' },
    'allow-ancestor': { type: 'boolean', default: false }, 'upload-only': { type: 'boolean', default: false }, output: { type: 'string' }, upload: { type: 'boolean', default: false },
  } });
  const uploadOnly = values['upload-only'];
  if (uploadOnly && (values.upload || values['next-build-number'] || values['allow-ancestor'])) throw new SafeReleaseError('Invalid upload-only arguments');
  if (values['build-number'] !== undefined && !/^[1-9]\d*$/.test(values['build-number'])) throw new SafeReleaseError('Invalid build number');
  if (!values.sha || !/^[a-f0-9]{40}$/.test(values.sha) || !values.output
    || (values['build-number'] !== undefined) === !!values['next-build-number']) throw new SafeReleaseError('Invalid release arguments');
  return { sha: values.sha, approved: values['build-number'], output: resolve(values.output),
    upload: values.upload || uploadOnly, uploadOnly, allowAncestor: values['allow-ancestor'] };
}

export function verifyArtifacts({ sha, build, output, buildId }: Release) {
  const names = readdirSync(output);
  if (names.length !== artifacts.length || !lstatSync(output).isDirectory() || artifacts.some(name =>
    !lstatSync(join(output, name)).isFile())) throw new SafeReleaseError('Unexpected artifacts');
  const receipt = JSON.parse(readFileSync(join(output, 'receipt.json'), 'utf8'));
  if (receipt.sha !== sha || receipt.version !== version || receipt.build !== build
    || (buildId && receipt.buildId !== buildId)) throw new SafeReleaseError('Receipt mismatch');
  const read = (name: string) => {
    const data = readFileSync(join(output, name));
    if (!data.length || createHash('sha256').update(data).digest('hex') !== receipt.hashes[name]) throw new SafeReleaseError('Artifact mismatch');
    return data;
  };
  read('Garcon.dSYM.zip');
  read('undefined-symbols.txt');
  return read('Garcon.ipa');
}

async function buildOnMac(args: ReturnType<typeof options>, store: AppStore) {
  const team = required('APPLE_DEVELOPMENT_TEAM');
  const nomac = readKey('NOMAC_API_KEY_FILE');
  if (!nomac || !/^[A-Z0-9]{10}$/.test(team)) throw new SafeReleaseError('Invalid credentials');
  const key = createPrivateKey(readKey('CERTIFICATE_PRIVATE_KEY_FILE'));
  const pem = key.export({ format: 'pem', type: 'pkcs1' }).toString();
  console.log('Checking Apple signing assets and build numbers');
  const material = await store.signing(pem);
  const build = await store.buildNumber(args.approved);
  const release = { ...args, build };
  console.log('Approved checkout', args.sha, 'version', version, 'build', build);
  if (/^\/(private\/)?tmp(\/|$)/.test(realpathSync(dirname(args.output)))) throw new SafeReleaseError('Unsafe directory');
  mkdirSync(args.output, { mode: 0o700 });
  const controller = new AbortController();
  const cancel = () => controller.abort();
  const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'] as const;
  for (const signal of signals) process.on(signal, cancel);
  try {
    const buildId = await new NoMac(nomac).build(release, { ...material, team, password: randomBytes(32).toString('hex') }, controller.signal);
    console.log('Mac cleanup confirmed');
    return { ...release, buildId };
  } finally {
    for (const signal of signals) process.off(signal, cancel);
  }
}

export async function releaseIOS(args: ReturnType<typeof options>, store: AppStore) {
  const release = args.uploadOnly
    ? { sha: args.sha, build: args.approved!, output: args.output }
    : await buildOnMac(args, store);
  console.log('Checking release receipt and artifact hashes');
  const ipa = verifyArtifacts(release);
  console.log('Artifacts verified');
  if (args.upload) {
    if (args.uploadOnly) await store.verifyApp();
    console.log('Uploading verified IPA');
    try {
      await store.upload(ipa, version, release.build);
    } catch (error) {
      const reason = error instanceof SafeReleaseError ? error.message : 'Upload failed.';
      throw new SafeReleaseError(reason + ' Check Apple upload status before retrying.');
    }
    console.log('Apple upload complete. Check processing and internal distribution in App Store Connect.');
  }
}

async function main() {
  process.umask(0o077);
  const args = options(Bun.argv.slice(2));
  const appId = required('APP_STORE_CONNECT_APP_ID');
  if (!/^[1-9]\d*$/.test(appId)) throw new SafeReleaseError('Invalid app identifier');
  const store = new AppStore({
    appId, team: args.uploadOnly ? '' : required('APPLE_DEVELOPMENT_TEAM'),
    issuer: required('APP_STORE_CONNECT_ISSUER_ID'), keyId: required('APP_STORE_CONNECT_KEY_IDENTIFIER'),
    apiKey: readKey('APP_STORE_CONNECT_PRIVATE_KEY_FILE'),
  });
  await releaseIOS(args, store);
}

if (import.meta.main) {
  main().catch(error => {
    console.error(error instanceof SafeReleaseError ? error.message : 'Release failed. Check inputs and the last reported step.');
    process.exitCode = 1;
  });
}
