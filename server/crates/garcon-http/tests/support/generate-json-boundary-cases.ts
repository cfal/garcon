import { writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

export type Part = string | { repeat: string; times: number } | { hex: string };
export type Body = { parts: Part[]; cuts?: number[] };

const SEED = 0x73d1a57f;
const full = process.argv[2] === '--full';
let state = SEED;
function next(): number {
  state ^= state << 13;
  state ^= state >>> 17;
  state ^= state << 5;
  return state >>> 0;
}
function pick<T>(values: readonly T[]): T {
  return values[next() % values.length]!;
}

const inputs: { fn: string; args: [string, Body] }[] = [];
function add(fn: string, label: string, parts: Part[], cuts?: number[]) {
  inputs.push({ fn, args: [label, cuts ? { parts, cuts } : { parts }] });
}
const http = 'httpJsonBoundary';
const staged = 'stagedAttachmentBoundary';
const rpc = 'rpcJsonBoundary';
const ledger = 'storedLedgerBoundary';

const allEscapes = [
  String.raw`\ud800`, String.raw`\uDBFF`, String.raw`\udc00`, String.raw`\uDfFf`,
  String.raw`\uD83d\uDe80`, String.raw`\uDe80\uD83d`, String.raw`\ud83d\\ude80`,
  String.raw`\ud83d\n\ude80`, String.raw`\\\uDd01`, String.raw`\\ud800`,
  String.raw`\uD800\u0041\uDfff`, String.raw`\uFFfd`,
];
const escapes = full ? allEscapes : [
  String.raw`\ud800\udc00`, String.raw`\uDBFF\uDFFF`, String.raw`\uD83d\uDe80`,
  String.raw`\\ud800`, String.raw`\\uDe80\\uD83d`, String.raw`\uFFfd`,
  String.raw`\u0041\u005c`, String.raw`\u0022\u007b\u007d`, '🚀',
];
const surroundings = ['', String.raw`\\`, String.raw`\"`, String.raw`\/\n\t`, '🚀', '[{]}'];
const widths = [8, 16, 32, 64, 128, 256, 512, 1024, 4096];
const edgeNumbers = [
  '-9007199254740993', '-9007199254740992', '-9007199254740991',
  '9007199254740990', '9007199254740991', '9007199254740992', '9007199254740993',
  '9007199254740995', '9007199254740993.0', '9.007199254740993e15', '-0', '0',
];

add(http, 'smallest-lone-surrogate', [String.raw`"\uD800"`]);
if (!full) {
  for (const [index, escape] of allEscapes.entries()) {
    const literal = String.raw`"prefix\\\"${escape}\t"`;
    add(http, `surrogate-matrix-${index}`, [literal], [10, 11, 12, 13, 14]);
  }
  const pair = String.raw`\uD83d\uDe80`;
  for (let cut = 1; cut < pair.length; cut++) {
    const prefix = '"'.padEnd(32 - cut, 'x');
    add(http, `paired-width-32-cut-${cut}`, [prefix, pair, '"'], [32]);
  }
}
for (const width of widths) {
  for (let offset = -7; offset <= 7; offset++) {
    const boundary = width + offset;
    for (const [form, fragment] of [
      ['plain', 'A'], ['literal-backslash', String.raw`\\`],
      ['escapes', pick(surroundings) + pick(escapes) + pick(surroundings)],
    ]) {
      add(http, `${form}-width-${width}-${offset}`,
        ['"', { repeat: 'x', times: boundary - 1 }, fragment!, '"'],
        [1, boundary, boundary + 1]);
    }
  }
}

for (let index = 0; index < 960; index++) {
  const first = pick(escapes);
  const second = pick(escapes);
  const before = pick(surroundings);
  const after = pick(surroundings);
  const cases: Part[][] = [
    ['["', before, first, second, after, '",', pick(edgeNumbers), ']'],
    ['{"key":"', before, full ? first : pick(allEscapes), '","key":"', after, second, '","1":', pick(edgeNumbers), '}'],
    ['{"', first, '":"', before, '","', second, '":"', after, '","00":', pick(edgeNumbers), '}'],
    ['{"kept":"', first, after, '","ignored":{"s":"', before, second, '"}}'],
  ];
  add(http, `escape-${index}`, cases[index % cases.length]!, [index % 23 + 1, index % 23 + 2]);
}

for (let index = 0; index < 192; index++) {
  const bad = pick([String.raw`\ud80`, String.raw`\udz00`, String.raw`\x`, '\n', '\0', '\\']);
  const end = pick(['', '"]', '"}', '"} trailing', '"}']);
  add(http, `malformed-${index}`,
    ['{"v":"', pick(escapes), { repeat: 'x', times: pick([7, 15, 31, 63, 127]) }, bad, end],
    [6, 7, 8, 9]);
}

const rawBytes = [
  '80', 'bf', 'c0af', 'c2', 'e0a0', 'e282', 'eda080', 'f09f', 'f09f92', 'f4908080',
  'f5808080', 'ff', 'e282ac', 'f09f9a80', 'efbbbf', 'e28241', 'c241', 'f09f8041',
];
for (const [index, hex] of rawBytes.entries()) {
  for (const [wrapper, prefix, suffix] of [
    ['quoted', '"', '"'], ['raw', '', ''], ['key', '{"', '":0}'],
    ['after-escape', full ? String.raw`["\ud800` : String.raw`["\uD83d\uDe80`, '"]'],
    ['truncated-string', '"', ''],
  ]) {
    add(http, `utf8-${wrapper}-${index}`, [prefix!, { hex }, suffix!],
      [prefix!.length, prefix!.length + 1, prefix!.length + 2]);
  }
}
for (const [index, number] of edgeNumbers.entries()) {
  for (const prefix of ['', '{"n":', '{"n":-1,"n":']) {
    add(http, `safe-integer-${index}-${prefix.length}`, [prefix, number, prefix ? '}' : '']);
  }
}

const shapes = [
  { open: '[', close: ']' },
  { open: '{"v":', close: '}' },
  { open: '[{"v":', close: '}]' },
] as const;
for (const [shape, { open, close }] of shapes.entries()) {
  const stride = shape === 2 ? 2 : 1;
  for (const [fn, limit, outer, prefix, suffix] of [
    [http, 3072, 0, '', ''],
    [rpc, 3077, 6,
      '{"type":"producer","seq":1,"notification":{"bindingId":"fixture","event":{"type":"rows","rows":[{"message":{"type":"unknown-tool-use","input":',
      '}}]}}}'],
    [ledger, 3072, 3, '{"providerMeta":null,"value":{"message":"synthetic","detail":{"v":', '}}}'],
  ] as const) {
    for (const variant of [-1, 0, 1]) {
      const depth = limit + variant;
      const count = Math.floor((depth - outer) / stride);
      const odd = (depth - outer) % stride !== 0;
      for (const leaf of ['0', String.raw`"escaped\" {[ ]} end"`]) {
        add(fn, `depth-${shape}-${depth}-${leaf === '0' ? 'number' : 'string'}`,
          [prefix, { repeat: open, times: count }, odd ? '[' : '', leaf,
            odd ? ']' : '', { repeat: close, times: count }, suffix]);
      }
    }
  }
}
add(rpc, 'malformed-frame', ['{"type":"producer",']);
add(ledger, 'malformed-stored-row', ['{"value":']);

for (let index = 0; index < 576; index++) {
  const width = pick(widths.slice(0, 7));
  const size = width + (index % 5) - 2;
  const at = index % 39 === 0 ? ',"at":""' : '';
  const id = index % 29 === 0 ? ',"id":""' : '';
  const mime = index % 23 === 0 ? ',"mimeType":""' : '';
  const data: Part[] = index % 17 === 0 ? [] : [
    'data:image/png;base64,', { repeat: 'Y', times: size },
    !full && index === 1 ? String.raw`\uD800` : pick(escapes),
  ];
  add(staged, `image-${index}`, [
    '{"content":"earlier","content":"', pick(surroundings), pick(escapes),
    '","data":"', ...data, '","name":"image', pick(escapes), '.png"', at, id, mime, '}',
  ], [size, size + 1]);
}

if (import.meta.main) {
  const destination = full
    ? process.argv[3]
    : fileURLToPath(new URL('../inputs/json-boundary.jsonl', import.meta.url));
  if (!destination) throw new Error('--full requires an output filename');
  await writeFile(destination, inputs.map((input) => JSON.stringify(input)).join('\n') + '\n');
  console.log(`Seed 0x${SEED.toString(16)}: ${inputs.length} JSON boundary inputs`);
}
