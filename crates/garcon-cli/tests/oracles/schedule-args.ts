import { parseCliArgs } from '../../../../legacy/cli/args.ts';

export function parseScheduleOptions(args: string[]) {
  return parseCliArgs(['schedule', ...args], { GARCON_CONFIG_DIR: '/synthetic/config' }, '/synthetic/work');
}
