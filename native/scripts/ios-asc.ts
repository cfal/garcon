import { createHash, createPublicKey, sign, X509Certificate } from 'node:crypto';
import { bundle } from './ios-device';

const origin = 'https://api.appstoreconnect.apple.com';

type Credentials = { issuer: string; keyId: string; apiKey: string; appId: string; team: string };
type Resource<T> = { id: string; attributes: T };
type Page<T> = { data: Resource<T>[]; links: { next?: string | null } };
type Certificate = { certificateContent: string; certificateType: string; expirationDate: string };
type Profile = { profileState: string; profileType: string; expirationDate: string; uuid: string; profileContent: string };
type Operation = {
  url: string; method: string; offset: number; length: number;
  requestHeaders?: { name: string; value: string }[];
};
type Request = (url: string, options: RequestInit) => Promise<Response>;

export class SafeReleaseError extends Error {}

class TransientAppleError extends SafeReleaseError {}

type Delivery = { state?: string; errors?: { code?: string | number }[] };

function checkDelivery(delivery?: Delivery) {
  if (delivery?.state !== 'FAILED') return;
  const codes = (delivery.errors ?? []).map(error => String(error.code))
    .filter(code => /^(?:[A-Z][A-Z0-9_.-]{1,63}|[0-9]{1,8})$/.test(code)).slice(0, 5);
  throw new SafeReleaseError('Apple rejected upload' + (codes.length ? ' (' + codes.join(', ') + ')' : ''));
}

export function token({ issuer, keyId, apiKey }: Credentials) {
  const encode = (value: object) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const now = Math.floor(Date.now() / 1000);
  const payload = encode({ alg: 'ES256', kid: keyId, typ: 'JWT' }) + '.' +
    encode({ iss: issuer, iat: now - 5, exp: now + 600, aud: 'appstoreconnect-v1' });
  return payload + '.' + sign('sha256', Buffer.from(payload), { key: apiKey, dsaEncoding: 'ieee-p1363' }).toString('base64url');
}

export function nextBuild(numbers: string[], approved?: string) {
  let highest = 0;
  for (const number of numbers) {
    if (!/^\d+$/.test(number) || !Number.isSafeInteger(Number(number))) throw new SafeReleaseError('Unrecognized Apple build number');
    highest = Math.max(highest, Number(number));
  }
  const candidate = approved ?? String(highest + 1);
  if (!/^[1-9]\d*$/.test(candidate) || !Number.isSafeInteger(Number(candidate)) || Number(candidate) <= highest) {
    throw new SafeReleaseError('Build number unavailable');
  }
  return candidate;
}

export function matchesCertificate(cert: Certificate, privateKey: string, team: string) {
  if (cert.certificateType !== 'DISTRIBUTION' || !(Date.parse(cert.expirationDate) > Date.now())) return false;
  const x509 = new X509Certificate(Buffer.from(cert.certificateContent, 'base64'));
  return Date.parse(x509.validFrom) <= Date.now() && Date.parse(x509.validTo) > Date.now()
    && x509.subject.split('\n').includes('OU=' + team)
    && x509.publicKey.equals(createPublicKey(privateKey));
}

export function matchesProfile(profile: Profile, team: string, certificate: string) {
  if (profile.profileType !== 'IOS_APP_STORE' || profile.profileState !== 'ACTIVE'
    || !(Date.parse(profile.expirationDate) > Date.now()) || !/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(profile.uuid)) return false;
  const data = Buffer.from(profile.profileContent, 'base64').toString('utf8');
  const xml = data.match(/<plist\b[^>]*>([\s\S]*?)<\/plist>/)?.[1]?.replace(/\s/g, '');
  const grants = xml?.match(/<key>Entitlements<\/key><dict>(.*?)<\/dict>/)?.[1];
  const expiry = xml?.match(/<key>ExpirationDate<\/key><date>(.*?)<\/date>/)?.[1];
  const embeddedUuid = xml?.match(/<key>UUID<\/key><string>(.*?)<\/string>/)?.[1];
  const certificates = xml?.match(/<key>DeveloperCertificates<\/key><array>(.*?)<\/array>/)?.[1];
  return !!xml && !!grants && !!expiry && Date.parse(expiry) > Date.now()
    && embeddedUuid?.toLowerCase() === profile.uuid.toLowerCase()
    && !!certificates?.includes('<data>' + certificate.replace(/\s/g, '') + '</data>')
    && !/<key>(ProvisionedDevices|ProvisionsAllDevices)<\/key>/.test(xml)
    && grants.includes('<key>application-identifier</key><string>' + team + '.' + bundle + '</string>')
    && grants.includes('<key>com.apple.developer.team-identifier</key><string>' + team + '</string>')
    && grants.includes('<key>beta-reports-active</key><true/>')
    && grants.includes('<key>get-task-allow</key><false/>')
    && !grants.includes('<key>aps-environment</key><string>development</string>')
    && !grants.includes('<key>com.apple.developer.testflight-internal-only</key>');
}

export async function transfer(ipa: Uint8Array<ArrayBuffer>, operations: Operation[], request: Request) {
  let cursor = 0;
  const chunks = operations.toSorted((a, b) => a.offset - b.offset).map(op => {
    const url = new URL(op.url);
    if (op.method !== 'PUT' || url.protocol !== 'https:' || url.username || url.password || url.origin === origin
      || op.offset !== cursor || !Number.isSafeInteger(op.length) || op.length <= 0) throw new SafeReleaseError('Invalid upload operation');
    cursor += op.length;
    const headers = new Headers();
    for (const { name, value } of op.requestHeaders ?? []) headers.append(name, value);
    const body = ipa.subarray(op.offset, cursor);
    if (headers.has('content-md5') && headers.get('content-md5') !== createHash('md5').update(body).digest('base64')) {
      throw new SafeReleaseError('Storage checksum mismatch');
    }
    return { url, headers, body };
  });
  if (!ipa.length || cursor !== ipa.length) throw new SafeReleaseError('Incomplete upload ranges');
  for (const { url, headers, body } of chunks) {
    const result = await request(url.href, { method: 'PUT', headers, body, redirect: 'error', signal: AbortSignal.timeout(180000) });
    if (!result.ok) throw new SafeReleaseError('Storage upload failed');
  }
}

export class AppStore {
  constructor(private auth: Credentials, private request: Request = fetch,
    private pause: (ms: number) => Promise<void> = ms => Bun.sleep(ms)) {}

  private async api<T>(path: string, method = 'GET', data?: object): Promise<T> {
    const url = new URL(path, origin);
    if (url.origin !== origin || !url.pathname.startsWith('/v1/') || url.username || url.password) throw new SafeReleaseError('Invalid Apple URL');
    const result = await this.request(url.href, {
      method, redirect: 'error', signal: AbortSignal.timeout(30000),
      headers: { Authorization: 'Bearer ' + token(this.auth), 'Content-Type': 'application/json' },
      body: data && JSON.stringify({ data }),
    });
    if (result.status === 429 || result.status >= 500) throw new TransientAppleError('Apple temporarily unavailable');
    if (!result.ok) throw new SafeReleaseError('Apple request failed (HTTP ' + result.status + ')');
    return result.json() as Promise<T>;
  }

  private async list<T>(path: string) {
    const rows: Resource<T>[] = [];
    const seen = new Set<string>();
    let next: string | null | undefined = path;
    while (next) {
      if (seen.has(next)) throw new SafeReleaseError('Repeated page');
      seen.add(next);
      const page: Page<T> = await this.api(next);
      rows.push(...page.data);
      next = page.links.next;
    }
    return rows;
  }

  async buildNumber(approved?: string) {
    const app = this.auth.appId;
    const builds = await this.list<{ version: string }>('/v1/builds?filter[app]=' + app + '&limit=200');
    const uploads = await this.list<{ cfBundleVersion: string }>('/v1/apps/' + app + '/buildUploads?limit=200');
    return nextBuild([...builds.map(b => b.attributes.version), ...uploads.map(u => u.attributes.cfBundleVersion)], approved);
  }

  async verifyApp() {
    const rows = await this.list<{ bundleId: string }>('/v1/apps?filter[bundleId]=' + bundle + '&limit=200');
    const apps = rows.filter(row => row.attributes.bundleId === bundle);
    if (apps.length !== 1 || apps[0].id !== this.auth.appId) throw new SafeReleaseError('Wrong app');
  }

  async signing(privateKeyPem: string) {
    await this.verifyApp();
    const rows = await this.list<{ identifier: string; platform: string }>('/v1/bundleIds?filter[identifier]=' + bundle + '&limit=200');
    const ids = rows.filter(({ attributes }) => attributes.identifier === bundle && ['IOS', 'UNIVERSAL'].includes(attributes.platform));
    if (ids.length !== 1) throw new SafeReleaseError('Wrong bundle');
    const certs = await this.list<Certificate>('/v1/certificates?filter[certificateType]=DISTRIBUTION&limit=200');
    const profiles = await this.list<Profile>('/v1/bundleIds/' + ids[0].id + '/profiles?limit=200');
    for (const cert of certs) {
      if (!matchesCertificate(cert.attributes, privateKeyPem, this.auth.team)) continue;
      const certificateDerBase64 = cert.attributes.certificateContent.replace(/\s/g, '');
      for (const { id, attributes } of profiles) {
        if (!matchesProfile(attributes, this.auth.team, certificateDerBase64)) continue;
        const included = await this.list<Certificate>('/v1/profiles/' + id + '/certificates');
        if (included.some(c => c.id === cert.id)) {
          return { certificateDerBase64, privateKeyPem, profileBase64: attributes.profileContent.replace(/\s/g, ''), profileUuid: attributes.uuid };
        }
      }
    }
    throw new SafeReleaseError('No matching signing assets');
  }

  async upload(ipa: Uint8Array<ArrayBuffer>, version: string, build: string) {
    await this.buildNumber(build);
    const upload = await this.api<{ data: { id: string } }>('/v1/buildUploads', 'POST', {
      type: 'buildUploads', attributes: { platform: 'IOS', cfBundleVersion: build, cfBundleShortVersionString: version },
      relationships: { app: { data: { type: 'apps', id: this.auth.appId } } },
    });
    if (typeof upload.data.id !== 'string' || !/^[a-zA-Z0-9_-]{1,80}$/.test(upload.data.id)) throw new SafeReleaseError('Invalid Apple upload ID');
    console.log('Apple buildUpload ID', upload.data.id);
    type FileSlot = { uploadOperations: Operation[]; sourceFileChecksums?: { file?: { algorithm: string } } };
    const file = await this.api<{ data: Resource<FileSlot> }>('/v1/buildUploadFiles', 'POST', {
      type: 'buildUploadFiles', attributes: { assetType: 'ASSET', fileName: 'Garcon.ipa', fileSize: ipa.length, uti: 'com.apple.ipa' },
      relationships: { buildUpload: { data: { type: 'buildUploads', id: upload.data.id } } },
    });
    await transfer(ipa, file.data.attributes.uploadOperations, this.request);
    const id = file.data.id;
    const algorithm = file.data.attributes.sourceFileChecksums?.file?.algorithm ?? 'MD5';
    if (algorithm !== 'SHA_256' && algorithm !== 'MD5') throw new SafeReleaseError('Unsupported upload checksum');
    const hash = createHash(algorithm === 'MD5' ? 'md5' : 'sha256').update(ipa).digest('hex');
    const sourceFileChecksums = { file: { hash, algorithm } };
    const commit = await this.api<{ data: Resource<{ assetDeliveryState?: Delivery }> }>('/v1/buildUploadFiles/' + id, 'PATCH', {
      type: 'buildUploadFiles', id, attributes: { uploaded: true, sourceFileChecksums },
    });
    checkDelivery(commit.data.attributes?.assetDeliveryState);
    console.log('File committed. Waiting for Apple to process buildUpload', upload.data.id);
    await this.waitForUpload(upload.data.id);
  }

  private async waitForUpload(id: string) {
    let failures = 0;
    for (let attempt = 0; attempt < 180; attempt++) {
      if (attempt > 0) await this.pause(10000);
      try {
        const status = await this.api<{ data: Resource<{ state?: Delivery }> }>('/v1/buildUploads/' + id);
        failures = 0;
        const delivery = status.data.attributes.state;
        checkDelivery(delivery);
        if (delivery?.state === 'COMPLETE') return;
      } catch (error) {
        const transient = error instanceof TransientAppleError || !(error instanceof SafeReleaseError);
        if (!transient || ++failures > 5) throw error;
      }
    }
    throw new SafeReleaseError('Upload not confirmed');
  }
}
