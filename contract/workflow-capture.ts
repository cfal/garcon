import type { CanonicalFileIdentity, FileRevision } from './file-contracts.js';
import type { WorkflowBundle } from './workflow-types.js';
import { WORKFLOW_MAX_BUNDLE_PATH_BYTES } from './workflow-types.js';

export const WORKFLOW_CAPTURE_PATH = '/api/v1/workflows/capture';

export interface WorkflowCaptureBuffer {
  identity: CanonicalFileIdentity;
  content: string;
}

export interface WorkflowCaptureFile {
  path: string;
  expectedRevision?: FileRevision;
  buffer?: WorkflowCaptureBuffer;
}

export interface WorkflowCaptureRequest {
  executorId: string;
  projectPath: string;
  entry: string;
  files: WorkflowCaptureFile[];
}

export type WorkflowCaptureOrigin = 'file' | 'buffer';

export interface WorkflowCapturedFile {
  path: string;
  revision: FileRevision;
  origin: WorkflowCaptureOrigin;
}

export interface WorkflowCaptureResponse {
  executorId: string;
  rootPath: string;
  bundleDigest: string;
  bundle: WorkflowBundle;
  files: WorkflowCapturedFile[];
}

export function isWorkflowRelativePath(path: string): boolean {
  return path.length > 0
    && new TextEncoder().encode(path).length <= WORKFLOW_MAX_BUNDLE_PATH_BYTES
    && path.split('/').every((segment) =>
      segment.length > 0 && segment !== '.' && segment !== '..' && !/[\\:\p{Cc}]/u.test(segment));
}

export function isWorkflowEntryPath(path: string): boolean {
  return path.endsWith('.py') && isWorkflowRelativePath(path);
}
