import { describe, expect, it } from 'bun:test';
import { AssistantMessage, ThinkingMessage, UserMessage } from '../chat-types.ts';
import { GARCON_ENVELOPE_COMMANDS } from '../garcon-command-envelope.js';
import { parseChatId } from '../chat-id.ts';
import {
  GARCON_GET_CHAT_ID,
  GARCON_MESSAGE_BODY_MAX_BYTES,
  extractGarconCommands,
  garconMessageContent,
  parseGarconMessage,
} from '../garcon-commands.ts';

const AT = '2026-08-28T00:00:00.000Z';
const FIRST = parseChatId('1787974832309199');

function send(to, hideSender, body = 'message') {
  return `<garcon-send-message to="${to}" hide-sender="${hideSender}">\n${body}\n</garcon-send-message>`;
}

describe('Garcon edge commands', () => {
  it('leaves Python, script control results and child results untouched', () => {
    for (const content of [
      '<garcon-script>return chat_id()</garcon-script>',
      `<garcon-script>\nreturn "${GARCON_GET_CHAT_ID}"\n</garcon-script>`,
      `<garcon-script-result>\n${JSON.stringify({ value: GARCON_GET_CHAT_ID })}\n</garcon-script-result>`,
      `<garcon-child-result>\n${JSON.stringify({ output: { text: send(FIRST, false) } })}\n</garcon-child-result>`,
    ]) {
      expect(extractGarconCommands(new AssistantMessage(AT, content))).toBeNull();
      expect(extractGarconCommands(new UserMessage(AT, content))).toBeNull();
      expect(parseGarconMessage(content)).toBeNull();
    }
  });

  it('extracts chat-ID commands from either physical edge', () => {
    expect(extractGarconCommands(new AssistantMessage(
      AT,
      `${GARCON_GET_CHAT_ID}\nanswer`,
    ))).toEqual({
      message: new AssistantMessage(AT, 'answer'),
      commands: [{ type: 'get-chat-id' }],
    });
    expect(extractGarconCommands(new AssistantMessage(
      AT,
      `answer\n${GARCON_GET_CHAT_ID}`,
    ))).toEqual({
      message: new AssistantMessage(AT, 'answer'),
      commands: [{ type: 'get-chat-id' }],
    });
    expect(extractGarconCommands(new AssistantMessage(AT, GARCON_GET_CHAT_ID)))
      .toEqual({ message: null, commands: [{ type: 'get-chat-id' }] });
    expect(extractGarconCommands(new AssistantMessage(
      AT,
      `${GARCON_GET_CHAT_ID}\n\n`,
    ))).toEqual({ message: null, commands: [{ type: 'get-chat-id' }] });
    expect(extractGarconCommands(new AssistantMessage(
      AT,
      `answer\n${GARCON_GET_CHAT_ID}\n`,
    ))).toEqual({
      message: new AssistantMessage(AT, 'answer'),
      commands: [{ type: 'get-chat-id' }],
    });
    expect(extractGarconCommands(new AssistantMessage(
      AT,
      `${GARCON_GET_CHAT_ID}\nanswer  `,
    ))).toEqual({
      message: new AssistantMessage(AT, 'answer  '),
      commands: [{ type: 'get-chat-id' }],
    });
  });

  it('does not consume commands in prose, leading whitespace, or non-assistant rows', () => {
    for (const content of [
      `Explanation ${GARCON_GET_CHAT_ID}`,
      ` ${GARCON_GET_CHAT_ID}`,
      '<garcon-get-chat-id/>',
      '<GARCON-GET-CHAT-ID />',
      `Example: ${send(FIRST, false)}`,
    ]) {
      expect(extractGarconCommands(new AssistantMessage(AT, content))).toBeNull();
    }
    expect(extractGarconCommands(new ThinkingMessage(AT, GARCON_GET_CHAT_ID))).toBeNull();
    expect(extractGarconCommands(new UserMessage(AT, GARCON_GET_CHAT_ID))).toBeNull();
  });

  it('keeps the exact leading marker adjacent to text and strips only edge markers', () => {
    const content = `${GARCON_GET_CHAT_ID}answer\n${GARCON_GET_CHAT_ID}\nmore\r\n${GARCON_GET_CHAT_ID}\n${GARCON_GET_CHAT_ID}  `;
    expect(extractGarconCommands(new AssistantMessage(AT, content))).toEqual({
      message: new AssistantMessage(AT, `answer\n${GARCON_GET_CHAT_ID}\nmore`),
      commands: [{ type: 'get-chat-id' }, { type: 'get-chat-id' }, { type: 'get-chat-id' }],
    });
  });

  it('preserves retired actions as text between independent identity requests', () => {
    const actions = [
      send(FIRST, false),
      '<garcon-start-agent ref="task">Inspect.</garcon-start-agent>',
      `<garcon-resume-agent ref="task" chat-id="${FIRST}">Continue.</garcon-resume-agent>`,
      `<garcon-stop-agent chat-id="${FIRST}" />`,
      '<garcon-schedule in="1m" />',
      '<garcon-ticket-list />',
      '<garcon-ticket-create ref="new">{"title":"Synthetic"}</garcon-ticket-create>',
    ];
    for (const action of actions) {
      expect(extractGarconCommands(new AssistantMessage(AT, action))).toBeNull();
      expect(extractGarconCommands(new AssistantMessage(AT, `answer\n${action}`))).toBeNull();
    }
    const body = actions.join('\n');
    expect(extractGarconCommands(new AssistantMessage(AT, `${GARCON_GET_CHAT_ID}\n${body}\n${GARCON_GET_CHAT_ID}`))).toEqual({
      message: new AssistantMessage(AT, body),
      commands: [{ type: 'get-chat-id' }, { type: 'get-chat-id' }],
    });
  });

  it.each(GARCON_ENVELOPE_COMMANDS)('shields identity markers inside retained %s markup', (family) => {
    const open = `<garcon-${family}`;
    const close = `</garcon-${family}>`;
    for (const prefix of ['', 'Answer\n']) {
      for (const unclosed of [
        open,
        `${open}>`,
        `${open} broken="`,
        `${open} broken="${close}">`,
        `${open}\n<garcon-schedule in="1m" />`,
        `${open}>\n${open}>nested${close}`,
        `${open}>\n<!-- ${close} -->`,
        `${open}>\n<![CDATA[${close}]]>`,
        `${open}>\n<?example ${close} ?>`,
      ]) {
        const content = `${prefix}${unclosed}\n${GARCON_GET_CHAT_ID}`;
        expect(extractGarconCommands(new AssistantMessage(AT, content))).toBeNull();
        expect(extractGarconCommands(new AssistantMessage(AT, `${GARCON_GET_CHAT_ID}\n${content}`))).toEqual({
          message: new AssistantMessage(AT, content),
          commands: [{ type: 'get-chat-id' }],
        });
      }
      const closed = `${prefix}${open}>\n${GARCON_GET_CHAT_ID}\n${close}`;
      expect(extractGarconCommands(new AssistantMessage(AT, closed))).toBeNull();
      expect(extractGarconCommands(new AssistantMessage(AT, `${closed}\n${GARCON_GET_CHAT_ID}`))).toEqual({
        message: new AssistantMessage(AT, closed),
        commands: [{ type: 'get-chat-id' }],
      });
    }
  });

  it('recovers after a balanced outer closer but never after an unterminated attribute', () => {
    for (const family of GARCON_ENVELOPE_COMMANDS) {
      const rest = `\n<garcon-schedule in="1m" />\n</garcon-${family}>`;
      const open = `<garcon-${family}`;
      const closed = open + rest;
      expect(extractGarconCommands(new AssistantMessage(AT, `${closed}\n${GARCON_GET_CHAT_ID}`))).toEqual({
        message: new AssistantMessage(AT, closed),
        commands: [{ type: 'get-chat-id' }],
      });
      expect(extractGarconCommands(new AssistantMessage(AT, `${open} broken="${rest}\n${GARCON_GET_CHAT_ID}`))).toBeNull();
    }
  });

  it('keeps an ambiguous prompt closer from exposing an identity request', () => {
    for (const family of ['start-agent', 'resume-agent']) {
      const close = `</garcon-${family}>`;
      const content = `<garcon-${family}>Example ${close}\n<garcon-schedule />\n${close}\n${GARCON_GET_CHAT_ID}`;
      expect(extractGarconCommands(new AssistantMessage(AT, content))).toBeNull();
    }
  });

  it('scans long retained prompt chains and comparison-heavy prose without rescanning suffixes', () => {
    const command = '<garcon-start-agent ref="task">Synthetic.</garcon-start-agent>';
    const prose = "Compare a<b. It doesn't work. ".repeat(64_000);
    const body = `${(command + '\n').repeat(4_000)}${prose}\n${command}`;
    const started = performance.now();
    const result = extractGarconCommands(new AssistantMessage(AT, `${body}\n${GARCON_GET_CHAT_ID}`));
    expect(result.message.content).toBe(body);
    expect(result.commands).toEqual([{ type: 'get-chat-id' }]);
    expect(performance.now() - started).toBeLessThan(1_500);
  });

  it('respects Markdown fences in retained markup and mixed line endings', () => {
    for (const fence of ['~~~', '```', '   ~~~~']) {
      const open = `<garcon-start-agent>\r\n${fence}xml\n</garcon-start-agent>`;
      expect(extractGarconCommands(new AssistantMessage(AT, `${open}\n${GARCON_GET_CHAT_ID}`))).toBeNull();
      const closed = `${open}\n${fence}`;
      expect(extractGarconCommands(new AssistantMessage(AT, `${closed}\r\n${GARCON_GET_CHAT_ID}`))).toEqual({
        message: new AssistantMessage(AT, closed),
        commands: [{ type: 'get-chat-id' }],
      });
    }
  });
});

describe('Garcon received-message envelope', () => {
  it('round-trips visible and hidden senders', () => {
    const visible = garconMessageContent(FIRST, 'message\nbody');
    expect(visible).toBe(
      `<garcon-message from="${FIRST}">\nmessage\nbody\n</garcon-message>`,
    );
    expect(parseGarconMessage(visible)).toEqual({ fromChatId: FIRST, body: 'message\nbody' });

    const hidden = garconMessageContent(null, 'message');
    expect(hidden).toBe('<garcon-message>\nmessage\n</garcon-message>');
    expect(parseGarconMessage(hidden)).toEqual({ fromChatId: null, body: 'message' });
  });

  it('bounds inbound UTF-8 bytes and preserves body whitespace', () => {
    const body = 'é'.repeat(GARCON_MESSAGE_BODY_MAX_BYTES / 2);
    expect(parseGarconMessage(garconMessageContent(null, body))).toEqual({ fromChatId: null, body });
    for (const invalid of [body + 'x', '\ud800', ' \t ']) {
      expect(parseGarconMessage(garconMessageContent(FIRST, invalid))).toBeNull();
    }
    expect(parseGarconMessage('<garcon-message>\r\n  body  \r\n</garcon-message>')?.body).toBe('  body  ');
  });

  it('rejects noncanonical envelopes', () => {
    for (const content of [
      `<garcon-message from="invalid">message</garcon-message>`,
      `<garcon-message from="${FIRST}" extra="x">message</garcon-message>`,
      '<garcon-message></garcon-message>',
      'prefix <garcon-message>message</garcon-message>',
      '<garcon-message>message</garcon-message> suffix',
    ]) {
      expect(parseGarconMessage(content)).toBeNull();
    }
  });
});
