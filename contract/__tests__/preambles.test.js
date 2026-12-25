import { describe, expect, it } from 'bun:test';
import { TEMPLATE_VALIDATION_VALUES } from '../template-tokens.js';
import {
  PREAMBLE_AGENT_FILTER_MAX_COUNT,
  PREAMBLE_CHAT_ID_TOKEN,
  PREAMBLE_CONTENT_MAX_LENGTH,
  PREAMBLE_FILE_CONTEXT_SEPARATOR,
  PREAMBLE_MAX_COUNT,
  PREAMBLE_PATH_RULE_MAX_COUNT,
  PREAMBLE_TAG_FILTER_MAX_COUNT,
  PREAMBLE_TAG_MAX_CODE_POINTS,
  PREAMBLE_TITLE_MAX_CODE_POINTS,
  normalizeOrderedPreambleIds,
  normalizePendingPreambleBoundary,
  normalizePreambleDefinitionInput,
  normalizePreamblesMutationResponse,
  normalizePreamblesSnapshot,
  normalizeScriptPreamblePreview,
  preambleSelectionGroup,
  renderPreambleContent,
  withPreambleSelectionGroup,
} from '../preambles.js';
import {
  createPreamblePrefix,
  parsePreamblePrefixReceipt,
  preamblePrefixSha256,
  renderPreamblePrefix,
} from '../preamble-prefix.js';

const CREATED_AT = '2026-09-03T10:00:00.000Z';

const TEST_ID_ONE = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const TEST_ID_TWO = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';

function testIdForIndex(index) {
  const suffix = `a${(index % 4096).toString(16).padStart(3, '0')}`;
  return `${TEST_ID_ONE.slice(0, 19)}${suffix}${TEST_ID_ONE.slice(23)}`;
}

function definition(overrides = {}) {
  return {
    enabled: true,
    title: 'Repository conventions',
    content: 'Follow the repository conventions.',
    scope: { type: 'global' },
    agentIds: [],
    tagFilter: { mode: 'any', tags: [] },
    ...overrides,
  };
}

function preamble(id, overrides = {}) {
  return {
    id,
    ...definition(),
    createdAt: CREATED_AT,
    updatedAt: CREATED_AT,
    ...overrides,
  };
}

describe('preamble contracts', () => {
  it('normalizes omitted and explicit automatic filters without broadening malformed values', () => {
    const { agentIds: _agentIds, tagFilter: _tagFilter, ...legacy } = definition();
    expect(normalizePreambleDefinitionInput(legacy)).toEqual(definition());
    expect(normalizePreambleDefinitionInput(definition({
      agentIds: ['claude', 'codex'],
      tagFilter: { mode: 'all', tags: ['backend', 'review-needed'] },
    }))).toEqual(definition({
      agentIds: ['claude', 'codex'],
      tagFilter: { mode: 'all', tags: ['backend', 'review-needed'] },
    }));
    expect(normalizePreambleDefinitionInput(definition({ agentIds: ['Claude'] }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ agentIds: ['claude', 'claude'] }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      agentIds: Array.from(
        { length: PREAMBLE_AGENT_FILTER_MAX_COUNT + 1 },
        (_, index) => `agent-${index}`,
      ),
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      tagFilter: { mode: 'some', tags: ['backend'] },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      tagFilter: { mode: 'any', tags: ['Backend'] },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      tagFilter: { mode: 'any', tags: ['backend', 'backend'] },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      tagFilter: { mode: 'any', tags: ['a'.repeat(PREAMBLE_TAG_MAX_CODE_POINTS + 1)] },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      tagFilter: {
        mode: 'any',
        tags: Array.from(
          { length: PREAMBLE_TAG_FILTER_MAX_COUNT + 1 },
          (_, index) => `tag-${index}`,
        ),
      },
    }))).toBeNull();
  });

  it('normalizes global and independently nested project-path scopes', () => {
    expect(normalizePreambleDefinitionInput(definition())).toEqual(definition());
    expect(normalizePreambleDefinitionInput(definition({
      scope: {
        type: 'project-paths',
        rules: [
          { projectPath: ' /workspace/one ', includeNested: true },
          { projectPath: '/workspace/two', includeNested: false },
        ],
      },
    }))).toEqual(definition({
      scope: {
        type: 'project-paths',
        rules: [
          { projectPath: ' /workspace/one ', includeNested: true },
          { projectPath: '/workspace/two', includeNested: false },
        ],
      },
    }));
  });

  it('preserves body whitespace while trimming a bounded single-line title', () => {
    expect(normalizePreambleDefinitionInput(definition({
      title: '  Conventions  ',
      content: '  Keep these boundaries.\n',
    }))).toEqual(definition({
      title: 'Conventions',
      content: '  Keep these boundaries.\n',
    }));
    expect(normalizePreambleDefinitionInput(definition({ title: 'a'.repeat(PREAMBLE_TITLE_MAX_CODE_POINTS) }))).not.toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ title: 'a'.repeat(PREAMBLE_TITLE_MAX_CODE_POINTS + 1) }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ title: 'two\nlines' }))).toBeNull();
  });

  it('accepts optional snippet short names without widening snippet syntax', () => {
    expect(normalizePreambleDefinitionInput(definition({
      snippetShortName: 'repo_rules-2',
    }))).toEqual(definition({ snippetShortName: 'repo_rules-2' }));
    expect(normalizePreambleDefinitionInput(definition({ snippetShortName: 'Repo Rules' })))
      .toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ snippetShortName: '' }))).toBeNull();
  });

  it('rejects blank, oversized, file-context-colliding, and unknown fields', () => {

    expect(normalizePreambleDefinitionInput({ ...definition(), enabled: undefined })).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ content: '  ' }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ content: 'x'.repeat(PREAMBLE_CONTENT_MAX_LENGTH + 1) }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ content: `before${PREAMBLE_FILE_CONTEXT_SEPARATOR}after` }))).toBeNull();
    expect(normalizePreambleDefinitionInput({ ...definition(), unexpected: true })).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({ scope: { type: 'global', rules: [] } }))).toBeNull();
  });

  it('requires one through the bounded number of unique path rules', () => {
    expect(normalizePreambleDefinitionInput(definition({
      scope: { type: 'project-paths', rules: [] },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      scope: {
        type: 'project-paths',
        rules: Array.from({ length: PREAMBLE_PATH_RULE_MAX_COUNT + 1 }, (_, index) => ({
          projectPath: `/workspace/${index}`,
          includeNested: false,
        })),
      },
    }))).toBeNull();
    expect(normalizePreambleDefinitionInput(definition({
      scope: {
        type: 'project-paths',
        rules: [
          { projectPath: '/workspace/one', includeNested: false },
          { projectPath: '/workspace/one', includeNested: true },
        ],
      },
    }))).toBeNull();
  });

  it('normalizes snapshots defensively and rejects duplicate IDs or excess entries', () => {
    const snapshot = normalizePreamblesSnapshot({ revision: 2, preambles: [preamble(TEST_ID_ONE)] });
    expect(snapshot).toEqual({ revision: 2, preambles: [preamble(TEST_ID_ONE)] });
    expect(normalizePreamblesSnapshot({ revision: 2, preambles: [preamble(TEST_ID_ONE), preamble(TEST_ID_ONE)] })).toBeNull();
    expect(normalizePreamblesSnapshot({
      revision: 2,
      preambles: Array.from(
        { length: PREAMBLE_MAX_COUNT + 1 },
        (_, index) => preamble(testIdForIndex(index)),
      ),
    })).toBeNull();
    expect(normalizePreamblesSnapshot({ revision: 2, preambles: [], extra: true })).toBeNull();
    expect(normalizePreamblesSnapshot({ revision: 2, preambles: [preamble('not-a-uuid')] })).toBeNull();
    expect(normalizePreamblesSnapshot({ revision: 2, preambles: [preamble(TEST_ID_ONE.toUpperCase())] })).toBeNull();
  });

  it('rejects duplicate preamble snippet short names in snapshots', () => {
    expect(normalizePreamblesSnapshot({
      revision: 2,
      preambles: [
        preamble(TEST_ID_ONE, { snippetShortName: 'review' }),
        preamble(TEST_ID_TWO, { snippetShortName: 'review' }),
      ],
    })).toBeNull();
  });

  it('keeps the reasons for scripts that no longer work', () => {
    const snapshot = {
      revision: 2,
      preambles: [preamble(TEST_ID_ONE)],
      scriptErrors: { [TEST_ID_ONE]: 'line 3: Unsupported call removed_call' },
    };
    expect(normalizePreamblesSnapshot(snapshot)).toEqual(snapshot);
    for (const scriptErrors of [null, [], { [TEST_ID_ONE]: 1 }, { [TEST_ID_ONE]: ' ' }]) {
      expect(normalizePreamblesSnapshot({ ...snapshot, scriptErrors })).toBeNull();
    }
  });

  it('parses only complete mutation responses and pending boundaries', () => {
    expect(normalizePreamblesMutationResponse({
      success: true,
      snapshot: { revision: 0, preambles: [] },
    })).toEqual({ success: true, snapshot: { revision: 0, preambles: [] } });
    expect(normalizePreamblesMutationResponse({
      success: true,
      snapshot: { revision: 0, preambles: [] },
      extra: true,
    })).toBeNull();
    expect(normalizePendingPreambleBoundary({
      kind: 'fork',
      ownershipEpoch: 'epoch-one',
    })).toEqual({ kind: 'fork', ownershipEpoch: 'epoch-one' });
    expect(normalizePendingPreambleBoundary({ kind: 'turn', ownershipEpoch: 'epoch-one' })).toBeNull();
  });
});

describe('preamble prefix contract', () => {
  it('renders active chat ID tokens and unescapes escaped tokens', () => {
    const chatId = '1783725900000000';
    expect(renderPreambleContent(
      `Chat ${PREAMBLE_CHAT_ID_TOKEN}; literal \\${PREAMBLE_CHAT_ID_TOKEN}; unknown {{project_path}}`,
      { ...TEMPLATE_VALIDATION_VALUES, chat_id: chatId },
    )).toBe(`Chat ${chatId}; literal ${PREAMBLE_CHAT_ID_TOKEN}; unknown {{project_path}}`);
  });

  it('freezes the exact version-one envelope without an application identifier', () => {
    expect(renderPreamblePrefix(['first\nbody', 'second body'])).toBe(
      '<garcon-preambles version="1">\nfirst\nbody\n\nsecond body\n</garcon-preambles>\n\n<!-- garcon-preamble-input --> ',
    );
  });

  it('creates and validates a body-free exact sanitation receipt', () => {
    const application = createPreamblePrefix({
      contents: ['private body'],
    });
    expect(application).not.toBeNull();
    expect(application.receipt.codeUnitLength).toBe(application.prefix.length);
    expect(application.receipt).not.toHaveProperty('content');
    expect(application.receipt).not.toHaveProperty('applicationKey');
    expect(parsePreamblePrefixReceipt(application.receipt)).toEqual(application.receipt);
    expect(parsePreamblePrefixReceipt({ ...application.receipt, extra: true })).toBeNull();
    expect(parsePreamblePrefixReceipt({
      ...application.receipt,
      applicationKey: '0'.repeat(64),
    })).toBeNull();
    expect(createPreamblePrefix({
      contents: [],
    })).toBeNull();
  });

  it('hashes exact UTF-16 code units without surrogate replacement collisions', () => {
    const unpairedSurrogate = createPreamblePrefix({ contents: ['\ud800'] });
    const replacementCharacter = createPreamblePrefix({ contents: ['\ufffd'] });

    expect(preamblePrefixSha256('A\ud800\ufffd')).toBe(
      'c5c20e249fb6e2f199df43e7379e58eb6ebff17d73f21d96cf61aa2fba6afaca',
    );
    expect(unpairedSurrogate.prefix.length).toBe(replacementCharacter.prefix.length);
    expect(unpairedSurrogate.receipt.sha256).not.toBe(replacementCharacter.receipt.sha256);
  });
});

describe('script preambles', () => {
  it('preserves source while keeping catalog IDs canonical and content empty', () => {
    const script = 'preamble(name="Example", groups={"default": {"guidance": "Example"}})\n';
    const entry = preamble(TEST_ID_ONE, { script, content: '' });
    expect(normalizePreamblesSnapshot({ revision: 1, preambles: [entry] })?.preambles[0]).toEqual(entry);
    expect(normalizePreamblesSnapshot({ revision: 1, preambles: [{ ...entry, id: TEST_ID_ONE + ':team' }] })).toBeNull();
    for (const change of [{ content: 'body' }, { snippetShortName: 'team' }, { script: ' ' }, { script: 1 }]) {
      expect(normalizePreambleDefinitionInput(definition({ script, content: '', ...change }))).toBeNull();
    }
  });

  it('replaces named groups and leaves the default group implicit', () => {
    expect(preambleSelectionGroup(TEST_ID_ONE)).toBe('default');
    const member = withPreambleSelectionGroup(TEST_ID_ONE, 'member');
    expect(preambleSelectionGroup(member)).toBe('member');
    expect(withPreambleSelectionGroup(member, 'lead')).toBe(TEST_ID_ONE + ':lead');
    expect(withPreambleSelectionGroup(member, 'default')).toBe(TEST_ID_ONE);
  });

  it('owns validated script preview groups and their lists', () => {
    const group = { guidance: 'Guide', signatures: ['run()'], exports: ['run'] };
    const input = { name: 'Example', version: '1', description: 'Demo', groups: { default: group } };
    const preview = normalizeScriptPreamblePreview(input);
    expect(preview).toEqual(input);
    group.guidance = 'Changed';
    group.signatures.length = 0;
    group.exports.length = 0;
    expect(preview.groups.default).toEqual({ guidance: 'Guide', signatures: ['run()'], exports: ['run'] });
    expect(normalizeScriptPreamblePreview({ ...input, groups: { member: group } })).toBeNull();
    for (const invalid of [{ guidance: null }, { exports: [1] }, { signatures: 'run()' }]) {
      expect(normalizeScriptPreamblePreview({
        ...input, groups: { default: { ...group, ...invalid } },
      })).toBeNull();
    }
  });

  it('allows only one implicit default or named group per file', () => {
    const member = TEST_ID_ONE + ':member_1';
    expect(normalizeOrderedPreambleIds([member])).toEqual([member]);
    for (const suffix of ['', ':other', ':default', ':', ':A', ':a:b', ':' + 'a'.repeat(65)]) {
      expect(normalizeOrderedPreambleIds([member, TEST_ID_ONE + suffix])).toBeNull();
      if (suffix && suffix !== ':other') expect(normalizeOrderedPreambleIds([TEST_ID_ONE + suffix])).toBeNull();
    }
  });
});
