import {
  renderScheduledPrompt,
  renderScheduledChatTitle,
  scheduledPromptFitsRenderedLimit,
  type ScheduledPrompt,
  type ScheduledPromptRunOutcome,
} from '../../../../../common/scheduled-prompts.js';
import type { ChatIdAllocator } from '../chats/chat-id-allocator.js';
import type { ChatCommandService } from '../commands/chat-command-service.js';
import type { ScheduledChatStartInput } from '../commands/command-support.js';
import { runtimeTemplateValues } from '../../../../../common/template-tokens.js';

export interface ScheduledPromptDispatchOutcome {
  outcome: Exclude<ScheduledPromptRunOutcome, 'missed' | 'failed'>;
  chatId: string;
  message: string;
}

export class ScheduledPromptDispatcher {
  constructor(
    private readonly deps: {
      commands: Pick<ChatCommandService, 'submitScheduledStart' | 'submitScheduledExistingChat'>;
      chatIds: Pick<ChatIdAllocator, 'allocate'>;
      now?: () => Date;
    },
  ) {}

  async dispatch(scheduledPrompt: ScheduledPrompt, scheduledFor: string): Promise<ScheduledPromptDispatchOutcome> {
    const at = (this.deps.now ?? (() => new Date()))();
    const requestId = `scheduled:${scheduledPrompt.id}:${scheduledFor}`;
    const messageId = `scheduled-message:${scheduledPrompt.id}:${scheduledFor}`;
    const fitsRenderedLimit = scheduledPrompt.target.type === 'existing-chat'
      ? scheduledPromptFitsRenderedLimit(scheduledPrompt.prompt, scheduledPrompt.target.chatId)
      : scheduledPromptFitsRenderedLimit(scheduledPrompt.prompt);
    if (!fitsRenderedLimit) {
      throw new Error('Scheduled prompt exceeds the maximum length after variable expansion');
    }
    if (scheduledPrompt.target.type === 'existing-chat') {
      const outcome = await this.deps.commands.submitScheduledExistingChat({
        chatId: scheduledPrompt.target.chatId,
        command: renderScheduledPrompt(scheduledPrompt.prompt, runtimeTemplateValues(scheduledPrompt.target.chatId, at)),
        busyBehavior: scheduledPrompt.target.busyBehavior,
        ...(scheduledPrompt.target.expectedSelection === undefined ? {} : {
          expectedSelection: scheduledPrompt.target.expectedSelection,
        }),
        clientRequestId: requestId,
        clientMessageId: messageId,
      });
      if (outcome.type === 'queued') {
        return {
          outcome: 'queued',
          chatId: outcome.chatId,
          message: `Prompt queued for busy chat ${outcome.chatId}.`,
        };
      }
      if (outcome.type === 'skipped-busy') {
        return {
          outcome: 'skipped-busy',
          chatId: outcome.chatId,
          message: `Prompt skipped because chat ${outcome.chatId} was busy.`,
        };
      }
      return { outcome: 'sent', chatId: outcome.chatId, message: `Prompt sent to chat ${outcome.chatId}.` };
    }

    const chatId = this.deps.chatIds.allocate();
    const values = runtimeTemplateValues(chatId, at);
    const startInput: ScheduledChatStartInput = {
      chatId,
      clientRequestId: requestId,
      clientMessageId: messageId,
      agentId: scheduledPrompt.target.agentId,
      executorId: scheduledPrompt.target.executorId,
      projectPath: scheduledPrompt.target.projectPath,
      command: renderScheduledPrompt(scheduledPrompt.prompt, values),
      ...(scheduledPrompt.target.chatTitleTemplate === undefined ? {} : {
        title: renderScheduledChatTitle(scheduledPrompt.target.chatTitleTemplate, values),
      }),
      model: scheduledPrompt.target.model,
      apiProviderId: scheduledPrompt.target.apiProviderId,
      modelEndpointId: scheduledPrompt.target.modelEndpointId,
      modelProtocol: scheduledPrompt.target.modelProtocol,
      permissionMode: scheduledPrompt.target.permissionMode,
      thinkingMode: scheduledPrompt.target.thinkingMode,
      agentSettingsById: scheduledPrompt.target.agentSettingsById,
      tags: scheduledPrompt.target.tags,
    };
    if (scheduledPrompt.target.preambleChoice.mode === 'explicit') {
      startInput.orderedPreambleIds = [...scheduledPrompt.target.preambleChoice.orderedPreambleIds];
    }
    const result = await this.deps.commands.submitScheduledStart(startInput);
    if (result.chatId !== chatId) {
      throw new Error('Scheduled chat start did not return the allocated chat ID');
    }
    return {
      outcome: 'created-chat',
      chatId: result.chatId,
      message: `Prompt executed successfully; created chat ${result.chatId}.`,
    };
  }
}
