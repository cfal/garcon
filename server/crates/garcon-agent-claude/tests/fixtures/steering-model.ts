import { createInterface } from 'node:readline';
import { claudeModelInputText, claudeText, claudeToolUse, FakeClaudeModel, type ClaudeScriptedBlock } from '../../../../../integration-tests/support/fake-claude-model.ts';

const model = FakeClaudeModel.start();
const gates = new Map<string, ReturnType<typeof Promise.withResolvers<void>>>();
const requested = new Map<string, Promise<unknown>>();
function gate(name: string) {
  const existing = gates.get(name);
  if (existing) return existing;
  const created = Promise.withResolvers<void>();
  gates.set(name, created);
  return created;
}

function scriptPeer(inline: boolean) {
  const peer = 'Synthetic peer update';
  model.scriptTurn([claudeToolUse('toolu_fork', 'Agent', {
    subagent_type: 'fork', description: 'Synthetic fork', prompt: 'Synthetic child directive',
  })]);
  for (let index = 0; index < 5; index += 1) {
    model.scriptTurn(async (request) => {
      const messages = JSON.stringify(request.body.messages);
      if (messages.includes('<fork-boilerplate>')) {
        if (!messages.includes('toolu_peer')) {
          await gate('child').promise;
          return [claudeToolUse('toolu_peer', 'SendMessage', {
            to: 'main', message: peer, summary: 'Synthetic update',
          })];
        }
        gate('peer-delivered').resolve();
        await gate('report').promise;
        return [claudeText('Synthetic child report')];
      }
      if (inline && !messages.includes('toolu_parent_gate')) {
        return [claudeText('Synthetic parent launched'), claudeToolUse('toolu_parent_gate', 'Bash', {
          command: 'while [ ! -f peer-release ] && [ -d "$PWD" ]; do sleep 0.05; done',
        })];
      }
      return [claudeText(request.lastUserText.includes('<task-notification>')
        ? 'Synthetic parent settled' : inline || request.lastUserText.includes(peer)
          ? 'Synthetic parent peer reply' : 'Synthetic parent launched')];
    });
  }
}

const emit = (value: unknown) => process.stdout.write(JSON.stringify(value) + '\n');
emit({ baseUrl: model.baseUrl });
try {
  for await (const line of createInterface({ input: process.stdin })) {
    const input = JSON.parse(line) as {
      op: string; blocks?: ClaudeScriptedBlock[]; name?: string; inline?: boolean;
    };
    switch (input.op) {
      case 'script': model.scriptTurn(input.blocks!); emit(null); break;
      case 'hold': {
        const held = model.scriptHeldTurn(input.blocks!);
        const name = input.name!;
        requested.set(name, held.requested);
        void gate(name).promise.then(held.release);
        emit(null);
        break;
      }
      case 'requested': emit(await requested.get(input.name!)); break;
      case 'release': gate(input.name!).resolve(); emit(null); break;
      case 'wait': await gate(input.name!).promise; emit(null); break;
      case 'peer': scriptPeer(input.inline === true); emit(null); break;
      case 'immediate':
        model.scriptTurn((request) => {
          if (claudeModelInputText(request).includes('<task-notification>')) {
            return [claudeText('Synthetic immediate settled')];
          }
          model.scriptTurn([claudeText('Synthetic immediate settled')]);
          return [claudeText('Synthetic immediate launched')];
        });
        emit(null);
        break;
      case 'requests':
        emit(model.requests().map((request) => ({
          ...request, inputText: claudeModelInputText(request),
        })));
        break;
      case 'settled': model.assertSettled(); emit(null); break;
      default: throw new Error(`Unknown model fixture operation: ${input.op}`);
    }
  }
} finally {
  for (const pending of gates.values()) pending.resolve();
  model.stop();
}
