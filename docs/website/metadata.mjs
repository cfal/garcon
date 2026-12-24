import { execFileSync } from 'node:child_process';

export const site = 'https://docs.garconcode.com';
export const repository = 'https://github.com/cfal/garcon';
export const sourceRef = process.env.GARCON_DOCS_REF ?? execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();

if (!/^[a-f0-9]{40}$/.test(sourceRef)) {
  throw new Error('GARCON_DOCS_REF must be a full lowercase Git commit SHA');
}
