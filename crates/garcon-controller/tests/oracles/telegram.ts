import { TelegramNotifier } from '../../../../legacy/server/controller/notifications/telegram.ts';

type Input =
  | { kind: 'send'; token: string; chatId: string; text: string; html?: true }
  | { kind: 'identity'; token: string; override?: string }
  | { kind: 'resolve'; token: string; code: string; offset: number | null; timeout: number }
  | { kind: 'configuration'; token: string; replacements: string[] };

type Reply = { status: number; body: string } | { status: number; json: unknown } | { error: string };

export async function telegram(input: Input, reply: Reply) {
  const originalFetch = globalThis.fetch;
  const requests: unknown[] = [];
  globalThis.fetch = Object.assign(async (url: Parameters<typeof fetch>[0], options?: RequestInit) => {
    requests.push({
      url: String(url),
      method: options?.method,
      contentType: new Headers(options?.headers).get('content-type'),
      body: options?.body,
      shortTimeout: options?.signal instanceof AbortSignal,
    });
    if ('error' in reply) throw new Error(reply.error);
    return new Response('json' in reply ? JSON.stringify(reply.json) : reply.body, { status: reply.status });
  }, { preconnect: originalFetch.preconnect });
  try {
    const notifier = new TelegramNotifier(input.token);
    switch (input.kind) {
      case 'send':
        return { value: await notifier.send(input.chatId, input.text, input.html ? 'HTML' : undefined), requests };
      case 'identity':
        return { value: await notifier.getBotIdentity(input.override), requests };
      case 'resolve':
        return { value: await notifier.resolveRecipientLink(input.code, input.offset, input.timeout), requests };
      case 'configuration': {
        const value = [notifier.isConfigured];
        for (const token of input.replacements) {
          notifier.setBotToken(token);
          value.push(notifier.isConfigured);
        }
        return { value, requests };
      }
    }
  } catch (failure) {
    return { error: { name: (failure as Error).name, message: (failure as Error).message }, requests };
  } finally {
    globalThis.fetch = originalFetch;
  }
}
