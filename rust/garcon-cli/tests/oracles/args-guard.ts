import { isAbsolute } from 'node:path';

export function hasAbsoluteCwd(value: unknown): boolean {
  return typeof value === 'string' && isAbsolute(value);
}
