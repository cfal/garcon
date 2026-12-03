import { renderPreamblePrefix } from '../../../../../common/preamble-prefix.js';
import { TEMPLATE_VALIDATION_VALUES } from '../../../../../common/template-tokens.js';
import {
  PREAMBLE_COMBINED_MAX_LENGTH,
  PREAMBLE_FILE_CONTEXT_SEPARATOR,
  renderPreambleContent,
  type ChatPreambleSelection,
  type Preamble,
  type PreambleId,
  type PreambleSelectionProjection,
  type PreamblesSnapshot,
  type UnavailablePreambleSelectionReference,
} from '../../../../../common/preambles.js';
import { DomainError } from '../../common/domain-error.js';
import {
  preambleMatchesNewChatDefaults,
  preambleScopeMatches,
  type NewChatPreambleContext,
} from './matching.js';

const CHAT_ID_VALIDATION_SAMPLE = TEMPLATE_VALIDATION_VALUES.chat_id;

export const PREAMBLE_SELECTION_COMPOSITION_INVALID_MESSAGE =
  'Selected preambles can\u2019t be applied in this order. Reconfigure this chat\u2019s preambles and try again.';

// Iterates the saved ID order against one catalog snapshot; filtering the
// catalog through the selection would preserve the wrong order.
export function resolvePreambleSelection(
  selection: ChatPreambleSelection,
  catalog: PreamblesSnapshot,
  canonicalProjectPath: string,
  executorId?: string | null,
): {
  readonly eligible: readonly Preamble[];
  readonly unavailable: readonly UnavailablePreambleSelectionReference[];
} {
  const byId = new Map(catalog.preambles.map((preamble) => [preamble.id, preamble]));
  const eligible: Preamble[] = [];
  const unavailable: UnavailablePreambleSelectionReference[] = [];

  for (const id of selection.orderedPreambleIds) {
    const preamble = byId.get(id);
    if (!preamble) {
      unavailable.push({ id, reason: 'missing' });
    } else if (!preambleScopeMatches(preamble, canonicalProjectPath, executorId)) {
      unavailable.push({ id, reason: 'out-of-scope' });
    } else {
      eligible.push(structuredClone(preamble));
    }
  }
  return { eligible, unavailable };
}

export function projectPreambleSelection(
  selection: ChatPreambleSelection,
  catalog: PreamblesSnapshot,
  canonicalProjectPath: string,
  executorId?: string | null,
): PreambleSelectionProjection {
  const resolved = resolvePreambleSelection(selection, catalog, canonicalProjectPath, executorId);
  return {
    catalogRevision: catalog.revision,
    eligiblePreambles: resolved.eligible.map(({ id, title }) => ({ id, title })),
    unavailable: resolved.unavailable.map((reference) => ({ ...reference })),
  };
}

// Automatic filters choose creation-time IDs; later selection resolution ignores them.
export function defaultOrderedPreambleIds(
  catalog: PreamblesSnapshot,
  context: NewChatPreambleContext,
): PreambleId[] {
  return catalog.preambles
    .filter((preamble) => preambleMatchesNewChatDefaults(preamble, context))
    .map((preamble) => preamble.id);
}

// Validates the exact currently eligible composition in selected order. The
// catalog-wide mutation validator proves only catalog order; chat-level
// reordering can reconstruct the reserved separator across individually valid
// entries, so every changed Save, explicit creation, and admission re-proves it.
export function assertPreambleSelectionComposition(
  chatId: string,
  eligible: readonly Preamble[],
): void {
  if (eligible.length === 0) return;
  const prefix = renderPreamblePrefix(eligible.map((preamble) =>
    renderPreambleContent(preamble.content, { ...TEMPLATE_VALIDATION_VALUES, chat_id: chatId })));
  if (
    prefix.includes(PREAMBLE_FILE_CONTEXT_SEPARATOR)
    || prefix.length > PREAMBLE_COMBINED_MAX_LENGTH
  ) {
    throw selectionCompositionInvalidError();
  }
}

export function selectionCompositionInvalidError(): DomainError {
  return new DomainError(
    'PREAMBLE_SELECTION_COMPOSITION_INVALID',
    PREAMBLE_SELECTION_COMPOSITION_INVALID_MESSAGE,
    422,
  );
}

// The two recoverable preamble admission errors: an affected prepared target is
// retained for reconfiguration, a queued entry is consumed with a failure, and
// the pending boundary survives both.
export function isRecoverablePreambleAdmissionError(
  error: unknown,
): error is DomainError {
  return error instanceof DomainError
    && (error.code === 'PREAMBLE_SELECTION_COMPOSITION_INVALID'
      || error.code === 'PREAMBLE_SLASH_COMMAND_BLOCKED');
}

// Resolves an explicit or defaulted creation selection against one catalog
// snapshot. Omitted IDs take enabled matching entries in catalog order; an
// explicit list, including empty, is stored exactly as supplied after its
// currently eligible composition is proven safe.
export function resolveNewChatPreambleSelection(input: {
  readonly executorId?: string | null;
  readonly catalog: PreamblesSnapshot;
  readonly canonicalProjectPath: string;
  readonly agentId: NewChatPreambleContext['agentId'];
  readonly tags: readonly string[];
  readonly chatId: string;
  readonly orderedPreambleIds?: readonly PreambleId[];
}): ChatPreambleSelection {
  if (input.orderedPreambleIds === undefined) {
    return {
      revision: 0,
      orderedPreambleIds: defaultOrderedPreambleIds(input.catalog, {
        canonicalProjectPath: input.canonicalProjectPath,
        executorId: input.executorId,
        agentId: input.agentId,
        tags: input.tags,
      }),
    };
  }
  const selection: ChatPreambleSelection = {
    revision: 0,
    orderedPreambleIds: [...input.orderedPreambleIds],
  };
  assertPreambleSelectionComposition(
    input.chatId,
    resolvePreambleSelection(selection, input.catalog, input.canonicalProjectPath, input.executorId).eligible,
  );
  return selection;
}

export { CHAT_ID_VALIDATION_SAMPLE };
