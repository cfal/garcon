import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { sidebar } from '../../docs/website/sidebar.mjs';
import {
  catalogTranslationProblems,
  collapseWhitespace,
  leftoverBoldMarkers,
  manualPageProblems,
  missingInlineCode,
  nestedStrongMarkers,
} from '../../docs/website/scripts/site-checks.ts';

describe('manual site checks', () => {
  test('builds sidebar labels and translations from the manual catalogs', () => {
    const root = new URL('../../docs/website/src/content/i18n/', import.meta.url);
    const read = (locale: string) => JSON.parse(readFileSync(new URL(`${locale}.json`, root), 'utf8')) as Record<string, string>;
    const english = read('en');
    const spanish = read('es');
    const keys = ['start', 'workspace', 'context', 'development', 'agents', 'machines', 'automation', 'operations', 'reference', 'website'];
    expect(sidebar.map(({ label }) => label)).toEqual(keys.map((key) => english[`sidebar.${key}`]));
    expect(sidebar.map(({ translations }) => translations?.es)).toEqual(keys.map((key) => spanish[`sidebar.${key}`]));
  });

  test('reports missing, empty and unexpected manual catalog keys', () => {
    expect(
      catalogTranslationProblems(
        { kept: 'Keep', lost: 'Lost', blank: 'Blank' },
        { kept: 'Mantener', blank: ' ', extra: 'Extra' },
      ),
    ).toEqual(['missing lost', 'empty blank', 'unexpected extra']);
  });

  test('reports untranslated titles, descriptions and long paragraphs', () => {
    const english = {
      title: 'Git and worktrees',
      description: 'Review diffs and history and manage worktrees.',
      paragraphs: [
        'This paragraph is long enough to be checked as prose text.',
        'Short paragraph.',
      ],
    };
    expect(manualPageProblems(english, english)).toEqual([
      'title and description match English',
      'paragraph matches English: This paragraph is long enough to be checked as prose text.',
    ]);
    expect(
      manualPageProblems(english, {
        title: 'Git y árboles de trabajo',
        description: 'Revisa diferencias e historial y gestiona árboles de trabajo.',
        paragraphs: ['Este párrafo es suficientemente largo para comprobarse como texto.'],
      }),
    ).toEqual([]);
    expect(
      manualPageProblems(english, {
        title: 'Git y árboles de trabajo',
        description: 'Revisa diferencias e historial y gestiona árboles de trabajo.',
        paragraphs: ['Short paragraph.'],
      }),
    ).toEqual([]);
  });

  test('compares inline code with collapsed whitespace', () => {
    expect(collapseWhitespace('const value = foo(\n  bar\n);')).toBe('const value = foo( bar );');
    expect(
      missingInlineCode(
        ['const value = foo(\n  bar\n);', 'other()'],
        ['const value = foo( bar );', 'other()'],
      ),
    ).toEqual([]);
    expect(missingInlineCode(['missing()'], ['present()'])).toEqual(['missing()']);
  });

  test('reports bold markers left in page text outside code', () => {
    const html = '<html><body><p>Hello ** broken world</p><pre>**code**</pre><p><code>**inline**</code> tail **x</p></body></html>';
    const markers = leftoverBoldMarkers(html);
    expect(markers).toHaveLength(2);
    expect(markers[0]).toContain('** broken');
    expect(markers[1]).toContain('**x');
    expect(leftoverBoldMarkers('<html><body><p><code>**inline**</code></p></body></html>')).toEqual([]);
  });

  test('reports nested strong elements left by paired bold markers', () => {
    expect(nestedStrongMarkers('<html><body><p><strong>甲（乙）<strong>丙</strong>丁</strong></p></body></html>')).toEqual(['丙']);
    expect(nestedStrongMarkers('<html><body><p><strong>甲（乙）</strong>丙<strong>丁</strong></p></body></html>')).toEqual([]);
  });
});
