import { Buffer } from 'node:buffer';
import { UserMessage } from '../../../../../common/chat-types.ts';
import { stableJsonStringify } from '../../../../../common/json.ts';
import { parseJsonBody } from '../../../../legacy/server/common/http-body.ts';
import { decodeLedgerRow } from '../../../../legacy/server/controller/ledger/codec.ts';
import { transcriptViewId } from '../../../../legacy/server/controller/ledger/contracts.ts';
import { inputDetail } from '../../../../legacy/server/controller/ledger/input-submission.ts';
import { encodeDrafts, materializeRows } from '../../../../legacy/server/controller/ledger/staging-views.ts';
import { withJsonBody } from '../../../../legacy/server/controller/lib/json-route.ts';
import { ExecutorRpc } from '../../../../legacy/server/remote/transport/rpc.ts';
import { SessionTransport } from '../../../../legacy/server/remote/transport/session-transport.ts';
import type { Body } from './generate-json-boundary-cases.ts';

const url = new URL('http://localhost/fixture');
const timestamp = '2026-11-28T09:00:00.000Z';
const echo = withJsonBody((value) => Response.json(value));

function bytes(body: Body): Buffer {
  return Buffer.concat(body.parts.map((part) => typeof part === 'string' ? Buffer.from(part)
    : 'repeat' in part ? Buffer.from(part.repeat.repeat(part.times)) : Buffer.from(part.hex, 'hex')));
}

function request(body: Body): Request {
  const payload = bytes(body);
  const chunks = [...new Set((body.cuts ?? []).filter((cut) => cut > 0 && cut < payload.length))].sort((a, b) => a - b);
  const stream = new ReadableStream({
    start(controller) {
      let start = 0;
      for (const end of [...chunks, payload.length]) {
        controller.enqueue(payload.subarray(start, end));
        start = end;
      }
      controller.close();
    },
  });
  return new Request(url, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: body.cuts ? stream : payload,
  });
}

export async function httpJsonBoundary(_label: string, body: Body) {
  const response = await echo(request(body), url);
  return { status: response.status, body: await response.text() };
}

export function rpcJsonBoundary(_label: string, body: Body) {
  let rejected: Error | undefined;
  let wire: string | undefined;
  const transport = new SessionTransport('fixture-session', 'fixture-peer', (error) => { rejected = error; });
  const channel = transport.attach({ send() {}, close() {} });
  const rpc = new ExecutorRpc(transport);
  rpc.onProducer((frame) => { wire = JSON.stringify(frame); });
  try {
    channel.receive(bytes(body).toString('utf8'));
    if (rejected) return { error: rejected.message };
    if (wire === undefined) throw new Error('Expected the producer frame to reach the receiver');
    return { wire };
  } finally {
    transport.close();
  }
}

export function storedLedgerBoundary(_label: string, body: Body) {
  try {
    const row = decodeLedgerRow({
      view_id: 'fixture-view', ordinal: 1, at: timestamp,
      kind: 'notice', client_message_id: null, payload_json: bytes(body).toString('utf8'),
    });
    if (row.kind !== 'notice') throw new Error('Expected a notice row');
    return { wire: JSON.stringify(row.detail) };
  } catch (error) {
    if (!(error instanceof Error)) throw error;
    return { name: error.name, error: error.message };
  }
}

type AttachmentFixture = {
  content: string;
  data: string;
  name: string;
  mimeType?: string;
  at?: string;
  id?: string;
};

export async function stagedAttachmentBoundary(_label: string, body: Body) {
  const fixture = await parseJsonBody(request(body)) as AttachmentFixture;
  const { content, data, name, mimeType = 'image/png', at = timestamp, id = 'client' } = fixture;
  const detail = inputDetail({
    message: new UserMessage(timestamp, content, [{ data, name, mimeType }]),
    attachments: [{ kind: 'image', data, name, mimeType }],
    clientMessageId: id,
    steer: false,
  });
  try {
    const rows = encodeDrafts([{ kind: 'user-input', at, detail }]);
    return {
      payload: rows[0]!.payloadJson,
      materialized: stableJsonStringify(materializeRows(transcriptViewId('fixture-view'), rows, 1)[0]),
    };
  } catch (error) {
    if (!(error instanceof Error)) throw error;
    return { name: error.name, error: error.message };
  }
}
