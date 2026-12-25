import path from 'node:path';
import { SERVER_RUNTIME_FILENAME } from './server-runtime.js';

export type RuntimeKind = 'controller' | 'executor';
export type RuntimeSelection = 'auto' | RuntimeKind;

function executorDataDirectory(configDir: string): string {
  return path.join(configDir, 'executor');
}

export function cliRuntimeFile(configDir: string, runtime: RuntimeKind): string {
  return path.join(runtime === 'controller' ? configDir : executorDataDirectory(configDir), SERVER_RUNTIME_FILENAME);
}
