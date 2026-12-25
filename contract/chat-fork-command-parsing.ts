import { CommandRequestValidationError } from './command-request-validation.js';

export function parseHandoffForkConsent(body: Record<string, unknown>): true | undefined {
  const consent = body.allowHandoffFork;
  if (consent !== undefined && typeof consent !== 'boolean') {
    throw new CommandRequestValidationError('allowHandoffFork must be a boolean');
  }
  return consent === true ? true : undefined;
}
