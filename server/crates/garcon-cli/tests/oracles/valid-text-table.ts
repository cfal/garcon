const strings = (value: unknown): value is string[] => Array.isArray(value)
  && value.every((entry) => typeof entry === 'string');

export function isTextTableHeaders(value: unknown): boolean {
  return strings(value);
}

export function isTextTableRows(value: unknown): boolean {
  return Array.isArray(value) && value.every(strings);
}
