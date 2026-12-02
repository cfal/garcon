import { parseCliArgs } from '../../../../legacy/cli/args.ts';

export function parseTicketOptions(args: string[]) {
  return parseCliArgs(['ticket', ...args], { GARCON_CONFIG_DIR: '/synthetic/config' }, '/synthetic/work');
}
