import { describe, expect, it } from 'bun:test';
import { parseProviderEditorSnapshot } from '../api-providers.js';

const REMOTE = '11111111-1111-4111-8111-111111111111';

function snapshot() {
  return {
    providers: [{
      id: 'synthetic', revision: 4, label: 'Synthetic', templateId: 'custom', createdAt: '', updatedAt: '',
      proxy: { mode: 'inherit' },
      endpoints: [{
        id: 'synthetic_openai', protocol: 'openai-compatible', baseUrl: 'https://example.test/v1',
        capabilities: { chatCompletions: true, responses: false }, defaultModel: 'model',
        models: [{ value: 'model', label: 'Model', supportsImages: false }],
        supportsImages: false, hasApiKey: true, configuredHeaderNames: ['X-Synthetic'], modelDiscovery: 'none',
      }],
    }],
    assignments: { revision: 2, assignments: { local: ['synthetic'], [REMOTE]: [] } },
  };
}

describe('provider editor snapshot', () => {
  it('accepts a complete snapshot and an empty one', () => {
    expect(parseProviderEditorSnapshot(snapshot())).toEqual(snapshot());
    const empty = { providers: [], assignments: { revision: 0, assignments: {} } };
    expect(parseProviderEditorSnapshot(empty)).toEqual(empty);
  });

  it('rejects anything else', () => {
    const partial = [{ success: true }, { providers: [] }, { assignments: { revision: 0, assignments: {} } }];
    for (const value of [null, undefined, [], {}, 'ok', ...partial]) {
      expect(parseProviderEditorSnapshot(value)).toBeNull();
    }
  });

  it.each([
    ['a profile without a revision', (value) => { delete value.providers[0].revision; }],
    ['an invalid profile ID', (value) => { value.providers[0].id = '../x'; }],
    ['an invalid proxy', (value) => { value.providers[0].proxy = null; }],
    ['an unknown template', (value) => { value.providers[0].templateId = 'other'; }],
    ['missing endpoints', (value) => { delete value.providers[0].endpoints; }],
    ['an endpoint without key status', (value) => { delete value.providers[0].endpoints[0].hasApiKey; }],
    ['malformed header names', (value) => { value.providers[0].endpoints[0].configuredHeaderNames = [1]; }],
    ['a malformed model', (value) => { value.providers[0].endpoints[0].models = [{ value: 'model' }]; }],
    ['an unknown protocol', (value) => { value.providers[0].endpoints[0].protocol = 'other'; }],
    ['list assignments', (value) => { value.assignments.assignments = []; }],
    ['an invalid executor ID', (value) => { value.assignments.assignments.other = []; }],
    ['an invalid assigned provider', (value) => { value.assignments.assignments.local = [1]; }],
  ])('rejects %s', (_name, damage) => {
    const value = snapshot();
    damage(value);
    expect(parseProviderEditorSnapshot(value)).toBeNull();
  });
});
