import { describe, expect, it } from 'bun:test';
import { TRANSCRIPT_EXPORT_CATEGORIES, parseTranscriptExportResponse } from '../chat-export-contracts.ts';

const response = {
  success: true,
  chatId: '1787505989127000',
  format: 'markdown',
  transcriptViewId: 'view-1',
  lastOrdinal: 12,
  generatedAt: '2026-08-23T00:00:00.000Z',
  entryCount: 8,
  totalEntryCount: 12,
  exclusions: ['tool-calls', 'tool-results'],
  omitted: [
    { category: 'tool-calls', count: 2 },
    { category: 'tool-results', count: 2 },
  ],
  document: '# Transcript\n',
};

describe('chat export contracts', () => {
  it('keeps export categories and formats stable', () => {
    expect(parseTranscriptExportResponse({ ...response, format: 'xml' }).format).toBe('xml');
    expect(TRANSCRIPT_EXPORT_CATEGORIES).toEqual([
      'tool-calls',
      'tool-results',
      'reasoning',
      'permissions',
      'diagnostics',
      'handoffs',
    ]);
  });

  it('parses a relationally valid export response', () => {
    expect(parseTranscriptExportResponse(response)).toEqual(response);
  });

  it.each([
    ['reversed', [...response.omitted].reverse()],
    ['duplicate', [response.omitted[0], response.omitted[0]]],
  ])('rejects %s exclusions even when omitted counts match', (_, omitted) => {
    const exclusions = omitted.map(({ category }) => category);
    expect(() => parseTranscriptExportResponse({ ...response, exclusions, omitted }))
      .toThrow('exclusions must be unique and in canonical order');
  });

  it('rejects malformed and relationally inconsistent responses', () => {
    expect(() => parseTranscriptExportResponse({ ...response, success: false })).toThrow();
    expect(() => parseTranscriptExportResponse({ ...response, format: 'json' })).toThrow();
    expect(() => parseTranscriptExportResponse({ ...response, chatId: 'bad' })).toThrow();
    expect(() => parseTranscriptExportResponse({ ...response, exclusions: ['tools'] })).toThrow();
    expect(() => parseTranscriptExportResponse({
      ...response,
      omitted: [{ category: 'tool-calls', count: 4 }],
    })).toThrow();
    expect(() => parseTranscriptExportResponse({ ...response, document: '# Transcript' })).toThrow();
  });
});
