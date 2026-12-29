export interface ManualPageContent {
  readonly title: string;
  readonly description: string;
  readonly paragraphs: readonly string[];
}

export function collapseWhitespace(text: string): string {
  return text.replace(/\s+/g, ' ').trim();
}

function wordCount(text: string): number {
  return text.trim().split(/\s+/).filter(Boolean).length;
}

export function catalogTranslationProblems(
  english: Readonly<Record<string, unknown>>,
  translated: Readonly<Record<string, unknown>>,
): string[] {
  const problems: string[] = [];
  for (const key of Object.keys(english)) {
    if (!(key in translated)) {
      problems.push(`missing ${key}`);
      continue;
    }
    const value = translated[key];
    if (typeof value !== 'string' || !value.trim()) problems.push(`empty ${key}`);
  }
  for (const key of Object.keys(translated)) {
    if (!(key in english)) problems.push(`unexpected ${key}`);
  }
  return problems;
}

export function manualPageProblems(
  english: ManualPageContent,
  translated: ManualPageContent,
): string[] {
  const problems: string[] = [];
  const title = collapseWhitespace(english.title);
  const description = collapseWhitespace(english.description);
  if (
    (title || description)
    && title === collapseWhitespace(translated.title)
    && description === collapseWhitespace(translated.description)
  ) {
    problems.push('title and description match English');
  }
  const englishParagraphs = new Set(
    english.paragraphs.map(collapseWhitespace).filter((paragraph) => wordCount(paragraph) >= 8),
  );
  for (const paragraph of translated.paragraphs.map(collapseWhitespace)) {
    if (wordCount(paragraph) >= 8 && englishParagraphs.has(paragraph)) {
      problems.push(`paragraph matches English: ${paragraph.slice(0, 80)}`);
      break;
    }
  }
  return problems;
}

export function missingInlineCode(
  english: readonly string[],
  translated: readonly string[],
): string[] {
  const remaining = translated.map(collapseWhitespace);
  return english.map(collapseWhitespace).filter((code) => {
    const index = remaining.indexOf(code);
    if (index === -1) return true;
    remaining.splice(index, 1);
    return false;
  });
}

export function leftoverBoldMarkers(html: string): string[] {
  let codeDepth = 0;
  let text = '';
  new HTMLRewriter()
    .on('pre, code, script, style', {
      element(element) {
        codeDepth += 1;
        element.onEndTag(() => { codeDepth -= 1; });
      },
    })
    .on('body', {
      text(chunk) {
        if (codeDepth === 0) text += chunk.text;
      },
    })
    .transform(html);
  const snippets: string[] = [];
  for (let index = text.indexOf('**'); index !== -1; index = text.indexOf('**', index + 2)) {
    snippets.push(text.slice(Math.max(0, index - 40), index + 42).replace(/\s+/g, ' ').trim());
  }
  return snippets;
}

export function nestedStrongMarkers(html: string): string[] {
  let depth = 0;
  let nested = '';
  const snippets: string[] = [];
  new HTMLRewriter()
    .on('strong', {
      element(element) {
        depth += 1;
        element.onEndTag(() => {
          depth -= 1;
          if (depth === 1 && nested.trim()) {
            snippets.push(collapseWhitespace(nested));
            nested = '';
          }
        });
      },
    })
    .on('body', {
      text(chunk) {
        if (depth >= 2) nested += chunk.text;
      },
    })
    .transform(html);
  return snippets;
}
