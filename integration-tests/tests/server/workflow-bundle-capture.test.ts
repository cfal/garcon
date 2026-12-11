import { expect, test } from 'bun:test';
import { link, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { FileIdentityResponse, FileRevisionResponse } from '../../../contract/file-contracts.js';
import type { WorkflowCaptureFile, WorkflowCaptureRequest, WorkflowCaptureResponse } from '../../../contract/workflow-capture.js';
import { WORKFLOW_CAPTURE_PATH } from '../../../contract/workflow-capture.js';
import type { WorkflowSimulateResponse, WorkflowValidateResponse } from '../../../contract/workflow-types.js';
import { WORKFLOW_MAX_BUNDLE_BYTES } from '../../../contract/workflow-types.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const WORKER_ENTRY = '-- worker entry\r\nlocal helper = require("lib.helper")\r\nlocal prompt = bundled_text("prompts/draft.md")\r\nreturn workflow { name = "Synthetic worker flow", run = function() return helper.greeting .. ": " .. prompt end }\r\n';
const CONTROLLER_ENTRY = '-- controller entry\nreturn workflow { name = "Synthetic controller flow" }\n';
const TOUCHED_ENTRY = `${WORKER_ENTRY}-- edited on disk\r\n`;
const HELPER = 'return { greeting = "synthetic" }\n';
const PROMPT = '\uFEFFDraft a synthetic note.\n';

async function writeFlow(root: string, entry: string): Promise<void> {
  await mkdir(join(root, 'lib'), { recursive: true });
  await mkdir(join(root, 'prompts'), { recursive: true });
  await writeFile(join(root, 'main.lua'), entry);
  await writeFile(join(root, 'lib', 'helper.lua'), HELPER);
  await writeFile(join(root, 'prompts', 'draft.md'), PROMPT);
}

function manifest(executorId: string, projectPath: string, files: WorkflowCaptureFile[]): WorkflowCaptureRequest {
  return { executorId, projectPath, entry: 'main.lua', files };
}

const FLOW_FILES: WorkflowCaptureFile[] = [{ path: 'main.lua' }, { path: 'lib/helper.lua' }, { path: 'prompts/draft.md' }];

function capture(client: GarconTestClient, request: WorkflowCaptureRequest): Promise<WorkflowCaptureResponse> {
  return client.post<WorkflowCaptureResponse>(WORKFLOW_CAPTURE_PATH, request);
}

async function refusal(client: GarconTestClient, request: unknown): Promise<unknown> {
  return rejectionOf(client.post(WORKFLOW_CAPTURE_PATH, request));
}

for (const backend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`captures immutable sources from the selected executor without falling back to Local (${backend})`, async () => {
    await withIntegrationFixture(`workflow-capture-${backend}`, async (fixture) => {
      const { client } = fixture;
      const executorId = client.executorId;
      const workerRoot = join(fixture.executionDirs.project, 'flows');
      const controllerRoot = join(fixture.dirs.project, 'flows');
      await writeFlow(workerRoot, WORKER_ENTRY);
      await writeFlow(controllerRoot, CONTROLLER_ENTRY);

      const worker = await capture(client, manifest(executorId, workerRoot, FLOW_FILES));
      expect(worker.executorId).toBe(executorId);
      expect(worker.rootPath).toBe(workerRoot);
      expect(worker.bundle).toEqual({
        entry: 'main.lua',
        files: { 'main.lua': WORKER_ENTRY, 'lib/helper.lua': HELPER, 'prompts/draft.md': PROMPT },
      });
      expect(Object.keys(worker.bundle).sort()).toEqual(['entry', 'files']);
      expect(worker.bundleDigest).toMatch(/^sha256:[0-9a-f]{64}$/);
      expect((await capture(client, manifest(executorId, workerRoot, FLOW_FILES))).bundleDigest).toBe(worker.bundleDigest);
      expect(worker.files.map(({ path, origin }) => [path, origin])).toEqual([
        ['main.lua', 'file'], ['lib/helper.lua', 'file'], ['prompts/draft.md', 'file'],
      ]);

      const local = await capture(client, manifest('local', controllerRoot, FLOW_FILES));
      expect(local).toMatchObject({ executorId: 'local', rootPath: controllerRoot });
      expect(local.bundle.files['main.lua']).toBe(CONTROLLER_ENTRY);

      expect(await refusal(client, manifest(executorId, controllerRoot, FLOW_FILES))).toMatchObject({ status: 403 });
      expect(await refusal(client, manifest('local', workerRoot, FLOW_FILES))).toMatchObject({ status: 403 });
      const offline = await client.post<{ id: string }>('/api/v1/executors', { label: 'Synthetic offline worker', direction: 'executor-connects' });
      expect(await refusal(client, manifest(offline.id, controllerRoot, FLOW_FILES)))
        .toMatchObject({ status: 503, body: { errorCode: 'EXECUTOR_UNAVAILABLE' } });
      const implicit: Partial<WorkflowCaptureRequest> = manifest(executorId, controllerRoot, FLOW_FILES);
      delete implicit.executorId;
      expect(await refusal(client, implicit)).toMatchObject({ status: 400, body: { errorCode: 'WORKFLOW_VALIDATION_FAILED' } });

      const pinned = structuredClone(worker.bundle);
      const entryRevision = worker.files[0]!.revision;
      await writeFile(join(workerRoot, 'main.lua'), 'return workflow { name = "Edited after capture" }\n');
      await writeFile(join(workerRoot, 'lib/helper.lua'), 'return { greeting = "changed" }\n');
      const validated = await client.post<WorkflowValidateResponse>('/api/v1/workflows/validate', { draftRevision: 1, bundle: pinned });
      expect(validated.bundleDigest).toBe(worker.bundleDigest);
      expect(validated.program?.name).toBe('Synthetic worker flow');
      const simulated = await client.post<WorkflowSimulateResponse>('/api/v1/workflows/simulate', {
        draftRevision: 1, bundle: pinned, inputs: {}, scenario: [], limits: { maxOperations: 1 },
      });
      expect(simulated.bundleDigest).toBe(worker.bundleDigest);
      expect(simulated).toMatchObject({ status: 'completed', result: 'synthetic: ' + PROMPT });
      expect(await refusal(client, manifest(executorId, workerRoot, [{ path: 'main.lua', expectedRevision: entryRevision }])))
        .toMatchObject({ status: 409, body: { errorCode: 'FILE_REVISION_CONFLICT' } });
      const recaptured = await capture(client, manifest(executorId, workerRoot, FLOW_FILES));
      expect(recaptured.bundle.files['main.lua']).toBe('return workflow { name = "Edited after capture" }\n');
      expect(recaptured.files[0]!.revision).not.toBe(entryRevision);
      expect(recaptured.bundleDigest).not.toBe(worker.bundleDigest);
      expect(worker.bundle).toEqual(pinned);
    }, { executionBackend: backend, projectRoots: 'separate' });
  }, 60_000);

  test(`binds unsaved buffers and refuses unsafe or ambiguous sources on the worker (${backend})`, async () => {
    await withIntegrationFixture(`workflow-capture-refusals-${backend}`, async (fixture) => {
      const { client } = fixture;
      const executorId = client.executorId;
      const base = fixture.executionDirs.project;
      const workerRoot = join(base, 'flows');
      await writeFlow(workerRoot, WORKER_ENTRY);
      await writeFile(join(fixture.dirs.project, 'outside.lua'), 'return "controller secret"\n');
      await link(join(workerRoot, 'main.lua'), join(base, 'different.lua'));

      const documentQuery = new URLSearchParams({ executorId, projectPath: base, path: 'flows/main.lua' });
      const { identity } = await client.get<FileIdentityResponse>(`/api/v1/files/identity?${documentQuery}`);
      const revision = await client.get<FileRevisionResponse>(`/api/v1/files/revision?${documentQuery}`);
      if (revision.status !== 'ready') throw new Error('Synthetic entry is missing');
      const unsaved = 'return workflow { name = "Unsaved edit" }\r\n';
      const buffered = (documentIdentity = identity, expectedRevision = revision.revision) =>
        manifest(executorId, workerRoot, [
          { path: 'main.lua', expectedRevision, buffer: { identity: documentIdentity, content: unsaved } },
          { path: 'lib/helper.lua' },
        ]);
      const withBuffer = await capture(client, buffered());
      expect(withBuffer.bundle.files).toEqual({ 'main.lua': unsaved, 'lib/helper.lua': HELPER });
      expect(withBuffer.files[0]).toEqual({ path: 'main.lua', revision: revision.revision, origin: 'buffer' });
      expect(await refusal(client, buffered({ ...identity, normalizedRelativePath: 'flows/lib/helper.lua' })))
        .toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CAPTURE_BUFFER_MISMATCH' } });
      expect(await refusal(client, buffered({ ...identity, executorId: 'local' })))
        .toMatchObject({ status: 400, body: { errorCode: 'WORKFLOW_VALIDATION_FAILED' } });
      expect(await refusal(client, buffered({ ...identity, normalizedRelativePath: 'different.lua' })))
        .toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CAPTURE_BUFFER_MISMATCH' } });
      await writeFile(join(workerRoot, 'main.lua'), TOUCHED_ENTRY);
      expect(await refusal(client, buffered()))
        .toMatchObject({ status: 409, body: { errorCode: 'FILE_REVISION_CONFLICT' } });

      const refusals: Array<[string, () => Promise<void>, WorkflowCaptureFile[], number, string]> = [
        ['ambiguous path case', async () => {}, [{ path: 'main.lua' }, { path: 'MAIN.lua' }], 400, 'WORKFLOW_VALIDATION_FAILED'],
        ['file exceeds viewer limit', () => writeFile(join(workerRoot, 'large.txt'), new Uint8Array(4 * 1024 * 1024 + 1)),
          [{ path: 'main.lua' }, { path: 'large.txt' }], 413, 'WORKFLOW_CAPTURE_TOO_LARGE'],
        ['in-root alias', () => symlink(join(workerRoot, 'lib', 'helper.lua'), join(workerRoot, 'alias.lua')),
          [{ path: 'main.lua' }, { path: 'alias.lua' }], 409, 'WORKFLOW_CAPTURE_ALIAS'],
        ['hard-linked duplicate', () => link(join(workerRoot, 'lib', 'helper.lua'), join(workerRoot, 'twin.lua')),
          [{ path: 'main.lua' }, { path: 'lib/helper.lua' }, { path: 'twin.lua' }], 409, 'WORKFLOW_CAPTURE_ALIAS'],
        ['escaping file link', () => symlink(join(fixture.dirs.project, 'outside.lua'), join(workerRoot, 'escape.lua')),
          [{ path: 'main.lua' }, { path: 'escape.lua' }], 403, 'FILE_OUTSIDE_ROOT'],
        ['escaping directory link', () => symlink(fixture.dirs.project, join(workerRoot, 'shared')),
          [{ path: 'main.lua' }, { path: 'shared/outside.lua' }], 403, 'FILE_OUTSIDE_ROOT'],
        ['traversal', async () => {}, [{ path: 'main.lua' }, { path: '../flows/main.lua' }], 400, 'WORKFLOW_VALIDATION_FAILED'],
        ['missing helper', async () => {}, [{ path: 'main.lua' }, { path: 'lib/absent.lua' }], 404, 'FILE_NOT_FOUND'],
        ['directory', async () => {}, [{ path: 'main.lua' }, { path: 'lib' }], 400, 'FILE_PATH_MUST_IDENTIFY_FILE'],
        ['binary helper', () => writeFile(join(workerRoot, 'binary.dat'), Uint8Array.from([0xff, 0xfe, 0x00])),
          [{ path: 'main.lua' }, { path: 'binary.dat' }], 422, 'WORKFLOW_CAPTURE_NOT_UTF8'],
        ['oversized bundle', async () => {
          await writeFile(join(workerRoot, 'big-a.txt'), 'a'.repeat(WORKFLOW_MAX_BUNDLE_BYTES / 2));
          await writeFile(join(workerRoot, 'big-b.txt'), 'b'.repeat(WORKFLOW_MAX_BUNDLE_BYTES / 2));
        }, [{ path: 'main.lua' }, { path: 'big-a.txt' }, { path: 'big-b.txt' }], 413, 'WORKFLOW_CAPTURE_TOO_LARGE'],
      ];
      for (const [label, prepare, files, status, errorCode] of refusals) {
        await prepare();
        expect({ label, reply: await refusal(client, manifest(executorId, workerRoot, files)) })
          .toMatchObject({ label, reply: { status, body: { errorCode } } });
      }
      expect((await capture(client, manifest(executorId, workerRoot, FLOW_FILES))).bundle.files['main.lua']).toBe(TOUCHED_ENTRY);
    }, { executionBackend: backend, projectRoots: 'separate' });
  }, 60_000);
}
