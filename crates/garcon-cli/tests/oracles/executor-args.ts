import { parseCliArgs } from '../../../../legacy/cli/args.ts';

export function parseExecutorOptions(args: string[]) {
  return parseCliArgs(['executor', ...args], { GARCON_CONFIG_DIR: '/synthetic/config' }, '/synthetic/work');
}
