import { loadAmpChatMessages } from '../../../../server-agents/amp/src/agents/amp/history-loader.ts';

const raw = await Bun.stdin.json();
process.stdout.write(JSON.stringify(await loadAmpChatMessages(raw)));
