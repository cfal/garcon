import { createHash } from 'node:crypto';
import type { CapturedBody, Capture } from './capture.js';
import type { StartedServer } from './environment.js';
import { dayPattern, DAY_MS, dayName } from './placeholders.js';
import { fixtureAliasReplacer, type FixtureTraceAlias } from './trace-literals.js';
import type { Json } from './wildcard.js';

export interface Normalization {
  // `[value, placeholder]`: values the scenario took from earlier responses,
  // which later responses must show under the same placeholder.
  carried?: ReadonlyArray<readonly [string, string]>;
  fixtureAliases?: readonly FixtureTraceAlias[];
  // `[day, placeholder]`: the clock-relative days the scenario names.
  days?: ReadonlyArray<readonly [string, string]>;
  // Values the scenario itself fixed, in a seed, a path, or a request body.
  // They compare as written, although they look like a timestamp or an
  // identifier the server made.
  fixed?: ReadonlyArray<string | number>;
  // The run's clock. A number that holds a day in epoch milliseconds then
  // shows that day's placeholder, as a timestamp shows the run's own day.
  clock?: Date;
}

type ReplaceUuid = (value: string) => string | undefined;
export type DiskNormalizer = (value: Json, replaceUuid?: ReplaceUuid) => Json;

interface Context {
  pairs: ReadonlyArray<readonly [string, string]>;
  replaceFixtureAliases?: (text: string) => string;
  replaceUuid?: ReplaceUuid;
  days: ReadonlyArray<readonly [RegExp, string]>;
  // Matches any fixed text, which is set aside while the rest is normalized.
  shield?: RegExp;
  // The run's clock in milliseconds, and the numbers the scenario fixed,
  // which are not read as days.
  epochs?: { now: number; fixed: ReadonlySet<number> };
}

// The values of one server start: its directories, its origin and port, and
// the credentials and fixture values the harness gave it.
export type ServerValues = Pick<StartedServer, 'dirs' | 'origin' | 'port' | 'token' | 'credentials' | 'fixture'>;

// Replaces values that belong to one server start (temporary directories, the
// listening port, the session token) with stable placeholders, so a recording
// made on one machine replays on another.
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
  // A server without an account has no token or password to look for; an
  // empty value would match between every two characters.
  return pairs.filter(([from]) => from.length > 0).sort((left, right) => right[0].length - left[0].length);
}

// Values whose format is part of the contract but whose content changes with
// the clock or a random source, like rust-anything's built-in normalizers.
// Keeping a placeholder still checks that a value of that kind is present.
const UUID_PATTERN = /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi;
const VOLATILE_FORMATS: Array<[RegExp, string]> = [
  [/\beyJ[\w-]+\.eyJ[\w-]+\.[\w-]+/g, '{{jwt}}'],
  [/\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})/g, '{{timestamp}}'],
  // A backup the server writes before it migrates a store is named by the
  // time and a random suffix.
  [/\b\d{8}T\d{9}Z-[0-9a-f]{8}\b/g, '{{timestamp}}-{{random}}'],
  [UUID_PATTERN, '{{uuid}}'],
];

// The values of a volatile format that a text holds.
export function volatileValues(text: string): string[] {
  return VOLATILE_FORMATS.flatMap(([pattern]) => [...text.matchAll(pattern)].map((match) => match[0]));
}

// A fixed text is set aside while the rest of its string is normalized, in a
// slot of two private-use characters that no server writes.
const SLOT_START = String.fromCharCode(0xE000);
const SLOT_END = String.fromCharCode(0xE001);
const SET_ASIDE = new RegExp(`${SLOT_START}(\\d+)${SLOT_END}`, 'g');
// Epoch milliseconds of the years 2001 to 2286.
const FIRST_EPOCH_MILLISECOND = 1e12;
const PAST_LAST_EPOCH_MILLISECOND = 1e13;

function contextOf(extra: Normalization): Context {
  const fixed = [...new Set(extra.fixed ?? [])];
  const texts = fixed.filter((value): value is string => typeof value === 'string');
  return {
    pairs: extra.carried ?? [],
    ...(extra.fixtureAliases?.length ? { replaceFixtureAliases: fixtureAliasReplacer(extra.fixtureAliases) } : {}),
    days: (extra.days ?? []).map(([day, placeholder]) => [dayPattern(day), placeholder]),
    ...(texts.length > 0 ? { shield: new RegExp(texts.map((text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('|'), 'g') } : {}),
    ...(extra.clock ? { epochs: { now: extra.clock.getTime(), fixed: new Set(fixed.filter((value): value is number => typeof value === 'number')) } } : {}),
  };
}

function normalizeString(value: string, { pairs, days, shield, replaceFixtureAliases, replaceUuid }: Context): string {
  const setAside: string[] = [];
  const text = shield ? value.replace(shield, (fixed) => {
    setAside.push(fixed);
    return `${SLOT_START}${setAside.length - 1}${SLOT_END}`;
  }) : value;
  const replaced = pairs.reduce(
    (current, [from, to]) => (current.includes(from) ? current.replaceAll(from, to) : current),
    replaceFixtureAliases?.(text) ?? text,
  );
  const volatile = VOLATILE_FORMATS.reduce((current, [pattern, placeholder]) => pattern === UUID_PATTERN && replaceUuid
    ? current.replace(pattern, (id) => replaceUuid(id) ?? placeholder)
    : current.replace(pattern, placeholder), replaced);
  // Days come last, so the date of an ISO timestamp is already a placeholder.
  const normalized = days.reduce((current, [pattern, placeholder]) => current.replace(pattern, placeholder), volatile);
  return setAside.length > 0 ? normalized.replace(SET_ASIDE, (_slot, index: string) => setAside[Number(index)]!) : normalized;
}

function normalizeJson(value: Json, context: Context): Json {
  if (typeof value === 'string') return normalizeString(value, context);
  if (typeof value === 'number') {
    const { epochs } = context;
    if (epochs && Number.isInteger(value) && value >= FIRST_EPOCH_MILLISECOND && value < PAST_LAST_EPOCH_MILLISECOND
      && !epochs.fixed.has(value)) {
      return dayName(Math.round((value - epochs.now) / DAY_MS));
    }
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => normalizeJson(item, context));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [normalizeString(key, context), normalizeJson(item, context)]));
  }
  return value;
}

// A body too large to record is kept as the digest and the byte length of its
// normalized text. Hashing the text as sent would differ whenever the body
// holds a value of the server start, and the digest would become a wildcard
// that compares nothing.
function textDigest(text: string): Json {
  const bytes = Buffer.from(text, 'utf8');
  return { kind: 'text-digest', sha256: createHash('sha256').update(bytes).digest('hex'), length: bytes.length };
}

export function normalizeCapture(capture: Capture, server: ServerValues, extra: Normalization = {}): Json {
  const normalization = { ...extra, carried: replacements(server, extra.carried) };
  if ('body' in capture) {
    const { body, rawHeaders: _rawHeaders, ...rest } = capture;
    return { ...normalizeValue(rest as unknown as Json, normalization) as Record<string, Json>, body: normalizeBody(body, normalization) };
  }
  const { rawHeaders: _rawHeaders, ...rest } = capture;
  return normalizeValue(rest as unknown as Json, normalization);
}

export function normalizeBody(body: CapturedBody, extra: Normalization = {}): Json {
  if (body.kind === 'large-text') return textDigest(normalizeValue(body.value, extra) as string);
  return normalizeValue(body, extra);
}

export function normalizeValue(value: Json, extra: Normalization = {}): Json {
  return normalizeJson(value, contextOf(extra));
}

// Normalizes what the server wrote to disk, under the same values of the start
// as its responses: a path it was given, and every identifier a step named or
// a response made. Built once for a directory, which holds many values.
export function diskNormalizer(server: ServerValues, extra: Normalization = {}): DiskNormalizer {
  const context = contextOf({ ...extra, carried: replacements(server, extra.carried) });
  return (value, replaceUuid) => normalizeJson(value, replaceUuid ? { ...context, replaceUuid } : context);
}
