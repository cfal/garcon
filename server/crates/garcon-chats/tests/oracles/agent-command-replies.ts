import { AgentCommandRejections } from '../../../../legacy/server/controller/chats/agent-command-rejections.ts';
import { AgentCommandReplies } from '../../../../legacy/server/controller/chats/agent-command-replies.ts';
import { DEFAULT_REMOTE_FEATURE_SETTINGS } from '../../../../../common/settings.ts';
import { KeyedPromiseLock } from '../../../../legacy/server/common/keyed-lock.ts';

const { source, issues, detail } = await Bun.stdin.json();
const events: unknown[] = [];
const context = {
  registry: { getChat: () => ({}) },
  notices: {
    existingCurrentView: () => ({ viewId: source.viewId }),
    appendNotice: (chatId: string, viewId: string, notice: { title: string; content: string; detail: unknown }) => {
      events.push({ chatId, viewId, title: notice.title, content: notice.content, detail: notice.detail });
    },
  },
  execution: {
    async deliverServerControlInput(chatId: string, { content, transcriptViewId, receipt }: { content: string; transcriptViewId: string; receipt: unknown }) {
      events.push({ chatId, content, transcriptViewId, receipt });
      return 'delivered';
    },
    async queueServerControlInput(chatId: string, { content, transcriptViewId, receipt }: { content: string; transcriptViewId: string; receipt: unknown }) {
      events.push({ chatId, content, transcriptViewId, receipt });
      return 'queued';
    },
  },
  chatMutationLock: new KeyedPromiseLock(),
};

if (issues) {
  const controller = new AgentCommandRejections({
    ...context,
    getSettings: () => ({ ...DEFAULT_REMOTE_FEATURE_SETTINGS.agentCommands, tickets: false }),
  });
  controller.reject(source, issues);
  await new Promise<void>((resolve) => setImmediate(resolve));
  controller.shutdown();
} else {
  const replies = new AgentCommandReplies(context);
  const recorded = replies.record(source, detail);
  if (recorded) await replies.deliver(source, recorded, new AbortController().signal);
  replies.shutdown();
}
process.stdout.write(JSON.stringify(events));
