import { describe, expect, it } from 'bun:test';
import {
  FxInstallSkillToolUseMessage, FxMonitorToolUseMessage, FxShellToolUseMessage,
  FxSubagentToolUseMessage, FxVisionToolUseMessage, PermissionRequestMessage,
  isToolUseMessage, parseChatMessage,
} from '../chat-types';
import { projectToolUseSummary, renderTranscriptSeed } from '../transcript-seed';

const calls = () => [
  new FxShellToolUseMessage('', 'shell', 'interact', 'shell-1', 'next\n', 250, false),
  new FxMonitorToolUseMessage('', 'monitor', 'start', 'printf watch', 'Synthetic watch', 'monitor-1'),
  new FxSubagentToolUseMessage('', 'subagent', 'message', 'reviewer', ['reviewer'], 'Inspect',
    'Stay focused', 'every_turn', 'synthetic-model', 'low', 'review'),
  new FxVisionToolUseMessage('', 'vision', 'Compare images', [1, 2], ['images/a.png']),
  new FxInstallSkillToolUseMessage('', 'install', 'example/synthetic@skill', 'skill'),
];

describe('fx tool contracts', () => {
  it('round-trips every explicit variant and nested permission requests', () => {
    for (const message of [...calls(), new PermissionRequestMessage('', 'permission-fx', calls()[2])]) {
      const parsed = parseChatMessage(JSON.parse(JSON.stringify(message)));
      expect(parsed).toEqual(message);
      expect(parsed).toBeInstanceOf(message.constructor);
      if (message.type.endsWith('-tool-use')) expect(isToolUseMessage(parsed)).toBe(true);
    }
  });

  it('pins FxVision shared serialization key order', () => {
    const parsed = parseChatMessage(JSON.parse(JSON.stringify(calls()[3])));
    expect(JSON.stringify(parsed)).toBe(
      '{"timestamp":"","toolId":"vision","imageIds":[1,2],"paths":["images/a.png"],"focus":"Compare images","type":"fx-vision-tool-use"}',
    );
  });

  it.each([
    { type: 'fx-shell-tool-use', action: 'interact' },
    { type: 'fx-shell-tool-use', action: 'run', sessionId: 'shell-1' },
    { type: 'fx-monitor-tool-use', action: 'watch' },
    { type: 'fx-subagent-tool-use', action: 'spawn' },
    { type: 'fx-vision-tool-use', imageIds: [1] },
    { type: 'fx-install-skill-tool-use', skill: 'skill' },
  ])('rejects malformed explicit calls: $type', data => {
    expect(parseChatMessage({ ...data, timestamp: '', toolId: 'invalid' })).toBeNull();
  });

  it('carries meaningful native arguments into seed summaries', () => {
    const expected = ['interact shell-1', 'Synthetic watch', 'reviewer', 'Compare images', 'example/synthetic@skill'];
    for (const [index, message] of calls().entries()) {
      expect(projectToolUseSummary(message).text).toBe(expected[index]);
      expect(renderTranscriptSeed([message])).toContain(expected[index]);
    }
    expect(projectToolUseSummary(new FxMonitorToolUseMessage('', 'list', 'list')).text).toBe('list');
    expect(projectToolUseSummary(new FxSubagentToolUseMessage('', 'wait', 'wait')).text).toBe('wait');
  });
});
