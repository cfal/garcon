import { join } from 'node:path';

export const PINNED_AGENT_BIN_DIR = join(import.meta.dir, '../node_modules/.bin');
export const CODEX_BINARY = join(PINNED_AGENT_BIN_DIR, 'codex');
export const PI_BINARY = join(PINNED_AGENT_BIN_DIR, 'pi');
