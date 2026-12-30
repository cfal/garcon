import { tmpdir } from 'node:os';
import { expect, spyOn, test } from 'bun:test';
import { createHash, generateKeyPairSync, randomUUID, verify } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { version } from '../../package.json';
import { AppStore, matchesCertificate, matchesProfile, nextBuild, token } from '../scripts/ios-asc';
import { bundle } from '../scripts/ios-device';
import { manualSigning } from '../scripts/ios-manual-signing';
import { NoMac } from '../scripts/ios-nomac';
import { artifacts, segmentSize, unseal } from '../scripts/ios-seal';
import { options, releaseIOS, verifyArtifacts } from '../scripts/ios-nomac-release';
import { checkOptions } from '../scripts/verify-ios-release';

const pair = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
const team = 'T'.repeat(10);
const auth = { team, appId: 'synthetic', keyId: 'example', issuer: 'issuer', apiKey: pair.privateKey };
const sha = 'a'.repeat(40);
const uuid = randomUUID();
const release = { sha, build: '9', output: 'release' };
const page = (data, next) => Response.json({ data, links: { next } });

test('Apple JWT uses P1363 and short lifetime', () => {
  const [header, body, signature] = token(auth).split('.');
  const decode = input => JSON.parse(Buffer.from(input, 'base64url'));
  expect(decode(header)).toMatchObject({ alg: 'ES256', kid: auth.keyId });
  const claims = decode(body);
  expect(claims.aud).toBe('appstoreconnect-v1');
  expect(claims.exp - claims.iat).toBeLessThan(1200);
  expect(verify('sha256', Buffer.from(header + '.' + body),
    { key: pair.publicKey, dsaEncoding: 'ieee-p1363' }, Buffer.from(signature, 'base64url'))).toBe(true);
});

test('both upload and build pages reserve numbers, including unfinished uploads', async () => {
  const store = new AppStore(auth, async url => {
    if (url.includes('buildUploads')) return page([{ attributes: { cfBundleVersion: '12' } }]);
    if (url.includes('cursor=')) return page([{ attributes: { version: '11' } }]);
    return page([{ attributes: { version: '8' } }], '/v1/builds?cursor=more');
  });
  expect(await store.buildNumber()).toBe('13');
  expect(await store.buildNumber('15')).toBe('15');
  await expect(store.buildNumber('12')).rejects.toThrow();
  expect(nextBuild([])).toBe('1');
  expect(() => nextBuild(['x'])).toThrow();
  expect(() => nextBuild(['9'], '09')).toThrow();
  let calls = 0;
  const outside = new AppStore(auth, async () => {
    calls++;
    return page([], 'https://storage.invalid/v1/builds');
  });
  await expect(outside.buildNumber()).rejects.toThrow();
  expect(calls).toBe(1);
});

test.skipIf(process.platform === 'win32')('distribution certificate requires matching private key, team and expiration', () => {
  const pem = pair.privateKey.export({ type: 'pkcs8', format: 'pem' });
  const result = Bun.spawnSync(['openssl', 'req', '-new', '-x509', '-key', '/dev/stdin', '-subj', '/OU=' + team, '-outform', 'DER'],
    { stdin: Buffer.from(pem), stderr: 'pipe' });
  expect(result.exitCode).toBe(0);
  const cert = { certificateType: 'DISTRIBUTION', expirationDate: '2099-01-01', certificateContent: result.stdout.toString('base64') };
  expect(matchesCertificate(cert, pem, team)).toBe(true);
  expect(matchesCertificate({ ...cert, certificateType: 'IOS_DISTRIBUTION' }, pem, team)).toBe(false);
  expect(matchesCertificate(cert, pem, 'OTHER')).toBe(false);
  expect(matchesCertificate({ ...cert, expirationDate: '2000-01-01' }, pem, team)).toBe(false);
  const other = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  expect(matchesCertificate(cert, other.privateKey.export({ type: 'pkcs8', format: 'pem' }), team)).toBe(false);
});

test('App Store profile binds UUID, certificate, bundle and distribution entitlements', () => {
  const xml = `<plist><dict><key>UUID</key><string>${uuid}</string><key>ExpirationDate</key><date>2099-01-01</date>
    <key>DeveloperCertificates</key><array><data>YWJj</data></array>
    <key>Entitlements</key><dict><key>application-identifier</key><string>${team}.${bundle}</string>
    <key>com.apple.developer.team-identifier</key><string>${team}</string>
    <key>beta-reports-active</key><true/><key>get-task-allow</key><false/></dict></dict></plist>`;
  const profile = { profileType: 'IOS_APP_STORE', profileState: 'ACTIVE', uuid, expirationDate: '2099-01-01',
    profileContent: Buffer.from(xml).toString('base64') };
  expect(matchesProfile(profile, team, 'YWJj')).toBe(true);
  for (const patch of [{ uuid: randomUUID() }, { profileState: 'INVALID' }, { profileType: 'IOS_APP_ADHOC' },
    { profileContent: Buffer.from(xml.replace('<false/>', '<true/>')).toString('base64') }]) {
    expect(matchesProfile({ ...profile, ...patch }, team, 'YWJj')).toBe(false);
  }
  expect(matchesProfile(profile, team, 'wrong')).toBe(false);
});

test('manual release settings affect only the iOS application and pass the export gate', () => {
  const app = { type: 'application', platform: 'iOS' };
  const spec = { targets: { Test_iOS: app, Framework: { type: 'framework', platform: 'iOS' } } };
  const result = manualSigning(spec, team, uuid);
  expect(result.overlay.include).toEqual(['project.yml']);
  expect(result.overlay.targets.Test_iOS.settings.configs.release).toEqual({
    DEVELOPMENT_TEAM: team, CODE_SIGN_STYLE: 'Manual', CODE_SIGN_IDENTITY: 'Apple Distribution',
    PROVISIONING_PROFILE_SPECIFIER: uuid,
  });
  checkOptions(result.options, team);
  expect(result.options.provisioningProfiles[bundle]).toBe(uuid);
  expect(() => manualSigning({ targets: { A_iOS: app, B_iOS: app } }, team, uuid)).toThrow();
  expect(() => manualSigning(spec, team, 'invalid')).toThrow();
});

test('file delivery is committed once before processing and only status reads retry', async () => {
  const ipa = Buffer.from('abcdef');
  const operations = [3, 0].map(offset => ({ method: 'PUT', url: 'https://storage.invalid/' + offset, offset, length: 3 }));
  const failed = { state: 'FAILED', errors: [{ code: 'ITMS-90000' }, { code: 'https://storage.invalid/private' }] };
  const log = spyOn(console, 'log').mockImplementation(() => {});
  try {
    for (const scenario of ['file', 'build', 'recovery', 'exhaustion']) {
      log.mockClear();
      let polls = 0, commits = 0;
      const store = new AppStore(auth, async (url, request) => {
        expect(request.redirect).toBe('error');
        if (request.method === 'PUT') {
          expect(request.headers.has('authorization')).toBe(false);
          const offset = Number(new URL(url).pathname.slice(1));
          expect(Buffer.from(request.body)).toEqual(ipa.subarray(offset, offset + 3));
          return new Response();
        }
        if (request.method === 'POST') return page(url.endsWith('Files')
          ? { id: 'file', attributes: { uploadOperations: operations } } : { id: 'upload' });
        if (request.method === 'PATCH') {
          commits++;
          const { attributes } = JSON.parse(request.body).data;
          expect(attributes.uploaded).toBe(true);
          expect(attributes.sourceFileChecksums.file).toEqual({ algorithm: 'MD5', hash: createHash('md5').update(ipa).digest('hex') });
          return page({ attributes: { assetDeliveryState: scenario === 'file' ? failed : undefined } });
        }
        if (!url.endsWith('/upload')) return page([]);
        polls++;
        if (scenario === 'exhaustion' || polls === 1) return new Response(null, { status: 503 });
        if (polls === 2) throw new TypeError();
        return page({ attributes: { state: scenario === 'build' ? failed : { state: 'COMPLETE' } } });
      }, async () => {});
      const upload = store.upload(ipa, version, release.build);
      if (scenario === 'recovery') await upload;
      else if (scenario === 'exhaustion') await expect(upload).rejects.toThrow('Apple temporarily unavailable');
      else await expect(upload).rejects.toThrow(/^Apple rejected upload \(ITMS-90000\)$/);
      expect(polls).toBe(scenario === 'file' ? 0 : scenario === 'exhaustion' ? 6 : 3);
      expect(commits).toBe(1);
      if (polls) expect(log).toHaveBeenCalledWith(expect.stringContaining('File committed'), 'upload');
    }
  } finally {
    log.mockRestore();
  }
});

test('release requires explicit build selection, output and opt-in for upload', () => {
  const args = ['--sha', sha, '--output', 'release', '--build-number', '9'];
  expect(options(args).upload).toBe(false);
  expect(options([...args, '--upload']).upload).toBe(true);
  expect(() => options([...args, '--next-build-number'])).toThrow();
  expect(() => options(['--sha', sha])).toThrow();
  expect(() => options([...args, '--upload-only', '--upload'])).toThrow();
  expect(() => options([...args, '--upload-only', '--allow-ancestor'])).toThrow();
  expect(() => options(['--sha', sha, '--output', 'release', '--next-build-number', '--upload-only'])).toThrow();
});

test('a new upload discovered at delivery time prevents all writes', async () => {
  const methods = [];
  const store = new AppStore(auth, async (url, request) => {
    methods.push(request.method);
    return page(url.includes('buildUploads') ? [{ attributes: { cfBundleVersion: release.build } }] : []);
  });
  await expect(store.upload(Buffer.from('ipa'), version, release.build)).rejects.toThrow('Build number unavailable');
  expect(methods).toEqual(['GET', 'GET']);
});

test('exact app and platform filtering ignores sibling identifiers', async () => {
  const calls = [];
  const store = new AppStore(auth, async url => {
    const { pathname, searchParams } = new URL(url);
    calls.push(pathname);
    expect(searchParams.get('limit')).toBe('200');
    if (pathname === '/v1/apps') return page([
      { id: 'extension', attributes: { bundleId: bundle + '.extension' } },
      { id: auth.appId, attributes: { bundleId: bundle } },
    ]);
    if (pathname === '/v1/bundleIds') return page([
      { id: 'extension', attributes: { identifier: bundle + '.extension', platform: 'IOS' } },
      { id: 'desktop', attributes: { identifier: bundle, platform: 'MAC_OS' } },
      { id: 'app', attributes: { identifier: bundle, platform: 'UNIVERSAL' } },
    ]);
    if (pathname === '/v1/certificates') expect(searchParams.get('filter[certificateType]')).toBe('DISTRIBUTION');
    return page([]);
  });
  await expect(store.signing('unused')).rejects.toThrow('No matching signing assets');
  expect(calls).toEqual(['/v1/apps', '/v1/bundleIds', '/v1/certificates', '/v1/bundleIds/app/profiles']);
});

test('isolated REST jobs seal once, assemble ordered segments and retry teardown before upload-only verification', async () => {
  const output = mkdtempSync(join(tmpdir(), 'garcon-mac-'));
  const recipient = generateKeyPairSync('rsa', { modulusLength: 3072 });
  const material = { privateKeyPem: 'synthetic-marker' };
  const files = [null, Buffer.alloc(50000, 42), Buffer.from('symbols'), Buffer.from('names')];
  const hashes = Object.fromEntries(files.slice(1).map((data, i) => [artifacts[i + 1], createHash('sha256').update(data).digest('hex')]));
  const sealed = [], delays = [];
  let polls = 0;
  let buildId, delivered, deletes = 0, confirmed = false;
  const mac = new NoMac('test', async (url, init) => {
    const { pathname, searchParams } = new URL(url);
    expect(init.headers.Authorization).toBe('Bearer test');
    expect(init.redirect).toBe('error');
    expect(JSON.stringify(init)).not.toContain(material.privateKeyPem);
    const body = init.body && JSON.parse(init.body);
    if (pathname.endsWith('/secrets')) return Response.json({ secrets: [] });
    if (pathname.endsWith('/sessions')) {
      expect(body.access).toEqual({ drive: 'none' });
      expect(body.limits).toEqual({ max_duration_seconds: 2700, idle_timeout_seconds: 600, spend_cap_microunits: '1125000' });
      if (!buildId) {
        buildId = init.headers['Idempotency-Key'];
        return Response.json({ error: { code: 'operation_pending' } }, { status: 409 });
      }
      expect(init.headers['Idempotency-Key']).toBe(buildId);
      files[0] = Buffer.from(JSON.stringify({ sha, buildId, version, build: release.build, hashes }));
      return Response.json({ session: { id: 'owned', state: 'queued' } });
    }
    expect(pathname).toStartWith('/api/v1/mac/sessions/owned');
    if (init.method === 'DELETE') return new Response(null, { status: ++deletes === 1 ? 503 : 204 });
    if (pathname.endsWith('/owned')) {
      confirmed = deletes === 2;
      return Response.json({ session: { id: 'owned', state: confirmed ? 'stopped' : 'ready', cleanup_confirmed: confirmed } });
    }
    if (pathname.endsWith('/jobs')) {
      expect(body.argv.slice(-3)).toEqual([sha, release.build, buildId]);
      const prepare = body.argv[2].includes('prepare');
      return Response.json({ id: 'job01', state: prepare ? 'exited' : 'running', exit_code: prepare ? 0 : null });
    }
    if (pathname.endsWith('/job01')) {
      if (++polls <= 28) return Response.json({ error: { code: 'guest_busy' } }, { status: polls % 2 ? 409 : 503 });
      return Response.json({ id: 'job01', state: 'exited', exit_code: 0, stdout: '[1,2,1,1]' });
    }
    if (body) {
      sealed.push([init.headers['Idempotency-Key'], init.body]);
      if (sealed.length === 1) return new Response(null, { status: 503 });
      if (sealed.length === 2) return Response.json({ error: { code: 'host_unavailable' } }, { status: 409 });
      expect(delivered).toBeUndefined();
      delivered = JSON.parse(unseal(recipient.privateKey, body.content));
      return Response.json({});
    }
    const path = searchParams.get('path');
    if (path === 'signing.pub') return Response.json({ content: recipient.publicKey.export({ type: 'spki', format: 'pem' }) });
    const offset = Number(path.split('.').pop()) * segmentSize;
    const data = files[artifacts.findIndex(name => path.startsWith(name))];
    return Response.json({ file: { content: data.toString('base64').slice(offset, offset + segmentSize) } });
  }, async ms => { delays.push(ms); });
  try {
    const key = await mac.build({ ...release, output }, material, new AbortController().signal);
    expect(confirmed).toBe(true);
    expect(sealed[0][0]).toBeTruthy();
    expect(sealed).toEqual([sealed[0], sealed[0], sealed[0]]);
    expect(delays.reduce((sum, ms) => sum + ms, 0)).toBeGreaterThanOrEqual(115000);
    expect(delivered).toEqual(material);
    expect(key).toBe(buildId);
    expect(verifyArtifacts({ ...release, output, buildId: key })).toEqual(files[1]);
    expect(() => verifyArtifacts({ ...release, output, build: '1' })).toThrow();
    const args = options(['--sha', sha, '--output', output, '--build-number', release.build, '--upload-only']);
    const calls = [];
    const store = { verifyApp: async () => calls.push('app'), upload: async (...args) => calls.push(args) };
    await releaseIOS(args, store);
    expect(calls).toEqual(['app', [files[1], version, release.build]]);
    writeFileSync(join(output, 'Garcon.dSYM.zip'), 'invalid');
    await expect(releaseIOS(args, store)).rejects.toThrow('Artifact mismatch');
    expect(calls).toHaveLength(2);
  } finally {
    rmSync(output, { recursive: true, force: true });
  }
});

test('cancelled start reconciles with the same key and confirms teardown outside the signal', async () => {
  const controller = new AbortController();
  const keys = [], methods = [];
  const mac = new NoMac('test', async (url, init) => {
    if (url.endsWith('/secrets')) return Response.json({ secrets: [] });
    methods.push(init.method);
    if (init.method === 'POST') {
      keys.push(init.headers['Idempotency-Key']);
      controller.abort();
      init.signal.throwIfAborted();
    }
    expect(init.signal.aborted).toBe(false);
    return Response.json({ session: { id: 'owned', state: 'ready', cleanup_confirmed: init.method === 'GET' } });
  }, async () => {});
  await expect(mac.build(release, {}, controller.signal)).rejects.toThrow();
  expect(methods).toEqual(['POST', 'POST', 'DELETE', 'GET']);
  expect(keys[0]).toBe(keys[1]);
});

test('foreign sessions are untouched and drive rejection still requires confirmed cleanup', async () => {
  for (const attached of [true, false]) {
    let deletes = 0;
    const mac = new NoMac('test', async (url, init) => {
      if (url.endsWith('/secrets')) return Response.json({ secrets: [] });
      if (init.method === 'DELETE') deletes++;
      return Response.json({ attached, session: { id: 'owned', state: 'ready', drive: {} } });
    }, async () => {});
    await expect(mac.build(release, {}, new AbortController().signal)).rejects.toThrow(attached ? 'Unexpected' : 'cleanup unconfirmed');
    expect(deletes).toBe(attached ? 0 : 20);
  }
});

test('terminal jobs without an exit code fail immediately and a confirmed DELETE ends cleanup', async () => {
  const log = spyOn(console, 'error').mockImplementation(() => {});
  try {
    for (const state of ['exited', 'unknown']) {
      const methods = [];
      const mac = new NoMac('test', async (url, init) => {
        if (url.endsWith('/secrets')) return Response.json({ secrets: [] });
        methods.push(init.method);
        if (init.method === 'GET') throw new Error();
        if (url.includes('/jobs')) {
          return Response.json({ id: 'job01', state, exit_code: null, stderr: 'discard\n' + 'line\n'.repeat(19) + state + ' test' });
        }
        return Response.json({ session: { id: 'owned', state: 'ready', cleanup_confirmed: init.method === 'DELETE' } });
      }, async () => {});
      await expect(mac.build(release, {}, new AbortController().signal)).rejects.toThrow('NoMac prepare failed');
      expect(methods).toEqual(['POST', 'POST', 'DELETE']);
      expect(log).toHaveBeenLastCalledWith('line\n'.repeat(19) + state + ' [redacted]');
    }
  } finally {
    log.mockRestore();
  }
});

test('start retains the same request key unless the first response is a definite refusal', async () => {
  for (const [status, code, attempts, refusal] of [
    [409, 'conflict', 2],
    [402, 'after_network_failure', 2],
    [409, 'operation_pending', 4],
    [409, null, 1],
    [408, 'invalid code', 1],
    [402, 'insufficient_compute_credit', 1, 'NoMac HTTP 402 insufficient_compute_credit'],
    [422, 'invalid code', 1, 'NoMac HTTP 422'],
  ]) {
    const keys = [];
    const mac = new NoMac('test', async (url, init) => {
      if (url.endsWith('/secrets')) return Response.json({ secrets: [] });
      keys.push(init.headers['Idempotency-Key']);
      if (attempts === 2 && keys.length === 1) throw new TypeError();
      if (code === null) return new Response('{"error":', { status });
      return Response.json({ error: { code } }, { status });
    }, async () => {});
    const failure = await mac.build(release, {}, new AbortController().signal).catch(error => error.message);
    expect(keys[0]).toBeTruthy();
    expect(keys).toEqual(Array(attempts).fill(keys[0]));
    expect(failure).toBe(refusal ?? 'Reconcile uncertain NoMac start for request ' + keys[0]);
  }
});

test('archive diagnostics emit only fixed markers even beside truncated multiline signing material', async () => {
  const log = spyOn(console, 'error').mockImplementation(() => {});
  const stderr = 'Failed: ARCHIVE\n-----BEGIN PRIVATE KEY-----\nsynthetic-line\ntruncated-fragment';
  const mac = new NoMac('test', async (url, init) => {
    if (url.endsWith('/secrets')) return Response.json({ secrets: [] });
    if (url.includes('/jobs')) {
      const archive = JSON.parse(init.body).argv[2].includes('archive');
      return Response.json({ id: 'job01', state: 'exited', exit_code: archive ? 1 : 0, stderr });
    }
    return Response.json({ session: { id: 'owned', state: 'ready', cleanup_confirmed: init.method === 'DELETE' } });
  }, async () => {});
  try {
    await expect(mac.build(release, {}, new AbortController().signal)).rejects.toThrow('NoMac archive failed');
    expect(log.mock.calls).toEqual([['Failed: ARCHIVE']]);
  } finally {
    log.mockRestore();
  }
});
