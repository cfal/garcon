import { parseHttpTicketMutationRequest } from '../../../../../common/ticket-commands.ts';
import { isCliConnectionOptions } from './valid-connection-options.ts';

export function hasTicketRequest(value: unknown): boolean {
  try {
    const parsed = parseHttpTicketMutationRequest(value);
    const input = value as typeof parsed;
    return parsed.payload.action !== 'create'
      || (input.payload.action === 'create' && parsed.payload.input.project === input.payload.input.project);
  } catch {
    return false;
  }
}

export function hasRetryOptions(value: { connection: unknown; kind: string }): boolean {
  return ['explicit', 'folder', 'repository'].includes(value.kind) && isCliConnectionOptions(value.connection);
}
