import type { ProjectResolution } from '../../../../../common/project-resolution.ts';
import {
  resolveStartProjectPath,
  resolveUpdatedProjectPath,
  StartProjectUnavailableError,
} from '../../../../legacy/server/controller/lib/command-project-path.ts';
import { CommandValidationError } from '../../../../legacy/server/controller/lib/command-validation-error.ts';

export async function projectPathCommandTrace(
  operation: 'start' | 'update',
  path: string,
  resolution: ProjectResolution,
) {
  const calls: string[] = [];
  const resolve = operation === 'start' ? resolveStartProjectPath : resolveUpdatedProjectPath;
  try {
    const value = await resolve(path, async (requested) => {
      calls.push(requested);
      return resolution;
    });
    return { value, calls };
  } catch (error) {
    if (!(error instanceof CommandValidationError)) throw error;
    return {
      error: {
        name: error.name,
        code: error.code,
        message: error.message,
        status: error.status,
        retryable: error.retryable,
        ...(error instanceof StartProjectUnavailableError ? { reason: error.reason } : {}),
      },
      calls,
    };
  }
}
