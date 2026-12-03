import { expect, test } from 'bun:test';
import { join, resolve } from 'node:path';
import { parseTicketMutationPayload, type TicketMutationPayload } from '@garcon/common/ticket-commands';
import { ticketActor, ticketInvalid } from '@garcon/common/ticket-validation';
import { unavailableService } from '../../../legacy/server/common/unavailable-service.js';
import { validateTicketInput, TicketDomainError } from '../../../legacy/server/common/ticket-error.js';
import { ticketFingerprint, type TicketCaller } from '../../../legacy/server/controller/tickets/contracts.js';
import { readCases } from '../unit/cases.js';
import { compareUnitOutcome, readComparisonPolicy } from '../unit/comparison.js';
import { encodeOutcome } from '../unit/encode.js';
import type { Json } from '../wildcard.js';

const workspace = resolve(import.meta.dir, '../../..');

async function recorded(crate: string, corpus: string, id: string) {
  const directory = join(workspace, 'crates', `garcon-${crate}`, 'tests', 'cases', corpus);
  const { cases } = await readCases(directory);
  const entry = cases.find((entry) => entry.id === id)!;
  expect(entry).toBeDefined();
  return { entry, policy: await readComparisonPolicy(directory, cases) };
}

function encoded(kind: 'return' | 'throw', value: unknown): Json {
  const outcome = encodeOutcome({ kind, value });
  if (!outcome.ok) throw new Error(`Fixture outcome was not encodable: ${outcome.failure.path}`);
  return outcome.value;
}

test('rejects a reordered parsed ticket input that changes a persisted operation fingerprint', async () => {
  const { entry, policy } = await recorded('contract', 'common/ticket-commands', 'parseTicketMutationPayload#1');
  const payload = parseTicketMutationPayload(entry.args[0]);
  if (payload.action !== 'create') throw new Error('Expected a create fixture');
  const mutant = { ...payload, input: Object.fromEntries(Object.entries(payload.input).reverse()) } as TicketMutationPayload;
  const chatId = '1000000000000001';
  const caller = { authority: { kind: 'chat', chatId }, actor: { kind: 'chat', chatId, provenance: 'observed' },
    owner: { kind: 'chat', chatId } } satisfies TicketCaller;
  expect(ticketFingerprint(mutant, caller)).not.toBe(ticketFingerprint(payload, caller));
  expect(compareUnitOutcome(entry, encoded('return', payload), policy)).toBeNull();
  expect(compareUnitOutcome(entry, encoded('return', mutant), policy)).toMatchObject({ path: '$.input', kind: 'key-order' });
});

test('rejects reordering a parsed actor that changes a persisted operation fingerprint', async () => {
  const { entry, policy } = await recorded('contract', 'common/ticket-validation', 'ticketActor#0');
  const actor = ticketActor(entry.args[0]);
  const reversed = Object.fromEntries(Object.entries(actor).reverse()) as typeof actor;
  const payload = parseTicketMutationPayload({ action: 'close', ticketId: 'G-42', expectedRevision: 3, resolution: 'done' });
  const caller = { actor, authority: { kind: 'principal', mode: 'local', key: 'local' },
    owner: { kind: 'user', ownerKey: 'local' } } satisfies TicketCaller;
  expect(ticketFingerprint(payload, { ...caller, actor: reversed })).not.toBe(ticketFingerprint(payload, caller));
  expect(compareUnitOutcome(entry, encoded('return', actor), policy)).toBeNull();
  expect(compareUnitOutcome(entry, encoded('return', reversed), policy)).toMatchObject({ path: '$', kind: 'key-order' });
});

test('rejects a generic Error that bypasses the ticket validation mapping', async () => {
  const { entry, policy } = await recorded('contract', 'common/ticket-validation', 'ticketInvalid#0');
  const message = String(entry.args[0]);
  const real = () => ticketInvalid(message);
  const generic = () => { throw new Error(message); };
  const outcome = (call: () => never): unknown => {
    try { return call(); } catch (error) { return error; }
  };
  const domain = outcome(() => validateTicketInput(real));
  expect(domain).toBeInstanceOf(TicketDomainError);
  expect(domain).toMatchObject({ code: 'TICKET_VALIDATION_FAILED', status: 400, message });
  expect(outcome(() => validateTicketInput(generic))).not.toBeInstanceOf(TicketDomainError);
  expect(compareUnitOutcome(entry, encoded('throw', outcome(real)), policy)).toBeNull();
  expect(compareUnitOutcome(entry, encoded('throw', outcome(generic)), policy)).toMatchObject({ path: '$.name', kind: 'value' });
});

test('rejects changing the scheduled-prompt startup diagnostic', async () => {
  const { entry, policy } = await recorded('stores', 'scheduled-prompt-store', 'runStoreScript#21');
  expect(compareUnitOutcome(entry, encoded('throw', new Error('Unsupported scheduled-prompts.json version: 5')), policy)).toBeNull();
  expect(compareUnitOutcome(entry, encoded('throw', new Error('unrelated startup failure')), policy))
    .toMatchObject({ path: '$.message', kind: 'value' });
});

test('does not replace a returned executor failure value with a throw', async () => {
  const { entry, policy } = await recorded('base', 'server-common/unavailable-service', 'unavailableService#0');
  const error = unavailableService(String(entry.args[0]));
  expect(compareUnitOutcome(entry, encoded('return', error), policy)).toBeNull();
  expect(compareUnitOutcome(entry, encoded('throw', error), policy)).toMatchObject({
    path: '$', kind: 'type', expected: 'accepted', actual: 'rejected',
  });
  expect(compareUnitOutcome(entry, encoded('return', error), {})).toMatchObject({
    path: '$', kind: 'type', expected: 'rejected', actual: 'accepted',
  });
});
