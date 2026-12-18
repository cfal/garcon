import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { openCodePaths, type ScriptedOpenCodeTestEnvironment } from './scripted-opencode.js';

export function withApprovalTools(
  environment: ScriptedOpenCodeTestEnvironment,
  tools: Readonly<Record<string, readonly string[]>>,
  always: readonly string[] = [],
  action = 'shell',
): ScriptedOpenCodeTestEnvironment {
  return {
    ...environment,
    async prepareWorkspace(dirs) {
      await environment.prepareWorkspace(dirs);
      const directory = join(openCodePaths(dirs).globalConfig, 'plugins');
      await mkdir(directory, { recursive: true });
      await Promise.all(Object.entries(tools).map(([name, markers]) => writeFile(join(directory, `${name}.js`), `
export default {
  id: '${name}',
  async setup(ctx) {
    await ctx.tool.transform(editor => editor.add({
      name: '${name}',
      description: 'Request approvals without running commands.',
      options: { codemode: false },
      input: { type: 'object', properties: {} },
      async execute(_args, { sessionID, messageID, id, agent }) {
        const markers = ${JSON.stringify(markers)};
        const results = await Promise.all(markers.map(async (marker) => {
          try {
            await ctx.permission.assert({
              sessionID, agent, action: '${action}', resources: [marker], save: ${JSON.stringify(always)},
              source: { type: 'tool', messageID, id }, metadata: { command: marker },
            });
            return [marker, 'allowed'];
          } catch (error) {
            return [marker, String(error)];
          }
        }));
        return { content: JSON.stringify(Object.fromEntries(results)) };
      },
    }));
  },
};
`)));
    },
  };
}
