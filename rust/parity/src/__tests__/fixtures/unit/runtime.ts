import { homedir } from 'node:os';

export function runtime(): unknown[] {
  return [Bun.version, Bun.which('bun'), homedir()];
}
