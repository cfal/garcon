import { isRecord } from '../../contract/json.js';

export function droppedTranscriptSinkWarnings(
  lines: readonly string[],
  agentId: string,
): Record<string, unknown>[] {
  const warning = `[agent-integration:${agentId}] Dropped a provider event for an unavailable transcript sink`;
  return lines.flatMap<Record<string, unknown>>((line, index) => {
    const offset = line.indexOf(warning);
    if (offset < 0) return [];
    const fields = line.slice(offset + warning.length).trim();
    if (fields === '{') {
      const inspected: string[] = [];
      for (let next = index + 1; next < index + 6; next++) {
        const field = lines[next]?.replace(/^\[(stdout|stderr)\] /, '');
        if (!field?.startsWith('  ')) break;
        inspected.push(field);
      }
      const block = inspected.join('\n');
      return [{
        chatId: /^\s*chatId: "([^"]+)"/m.exec(block)?.[1],
        eventType: /^\s*eventType: "([^"]+)"/m.exec(block)?.[1],
      }];
    }
    const value: unknown = JSON.parse(fields);
    if (!isRecord(value)) throw new Error('Expected transcript sink warning fields');
    return [value];
  });
}
