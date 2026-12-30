import { randomUUID } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { SafeReleaseError } from './ios-asc';
import { artifacts, seal, segmentSize } from './ios-seal';

type Session = { id: string; state: string; cleanup_confirmed?: boolean; drive?: unknown };
type Allocation = { session: Session; reused?: boolean; attached?: boolean; request_key?: string; project?: { on_drive?: boolean } };
type Job = { id: string; state?: string; stderr?: string; exit_code: number | null; stdout: string };
type FileBody = { content: string; content_base64?: string; encoding?: string; truncated: boolean };
type Release = { sha: string; build: string; output: string; allowAncestor: boolean };
type Request = (url: string, init: RequestInit) => Promise<Response>;
const limits = { max_duration_seconds: 2700, idle_timeout_seconds: 600, spend_cap_microunits: '1125000' };
const validId = (id: string) => typeof id === 'string' && /^[a-zA-Z0-9_-]{5,120}$/.test(id);
const ending = (session: Session) => ['stopping', 'stopped', 'failed'].includes(session.state);

class NoMacError extends SafeReleaseError {
  constructor(readonly status: number, readonly code: string) {
    super('NoMac HTTP ' + status + (code ? ' ' + code : ''));
  }
}

export class NoMac {
  constructor(private token: string, private request: Request = fetch, private pause = (ms: number) => Bun.sleep(ms)) {}

  private async api<T>(path: string, signal?: AbortSignal, body?: object, key?: string): Promise<T> {
    const response = await this.request('https://api.nomac.app/api/v1' + path, {
      method: body ? 'POST' : 'GET', body: body && JSON.stringify(body), redirect: 'error',
      signal: AbortSignal.any([AbortSignal.timeout(50000), ...(signal ? [signal] : [])]),
      headers: { Authorization: 'Bearer ' + this.token, 'Content-Type': 'application/json', ...key && { 'Idempotency-Key': key } },
    });
    if (response.status === 404 && path.endsWith('?path=signing.pub')) return null as T;
    if (!response.ok) {
      const detail = await response.json().catch(() => null) as { error?: { code?: unknown }; code?: unknown } | null;
      const value = detail?.error?.code ?? detail?.code;
      const code = typeof value === 'string' && /^[a-z0-9_]{1,64}$/.test(value) ? value : '';
      if (response.status >= 500 || response.status === 429 || ['guest_busy', 'host_unavailable', 'operation_pending'].includes(code)) throw new Error();
      throw new NoMacError(response.status, code);
    }
    return response.json() as Promise<T>;
  }

  private async retry<T>(action: () => Promise<T>, signal?: AbortSignal, retries = 3): Promise<T> {
    const deadline = Date.now() + 120_000;
    for (let i = 0; ; i++) {
      signal?.throwIfAborted();
      try { return await action(); } catch (error) {
        if (error instanceof SafeReleaseError || i === retries || Date.now() >= deadline) throw error;
        signal?.throwIfAborted();
        await this.pause(Math.min(500 * (i + 1), 5000));
      }
    }
  }

  private async stop(path: string, id: string, key: string) {
    let stopping = false;
    for (let i = 0; i < 20; i++) {
      if (i) await this.pause(1500);
      try {
        if (!stopping) {
          const response = await this.request('https://api.nomac.app/api/v1' + path, {
            method: 'DELETE', redirect: 'error', headers: { Authorization: 'Bearer ' + this.token }, signal: AbortSignal.timeout(10000),
          }).catch(() => undefined);
          if (response?.ok) {
            const result = await response.json().catch(() => null) as Allocation | null;
            if (result?.session?.id === id) {
              if (result.session.cleanup_confirmed === true) return;
              stopping = ending(result.session);
            }
          }
        }
        const { session } = await this.api<Allocation>(path + '?wait=5');
        if (session.id !== id) break;
        if (session.cleanup_confirmed === true) return;
        stopping = ending(session);
      } catch { continue; }
    }
    throw new SafeReleaseError('NoMac cleanup unconfirmed for ' + id + ' request ' + key);
  }

  async build(release: Release, material: object, signal: AbortSignal) {
    const { sha, build } = release;
    if (!/^[0-9a-f]{40}$/.test(sha) || !/^[1-9]\d*$/.test(build)) throw new SafeReleaseError('Invalid release');
    const { secrets } = await this.api<{ secrets: unknown[] }>('/secrets', signal);
    if (!Array.isArray(secrets) || secrets.length) throw new SafeReleaseError('Use a NoMac account without stored secrets');
    signal.throwIfAborted();
    const key = randomUUID();
    const body = { profile: 'standard', access: { drive: 'none' }, limits };
    let start: Allocation;
    let attempts = 0;
    try {
      start = await this.retry(() => {
        attempts++;
        return this.api<Allocation>('/mac/sessions', signal.aborted ? undefined : signal, body, key);
      });
    } catch (error) {
      if (attempts === 1 && error instanceof NoMacError && [400, 401, 402, 403, 422].includes(error.status)) throw error;
      throw new SafeReleaseError('Reconcile uncertain NoMac start for request ' + key);
    }
    const id = start?.session?.id;
    if (!validId(id) || start.attached || start.reused || (start.request_key && start.request_key !== key)) {
      throw new SafeReleaseError('Unexpected NoMac allocation for request ' + key);
    }
    const path = '/mac/sessions/' + id;
    try {
      const deadline = Date.now() + 30 * 60_000;
      while (true) {
        signal.throwIfAborted();
        const { session, project } = start;
        if (session.id !== id || session.drive || project?.on_drive) throw new SafeReleaseError('Unsafe NoMac session');
        if (session.state === 'ready') break;
        if (!['queued', 'provisioning', 'starting'].includes(session.state) || Date.now() > deadline) {
          throw new SafeReleaseError('Mac did not become ready');
        }
        start = await this.retry(() => this.api<Allocation>(path + '?wait=30', signal), signal);
      }
      await this.runJobs(path, release, material, key, signal);
    } finally {
      await this.stop(path, id, key);
    }
    signal.throwIfAborted();
    return key;
  }

  private async runJobs(path: string, release: Release, material: object, key: string, signal: AbortSignal) {
    const { sha, build, output, allowAncestor } = release;
    const get = <T>(suffix: string, retries?: number) => this.retry(() => this.api<T>(path + suffix, signal), signal, retries);
    const read = async (name: string) => {
      const result = await get<(FileBody & { file?: FileBody }) | null>('/files?path=' + encodeURIComponent(name));
      const file = result?.file ?? result;
      if (file?.truncated) throw new SafeReleaseError('Truncated NoMac file');
      if (!file) return;
      if (file.content_base64 || file.encoding === 'base64') return Buffer.from(file.content_base64 ?? file.content, 'base64').toString();
      return file.content;
    };
    const checkout = allowAncestor
      ? 'git merge-base --is-ancestor "$1" origin/main; git diff --quiet "$1" origin/main -- native; git checkout --detach "$1"'
      : 'test "$(git rev-parse origin/main)" = "$1"';
    const prepare = 'git clone --single-branch --branch main https://github.com/cfal/garcon.git garcon; cd garcon; ' + checkout;
    const jobs = path + '/jobs';
    let counts: number[] = [];
    for (const phase of ['prepare', 'archive']) {
      console.log('NoMac', phase);
      const script = ['set -euo pipefail', 'export TMPDIR=/var/tmp', phase === 'prepare' ? prepare : 'cd garcon',
        'test "$(git rev-parse HEAD)" = "$1"', 'git diff --quiet HEAD -- native/scripts',
        'exec bash native/scripts/ios-guest.sh ' + phase + ' "$@"'].join('; ');
      const body = { argv: ['/bin/bash', '-c', script, 'release', sha, build, key], timeout_seconds: 2400 };
      const jobKey = randomUUID();
      let job = await this.retry(() => this.api<Job>(jobs + '?wait=5', signal, body, jobKey), signal);
      const id = job.id;
      if (!validId(id)) throw new SafeReleaseError('Invalid job');
      const deadline = Date.now() + body.timeout_seconds * 1000;
      let sent = false;
      while (job.exit_code == null && !['exited', 'unknown'].includes(job.state ?? '')) {
        if (Date.now() > deadline) throw new SafeReleaseError('Job timeout');
        if (phase === 'archive' && !sent) {
          const pem = await read('signing.pub');
          if (pem) {
            const sealedKey = randomUUID();
            const file = { path: 'sealed', content: seal(pem, material) };
            await this.retry(() => this.api(path + '/files', signal, file, sealedKey), signal);
            sent = true;
          }
        }
        job = await get<Job>('/jobs/' + id + '?wait=' + (phase === 'archive' && !sent ? 3 : 30), 29);
        if (job.id !== id) throw new SafeReleaseError('Unexpected job');
      }
      if (job.exit_code !== 0 || (phase === 'archive' && !sent)) {
        if (phase === 'archive') {
          const marker = /^(?:Failed: [A-Z0-9_]+|Manual signing configuration failed|VerificationError: [A-Za-z0-9 ,./_-]{1,120})$/;
          const lines = job.stderr?.split(/\r?\n/).filter(line => marker.test(line));
          if (lines?.length) console.error(lines.slice(-20).join('\n'));
        } else if (job.stderr?.trim()) {
          let detail = job.stderr.trim();
          for (const value of [this.token, ...Object.values(material)]) {
            if (typeof value === 'string' && value) detail = detail.replaceAll(value, '[redacted]');
          }
          console.error(detail.slice(-2000).split('\n').slice(-20).join('\n'));
        }
        throw new SafeReleaseError('NoMac ' + phase + ' failed');
      }
      if (sent) {
        try { counts = JSON.parse(job.stdout); } catch { throw new SafeReleaseError('Invalid artifact counts'); }
      }
    }
    if (!Array.isArray(counts) || counts.length !== artifacts.length) throw new SafeReleaseError('Missing artifacts');
    for (const [index, name] of artifacts.entries()) {
      const count = counts[index];
      if (!Number.isInteger(count) || count < 1 || count > 4096) throw new SafeReleaseError('Invalid artifact size');
      const chunks = [];
      for (let start = 0; start < count; start += 4) {
        chunks.push(...await Promise.all(Array.from({ length: Math.min(count - start, 4) }, async (_, offset) => {
          const part = await read(name + '.' + (start + offset));
          if (!part || part.length > segmentSize) throw new SafeReleaseError('Invalid segment');
          return Buffer.from(part, 'base64');
        })));
      }
      writeFileSync(join(output, name), Buffer.concat(chunks), { mode: 0o600, flag: 'wx' });
    }
  }
}
