import { describe, expect, test } from 'bun:test';
import { boldProblems, manualPageProblems, missingFrom } from '../../docs/website/scripts/site-checks.ts';

describe('manual site checks', () => {
  test('reports untranslated titles, descriptions and long paragraphs', () => {
    const english = {
      title: 'Git and worktrees',
      description: 'Review diffs and history and manage worktrees.',
      paragraphs: ['This paragraph is long enough\n to be checked as prose text.', 'Short paragraph.'],
    };
    expect(manualPageProblems(english, { ...english, description: `${english.description} `.replace(' ', '  ') })).toEqual([
      'title and description match English',
      'paragraph matches English: This paragraph is long enough to be checked as prose text.',
    ]);
    expect(manualPageProblems(english, {
      title: english.title,
      description: 'Revisa diferencias e historial y gestiona árboles de trabajo.',
      paragraphs: ['Este párrafo es suficientemente largo para comprobarse como texto.', 'Short paragraph.'],
    })).toEqual([]);
  });

  test('counts repeated values when comparing pages', () => {
    expect(missingFrom(['a', 'a', 'b'], ['b', 'a', 'c'])).toEqual(['a']);
  });

  test('reports bold markers left in page text outside code', () => {
    expect(boldProblems(
      '<body><p>Hello ** broken world</p><pre>**code**</pre><p><code>**inline**</code> tail **x</p></body>',
    )).toEqual(['unrendered ** in text: Hello ** broken world tail', 'unrendered ** in text: **x']);
  });

  test('reports nested strong elements left by paired bold markers', () => {
    expect(boldProblems('<body><p><strong>甲（乙）<strong>丙</strong>丁</strong></p></body>')).toEqual(['nested <strong> in text: 丙']);
    expect(boldProblems('<body><p><strong>甲（乙）</strong>丙<strong>丁</strong></p></body>')).toEqual([]);
  });
});
