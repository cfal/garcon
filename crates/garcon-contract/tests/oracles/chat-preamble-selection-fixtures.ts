import { parsePreambleSelectionPreviewRequest } from '../../../../contract/chat-preamble-selection-contracts.ts';


const base = { executorId: '22222222-2222-4222-8222-222222222222', agentId: 'codex', tags: ['service'], projectPath: '/synthetic' };
for (const input of [base, { ...base, orderedPreambleIds: [] }]) {
  console.log(JSON.stringify({ input, expected: JSON.stringify(parsePreambleSelectionPreviewRequest(input)) }));
}
