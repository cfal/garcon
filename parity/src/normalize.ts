import { createHash } from 'node:crypto';
import type { CapturedBody, Capture } from './capture.js';
import type { StartedServer } from './environment.js';
import { dayPattern, DAY_MS, dayName } from './placeholders.js';
import type { Json } from './wildcard.js';

export interface Normalization {
  carried?: ReadonlyArray<readonly [string, string]>;
  days?: ReadonlyArray<readonly [string, string]>;
  fixed?: ReadonlyArray<string | number>;
  clock?: Date;
}

export type NameUuid = (id: string) => string;
export type DiskNormalizer = (value: Json, nameUuid: NameUuid) => Json;

export function uuidNumbering(): NameUuid {
  const names = new Map<string, string>();
  return (id) => {
    const key = id.toLowerCase();
    let name = names.get(key);
    if (name === undefined) {
      name = `{{uuid${names.size + 1}}}`;
      names.set(key, name);
    }
    return name;
  };
}

export const anyUuid: NameUuid = () => '{{uuid}}';

interface Context {
  pairs: ReadonlyArray<readonly [string, string]>;
  nameUuid: NameUuid;
  days: ReadonlyArray<readonly [RegExp, string]>;
  shield?: RegExp;
  epochs?: { now: number; fixed: ReadonlySet<number> };
}

export type ServerValues = Pick<StartedServer, 'dirs' | 'origin' | 'port' | 'token' | 'credentials' | 'fixture'>;

function replacements(server: ServerValues, carried: Normalization['carried']): ReadonlyArray<readonly [string, string]> {
  const pairs: ReadonlyArray<readonly [string, string]> = [
    ...server.fixture,
    ...(carried ?? []),
    [server.dirs.configDir, '{{configDir}}'],
    [server.dirs.workspaceDir, '{{workspaceDir}}'],
    [server.dirs.projectDir, '{{projectDir}}'],
    [server.dirs.homeDir, '{{homeDir}}'],
    [server.dirs.root, '{{root}}'],
    [server.origin, '{{origin}}'],
    [server.origin.replace('127.0.0.1', 'localhost'), '{{origin}}'],
    [`:${server.port}`, ':{{port}}'],
    [server.token, '{{token}}'],
    [server.credentials.password, '{{password}}'],
  ];
  return pairs.filter(([from]) => from.length > 0).sort((left, right) => right[0].length - left[0].length);
}

const UUID_PATTERN = /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi;
const CREDENTIAL_FILE_GENERATION = /(?<=\bcredentials\/v1\/[a-z-]+\/)[0-9a-f]{64}(?=\.json\b)/g;
export const CREDENTIAL_GENERATION = /^[0-9a-f]{64}$/;
const VOLATILE_FORMATS: Array<[RegExp, string]> = [
  [/\beyJ[\w-]+\.eyJ[\w-]+\.[\w-]+/g, '{{jwt}}'],
  [/\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})/g, '{{timestamp}}'],
  [/\b\d{8}T\d{9}Z-[0-9a-f]{8}\b/g, '{{timestamp}}-{{random}}'],
];

export function volatileValues(text: string): string[] {
  return [...VOLATILE_FORMATS.map(([pattern]) => pattern), UUID_PATTERN]
    .flatMap((pattern) => [...text.matchAll(pattern)].map((match) => match[0]));
}

const SLOT_START = String.fromCharCode(0xE000);
const SLOT_END = String.fromCharCode(0xE001);
const SET_ASIDE = new RegExp(`${SLOT_START}(\\d+)${SLOT_END}`, 'g');
const FIRST_EPOCH_MILLISECOND = 1e12;
const PAST_LAST_EPOCH_MILLISECOND = 1e13;

function contextOf(extra: Normalization, nameUuid: NameUuid): Context {
  const fixed = [...new Set(extra.fixed ?? [])];
  const texts = fixed.filter((value): value is string => typeof value === 'string');
  return {
    pairs: extra.carried ?? [],
    nameUuid,
    days: (extra.days ?? []).map(([day, placeholder]) => [dayPattern(day), placeholder]),
    ...(texts.length > 0 ? { shield: new RegExp(texts.map((text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'g') } : {}),
    ...(extra.clock ? { epochs: { now: extra.clock.getTime(), fixed: new Set(fixed.filter((value): value is number => typeof value === 'number')) } } : {}),
  };
}

function normalizeString(value: string, { pairs, days, shield, nameUuid }: Context): string {
  const setAside: string[] = [];
  const text = shield ? value.replace(shield, (fixed) => {
    setAside.push(fixed);
    return `${SLOT_START}${setAside.length - 1}${SLOT_END}`;
  }) : value;
  const replaced = pairs.reduce(
    (current, [from, to]) => (current.includes(from) ? current.replaceAll(from, to) : current),
    text,
  );
  const volatile = VOLATILE_FORMATS
    .reduce((current, [pattern, placeholder]) => current.replace(pattern, placeholder), replaced)
    .replace(UUID_PATTERN, (id) => nameUuid(id))
    .replace(CREDENTIAL_FILE_GENERATION, (generation) => nameUuid(generation));
  const normalized = days.reduce((current, [pattern, placeholder]) => current.replace(pattern, placeholder), volatile);
  return setAside.length > 0 ? normalized.replace(SET_ASIDE, (_slot, index: string) => setAside[Number(index)]!) : normalized;
}

function normalizeEntry(key: string, item: Json, context: Context): Json {
  if (typeof item !== 'string') return normalizeJson(item, context);
  if (key === 'pricingAsOf' && /^\d{4}-\d{2}-\d{2}$/.test(item)) return item;
  if (key === 'generation' && CREDENTIAL_GENERATION.test(item)) return context.nameUuid(item);
  return normalizeString(item, context);
}

function normalizeJson(value: Json, context: Context): Json {
  if (typeof value === 'string') return normalizeString(value, context);
  if (typeof value === 'number') {
    if (Number.isSafeInteger(value) && value >= 1e15) {
      const run = context.pairs.find(([id, name]) => id === String(value) && name.endsWith('.body.run.runId}}'));
      if (run) return run[1];
    }
    const { epochs } = context;
    if (epochs && Number.isInteger(value) && value >= FIRST_EPOCH_MILLISECOND && value < PAST_LAST_EPOCH_MILLISECOND
      && !epochs.fixed.has(value)) {
      return dayName(Math.round((value - epochs.now) / DAY_MS));
    }
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => normalizeJson(item, context));
  if (value && typeof value === 'object') {
    const unnumbered = { ...context, nameUuid: anyUuid };
    return Object.fromEntries(Object.entries(value)
      .map(([key, item]) => [normalizeString(key, unnumbered), key, item] as const)
      .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
      .map(([, key, item]) => [
        normalizeString(key, context),
        normalizeEntry(key, item, context),
      ]));
  }
  return value;
}

function textDigest(text: string): Json {
  const bytes = Buffer.from(text, 'utf8');
  return { kind: 'text-digest', sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
}

function normalizeCapturedBody(body: CapturedBody, context: Context): Json {
  if (body.kind === 'large-text') return textDigest(normalizeString(body.value, context));
  return normalizeJson(body, context);
}

export function normalizeCapture(capture: Capture, server: ServerValues, extra: Normalization = {}): Json {
  const context = contextOf({ ...extra, carried: replacements(server, extra.carried) }, uuidNumbering());
  const { rawHeaders: _rawHeaders, ...rest } = capture;
  if (!('body' in rest)) return normalizeJson(rest as unknown as Json, context);
  const { body, ...exchange } = rest;
  return { body: normalizeCapturedBody(body, context), ...normalizeJson(exchange as unknown as Json, context) as Record<string, Json> };
}

export function normalizeBody(body: CapturedBody, extra: Normalization = {}): Json {
  return normalizeCapturedBody(body, contextOf(extra, uuidNumbering()));
}

export function normalizeValue(value: Json, extra: Normalization = {}): Json {
  return normalizeJson(value, contextOf(extra, uuidNumbering()));
}

export function diskNormalizer(server: ServerValues, extra: Normalization = {}): DiskNormalizer {
  const context = contextOf({ ...extra, carried: replacements(server, extra.carried) }, anyUuid);
  return (value, nameUuid) => normalizeJson(value, { ...context, nameUuid });
}
