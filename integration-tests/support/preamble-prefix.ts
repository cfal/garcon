export interface PreamblePrefixReceipt {
  readonly format: 'preamble-v1';
  readonly codeUnitLength: number;
  readonly sha256: string;
}

const PREAMBLE_INPUT_BOUNDARY = '<!-- garcon-preamble-input --> ';

export function renderPreamblePrefix(contents: readonly string[]): string {
  if (contents.length === 0) return '';
  return [
    '<garcon-preambles version="1">',
    contents.join('\n\n'),
    `</garcon-preambles>\n\n${PREAMBLE_INPUT_BOUNDARY}`,
  ].join('\n');
}
