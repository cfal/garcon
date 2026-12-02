import { loadFactoryChatMessages } from '../../../../legacy/server-agents/factory/src/agents/factory/history-loader.ts';

const [, , nativePath] = Bun.argv;
process.stdout.write(JSON.stringify(await loadFactoryChatMessages(nativePath!, undefined, { throwOnError: true })));
