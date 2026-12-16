import { existsSync } from 'node:fs';
import { chromium } from 'playwright';
import type { BrowserStreamServerMessage } from '../../contract/browser.js';
import type { PrimaryWsServerMessage } from '../../contract/ws-protocol.js';

function browserExecutable(): string | undefined {
  const configured = process.env.GARCON_TEST_BROWSER_EXECUTABLE;
  if (configured) return configured;
  const playwright = chromium.executablePath();
  return existsSync(playwright) ? playwright : undefined;
}

export const browserExecutablePath = browserExecutable();

export function browserEnvironment(): Record<string, string> {
  return {
    GARCON_BROWSER_EXECUTABLE: browserExecutablePath ?? '',
    GARCON_LOG_LEVEL: 'debug',
    GARCON_BROWSER_NO_SANDBOX: '1',
    ...(process.env.LD_LIBRARY_PATH ? { LD_LIBRARY_PATH: process.env.LD_LIBRARY_PATH } : {}),
    ...(process.env.FONTCONFIG_FILE ? { FONTCONFIG_FILE: process.env.FONTCONFIG_FILE } : {}),
  };
}

export type BrowserMessage<K extends BrowserStreamServerMessage['type']> = Extract<BrowserStreamServerMessage, { type: K }>;

export function browserEvent<K extends BrowserStreamServerMessage['type']>(
  type: K,
  matches: (message: BrowserMessage<K>) => boolean,
) {
  return (message: PrimaryWsServerMessage): message is BrowserMessage<K> =>
    message.type === type && matches(message as BrowserMessage<K>);
}
