import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from 'bun:test';
import { trackedCorpora } from '../check-cases-ledger.js';
import { readCaseBytes } from '../read-case-corpus.js';

const root = join(import.meta.dir, '..', '..');
const originalCorpora = [
  ['crates/garcon-chats/tests/cases/handoff-artifact-xml', 1091908, '16580ebb1307ed2f51a3416e20ac90c586003e6b1c826b5f34d6f7353aeb718f'],
  ['crates/garcon-contract/tests/cases/common/ask-user-question-response', 2936078, '948c254e1320537903f4dfa7ae1d46cefbd5dd9c491ba21bdb8a17cc9298f107'],
  ['crates/garcon-contract/tests/cases/common/chat-row-contracts', 2426952, '0c4cfa015cedcfe0e9a97359a20329bad09d1e1ba130c4f57fed658c5daebfc3'],
  ['crates/garcon-contract/tests/cases/common/chat-title-contracts', 1276635, 'b3ce1f34ff947022e48bb9f7a34c8b8b2ff75c8c3032020198d59487238c4858'],
  ['crates/garcon-contract/tests/cases/common/garcon-command-rejection', 1247397, 'd04aecc6f80044eee809168bcf489aebaf0c07e25f2d8bb710b0682b2cb1b84b'],
  ['crates/garcon-contract/tests/cases/common/garcon-commands', 2631217, '935cd44741720e8837c0df126b8f14e140b4d5ae196de8707974797197163e47'],
  ['crates/garcon-contract/tests/cases/common/git-request-validation', 1006936, '78339bb55e83fc50e98c7c1ce02204ed49945a885e379905ebb1a9f94db714e5'],
  ['crates/garcon-contract/tests/cases/common/hidden-bash-command-patterns', 1370574, '59f825377cc0545f5b19087738a7ec1c3a8dcacfbfc3c6c4f1c3a131d035742d'],
  ['crates/garcon-contract/tests/cases/common/preambles', 1871405, 'a48bd01e90995c47c7dcc9b4e1ba0cbd544fb69c0fada7f9fad98a92c63b51be'],
  ['crates/garcon-contract/tests/cases/common/prompt-refinement', 2458875, 'bc021bf9f7db5214fb432ce11b7120a4dc1a943f64614c343c9522905dd98ffd'],
  ['crates/garcon-contract/tests/cases/common/scheduled-prompts', 1537776, '0d627821915981970c82ac7e308c2fb4946648466e4e020c4feafa32d807cc6b'],
  ['crates/garcon-contract/tests/cases/common/transcript-seed-projection', 1537238, 'dd19b89229edfded92ae951e87f9ee71880b1ccbd8f757cf488b9e2516955d4d'],
  ['crates/garcon-execution/tests/cases/control-transitions', 1392311, 'cf6ce274005771998b1516ab017313c0a5d9fc6c668cd07ab895b1c9f31b48b9'],
  ['crates/garcon-http/tests/cases/json-boundary', 2366753, '28aa2b993d614d074745711a3c8060af057d7e8b93f767a5b482d05379b1d89f'],
] as const;

test('the ledger tracks every converted corpus with the original decoded bytes', () => {
  const tracked = trackedCorpora(root);
  for (const [directory, length, digest] of originalCorpora) {
    expect(tracked).toContain(directory);
    const corpus = join(root, directory);
    expect(existsSync(join(corpus, 'cases.jsonl.gz'))).toBe(true);
    const bytes = readCaseBytes(corpus);
    expect(bytes.length, directory).toBe(length);
    expect(createHash('sha256').update(bytes).digest('hex'), directory).toBe(digest);
  }
});

test('plain corpora stay within one megabyte', () => {
  for (const directory of trackedCorpora(root)) {
    const plain = join(root, directory, 'cases.jsonl');
    if (existsSync(plain)) expect(statSync(plain).size, directory).toBeLessThanOrEqual(1_000_000);
  }
});

test('the fixture reader rejects corrupt or competing sources', () => {
  const directory = mkdtempSync(join(tmpdir(), 'case-source-'));
  try {
    writeFileSync(join(directory, 'cases.jsonl.gz'), 'invalid');
    expect(() => readCaseBytes(directory)).toThrow();
    writeFileSync(join(directory, 'cases.jsonl'), '[]');
    expect(() => readCaseBytes(directory)).toThrow('both cases.jsonl and cases.jsonl.gz exist');
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
