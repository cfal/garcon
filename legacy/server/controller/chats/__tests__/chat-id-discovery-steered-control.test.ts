import { expect, mock, test } from 'bun:test';
import { transcriptViewId } from '../../ledger/contracts.js';
import { ChatIdDiscoveryController } from '../chat-id-discovery-controller.js';

test('a committed user input lifts only the correlated control-run fence in that view', async () => {
  type Options = ConstructorParameters<typeof ChatIdDiscoveryController>[0];
  const deliver = mock<Options['execution']['deliverControlInput']>(async (
    _chat, _content, _view, _run, _signal, onControlRun,
  ) => { onControlRun('control-turn'); });
  const appendNotice = mock<Options['notices']['appendNotice']>();
  const controller = new ChatIdDiscoveryController({
    execution: { deliverControlInput: deliver },
    notices: { appendNotice },
    isEnabled: () => true,
  });
  const chatId = '1000000000000001';
  const viewId = transcriptViewId('view');
  const request = (runId: string | null) => controller.request({
    chatId, viewId, runId, at: '2026-01-01T00:00:00.000Z',
  });
  request('original-turn');
  await Promise.resolve();
  request('control-turn');
  controller.noteUserInput(chatId, transcriptViewId('other-view'));
  request('control-turn');
  request(null);
  controller.noteUserInput(chatId, viewId);
  request(null);
  expect(deliver).toHaveBeenCalledTimes(1);

  request('control-turn');
  await Promise.resolve();
  expect(deliver).toHaveBeenCalledTimes(2);
  expect(appendNotice).toHaveBeenCalledTimes(2);

  controller.discard(chatId);
  request(null);
  expect(deliver).toHaveBeenCalledTimes(3);
});
