import { createInterface } from 'node:readline';
import { codexAssistantMessage, FakeCodexModel } from '../../../../../integration-tests/support/fake-codex-model.js';

const model = FakeCodexModel.start();
const input = createInterface({ input: process.stdin });
try {
  const lines = input[Symbol.asyncIterator]();
  const command = lines.next();
  const held = model.scriptHeldTurnMatching(
    'original Codex turn',
    request => request.lastUserText === 'Synthetic prompt.',
    [codexAssistantMessage('Synthetic retained Codex reply')],
  );
  console.log(`${model.baseUrl}/v1`);
  await Promise.race([
    held.requested.then(() => console.log('held')),
    command.then(() => { throw new Error('Input closed before Codex entered the model hold'); }),
  ]);
  try {
    const release = await command;
    if (release.done || release.value !== 'release') throw new Error('Expected a model release');
  } finally {
    held.release();
  }
  const settle = await lines.next();
  if (settle.done || settle.value !== 'settled') throw new Error('Expected the retained turn terminal');
  model.assertSettled();
} finally {
  input.close();
  model.stop();
}
