import { escapeGarconXmlText, parseGarconCommandEnvelope, GARCON_ENVELOPE_COMMANDS, type GarconEnvelopeCommand } from './garcon-command-envelope.js';
import { isRecord, parseWellFormedJson } from './json.js';

interface GarconCommandIssue {
  readonly command: GarconEnvelopeCommand;
  readonly reason: 'malformed';
  readonly edge: 'leading' | 'trailing';
}

export interface GarconCommandRejection {
  readonly sourceViewId: string;
  readonly sourceOrdinal: number;
  readonly issues: readonly GarconCommandIssue[];
  readonly message: string;
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

export function garconCommandRejectionContent(rejection: GarconCommandRejection): string {
  return `<garcon-command-rejected>\n${escapeGarconXmlText(JSON.stringify(rejection))}\n</garcon-command-rejected>`;
}

export function parseGarconCommandRejection(content: string): GarconCommandRejection | null {
  const envelope = parseGarconCommandEnvelope(content.trim(), 'garcon-command-rejected', []);
  if (!envelope || envelope.selfClosing) return null;
  try {
    const raw = parseWellFormedJson(envelope.body);
    if (!isRecord(raw) || Object.keys(raw).some((key) => !['sourceViewId', 'sourceOrdinal', 'issues', 'message'].includes(key))) return null;
    const { sourceViewId, sourceOrdinal, message, issues: rawIssues } = raw;
    if (typeof sourceViewId !== 'string' || !UUID.test(sourceViewId)) return null;
    if (typeof sourceOrdinal !== 'number' || !Number.isSafeInteger(sourceOrdinal) || sourceOrdinal < 1) return null;
    if (typeof message !== 'string' || !message.trim() || !message.isWellFormed()) return null;
    if (new TextEncoder().encode(message).byteLength > 2048) return null;
    if (!Array.isArray(rawIssues) || rawIssues.length < 1 || rawIssues.length > 2) return null;
    const issues: GarconCommandIssue[] = [];
    for (const issue of rawIssues) {
      if (!isRecord(issue) || Object.keys(issue).some((key) => !['command', 'reason', 'edge'].includes(key))) return null;
      const command = GARCON_ENVELOPE_COMMANDS.find((candidate) => candidate === issue.command);
      if (!command || issue.reason !== 'malformed') return null;
      if (issue.edge !== 'leading' && issue.edge !== 'trailing') return null;
      issues.push({ command, reason: issue.reason, edge: issue.edge });
    }
    return { sourceViewId, sourceOrdinal, issues, message };
  } catch {
    return null;
  }
}
