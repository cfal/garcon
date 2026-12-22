import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { IntegrationDirectories } from './integration-fixture.js';
import { CLAUDE_BINARY } from './live-claude.js';
import { waitForPersistedChat } from './persisted-chat.js';
import { shellQuote } from './shell-quote.js';

export interface ClaudeSessionLaunch {
  readonly resume: string | null;
  readonly session: string | null;
  readonly at: string | null;
  readonly fork: boolean;
}

export type ClaudeTranscriptEntry = Record<string, unknown>;

export function persistedAgentSessionId(directories: IntegrationDirectories, chatId: string): Promise<string> {
  return waitForPersistedChat({
    directories,
    chatId,
    timeoutMessage: `Chat ${chatId} did not persist its agent session.`,
    select: (chat) => typeof chat.agentSessionId === 'string' && chat.agentSessionId.length > 0
      ? chat.agentSessionId
      : null,
  });
}

export function relocatedClaudeProfile(
  serverEnvironment: Record<string, string>,
  options?: { failForksWithoutMarker?: boolean },
) {
  let directory = '';
  let flagsLog = '';
  let forkMarker = '';
  return {
    get directory(): string {
      return directory;
    },
    get forkMarker(): string {
      return forkMarker;
    },
    async install(home: string): Promise<void> {
      directory = join(home, 'claude-relocated-profile');
      flagsLog = join(home, 'claude-relocated-profile.launches.log');
      forkMarker = join(home, 'claude-fork-retry.marker');
      const wrapper = join(home, 'claude-relocated-profile-wrapper');
      const forkGate = options?.failForksWithoutMarker
        ? [
            'case " $flags " in',
            '  *" --fork-session "*)',
            `    if [ ! -f ${shellQuote(forkMarker)} ]; then`,
            "      printf '%s\\n' 'synthetic fork CLI startup failure' >&2",
            '      exit 23',
            '    fi',
            '    ;;',
            'esac',
          ]
        : [];
      await mkdir(directory, { recursive: true });
      await writeFile(wrapper, [
        '#!/bin/sh',
        `export CLAUDE_CONFIG_DIR=${shellQuote(directory)}`,
        "flags=''",
        'for arg; do',
        '  case "$arg" in',
        '    --resume=*|--resume-session-at=*|--fork-session|--session-id=*) flags="$flags $arg" ;;',
        '  esac',
        'done',
        `[ -n "$flags" ] && printf '%s\\n' "\${flags# }" >> ${shellQuote(flagsLog)}`,
        ...forkGate,
        `exec ${shellQuote(CLAUDE_BINARY)} "$@"`,
        '',
      ].join('\n'), { mode: 0o700 });
      serverEnvironment.CLAUDE_BINARY = wrapper;
    },
    async launches(): Promise<ClaudeSessionLaunch[]> {
      return (await readFile(flagsLog, 'utf8')).split('\n').filter(Boolean).map(line => {
        const launch: { resume: string | null; session: string | null; at: string | null; fork: boolean } = {
          resume: null, session: null, at: null, fork: false,
        };
        for (const flag of line.split(' ')) {
          if (flag === '--fork-session') launch.fork = true;
          else if (flag.startsWith('--resume-session-at=')) launch.at = flag.slice('--resume-session-at='.length);
          else if (flag.startsWith('--resume=')) launch.resume = flag.slice('--resume='.length);
          else if (flag.startsWith('--session-id=')) launch.session = flag.slice('--session-id='.length);
        }
        return launch;
      });
    },
    async transcript(sessionId: string): Promise<ClaudeTranscriptEntry[]> {
      const projects = join(directory, 'projects');
      for (const project of await readdir(projects)) {
        const text = await readFile(join(projects, project, `${sessionId}.jsonl`), 'utf8').catch(() => null);
        if (text !== null) {
          return text.split('\n').filter(Boolean).map(line => JSON.parse(line) as ClaudeTranscriptEntry);
        }
      }
      throw new Error(`The relocated Claude profile has no transcript for session ${sessionId}.`);
    },
  };
}

export function conversationalRows(entries: readonly ClaudeTranscriptEntry[]): string[] {
  return entries
    .filter((entry) => entry.type === 'user' || entry.type === 'assistant')
    .map((entry) => entryText(entry.message));
}

function entryText(message: unknown): string {
  const content = (message as { content?: unknown } | null | undefined)?.content;
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .filter((block) => typeof block === 'object' && block !== null && (block as { type?: unknown }).type === 'text')
    .map((block) => String((block as { text?: unknown }).text))
    .join('\n');
}
