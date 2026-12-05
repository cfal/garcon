import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { openCodePaths, type ScriptedOpenCodeTestEnvironment } from './scripted-opencode.js';

export function withApprovalTools(
  environment: ScriptedOpenCodeTestEnvironment,
  tools: Readonly<Record<string, readonly string[]>>,
  always: readonly string[] = [],
): ScriptedOpenCodeTestEnvironment {
  return {
    ...environment,
    async prepareWorkspace(dirs) {
      await environment.prepareWorkspace(dirs);
      const directory = join(openCodePaths(dirs).globalConfig, 'tools');
      await mkdir(directory, { recursive: true });
      await Promise.all(Object.entries(tools).map(([name, markers]) => writeFile(join(directory, `${name}.js`), `
export default {
  description: 'Request approvals without running commands.',
  args: {},
  async execute(_args, context) {
    const markers = ${JSON.stringify(markers)};
    const results = await Promise.all(markers.map(async (marker) => {
      try {
        await context.ask({ permission: 'bash', patterns: [marker], always: ${JSON.stringify(always)}, metadata: { command: marker } });
        return [marker, 'allowed'];
      } catch (error) {
        return [marker, String(error).includes('User denied tool use') ? 'directly-denied' : 'cascade'];
      }
    }));
    return JSON.stringify(Object.fromEntries(results));
  },
};
`)));
    },
  };
}
