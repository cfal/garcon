import { SteerFileContext } from '../../../../legacy/server/controller/commands/steer-file-context.ts';

export async function steerFileContextTrace(scenario: string) {
  const calls: unknown[] = [];
  const release = Promise.withResolvers<void>();
  const context = new SteerFileContext({
    async resolve(content, path, executor, options) {
      calls.push([content, path, executor, Boolean(options?.signal && !options.signal.aborted)]);
      if (scenario === 'error' || scenario === 'or-typed') throw new Error('synthetic file error');
      if (scenario === 'capacity' || scenario === 'one-per-chat') await release.promise;
      return `resolved: ${content}`;
    },
  });
  const input = (chatId: string, content: string, noPath = false) => ({
    chatId, content, projectPath: noPath ? undefined : '/project', executorId: 'remote', clientRequestId: 'steer-request',
  });
  let result: unknown;
  if (scenario === 'capacity' || scenario === 'one-per-chat') {
    const count = scenario === 'capacity' ? 8 : 1;
    const pending = Array.from({ length: count }, (_, index) => context.resolve(input(`chat-${index}`, `input-${index}`)));
    const repeat = await context.resolve(input(scenario === 'capacity' ? 'overflow' : 'chat-0', 'typed fallback'));
    release.resolve();
    result = [repeat, await Promise.all(pending), await context.resolve(input('chat-0', 'next input'))];
  } else if (scenario === 'or-typed') {
    result = await context.resolveOrTyped(input('chat', 'raw input'));
  } else {
    try {
      result = await context.resolve(input('chat', 'raw input', scenario === 'missing-path'));
    } catch (error) {
      if (!(error instanceof Error)) throw error;
      result = { error: error.message };
    }
  }
  return { result, calls };
}
