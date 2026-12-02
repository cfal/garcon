// Probe processes append one JSON record per line while tests poll the file, so
// the segment after the last newline may be a record that is still being written.
export function completeJsonLines<T>(text: string): T[] {
  const lines = text.split('\n');
  lines.pop();
  return lines.filter(Boolean).map((line) => JSON.parse(line) as T);
}
