export interface ManualPageContent {
  readonly title: string;
  readonly description: string;
  readonly paragraphs: readonly string[];
}

export function collapseWhitespace(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

export function missingFrom(expected: readonly string[], actual: readonly string[]): string[] {
  const remaining = [...actual];
  return expected.filter((value) => {
    const index = remaining.indexOf(value);
    if (index !== -1) remaining.splice(index, 1);
    return index === -1;
  });
}

export function manualPageProblems(english: ManualPageContent, translated: ManualPageContent): string[] {
  const problems: string[] = [];
  const summary = ({ title, description }: ManualPageContent) => collapseWhitespace(`${title}\n${description}`);
  if (summary(english) === summary(translated)) {
    problems.push('title and description match English');
  }
  const longParagraphs = new Set(
    english.paragraphs.map(collapseWhitespace).filter((paragraph) => paragraph.split(' ').length >= 8),
  );
  const copied = translated.paragraphs.map(collapseWhitespace).find((paragraph) => longParagraphs.has(paragraph));
  if (copied) problems.push(`paragraph matches English: ${copied.slice(0, 80)}`);
  return problems;
}

export function collectText(rewriter: HTMLRewriter, selector: string): string[] {
  const texts: string[] = [];
  rewriter.on(selector, {
    element() { texts.push(''); },
    text(chunk) { texts[texts.length - 1] += chunk.text; },
  });
  return texts;
}

export function boldProblems(html: string): string[] {
  const rewriter = new HTMLRewriter();
  const nested = collectText(rewriter, 'strong strong');
  let codeDepth = 0;
  let text = '';
  rewriter
    .on('pre, code, script, style', {
      element(element) {
        codeDepth += 1;
        element.onEndTag(() => { codeDepth -= 1; });
      },
    })
    .on('body', { text(chunk) { if (codeDepth === 0) text += chunk.text; } })
    .transform(html);
  return [
    ...Array.from(text.matchAll(/[^*]{0,40}\*\*[^*]{0,40}/g), ([snippet]) => `unrendered ** in text: ${collapseWhitespace(snippet)}`),
    ...nested.filter((snippet) => snippet.trim()).map((snippet) => `nested <strong> in text: ${collapseWhitespace(snippet)}`),
  ];
}
