import { afterEach, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { catalogProblems, pluralProblems, translationProblems } from '../../web/scripts/check-translations.ts';

const plural = (forms: Record<string, string>, input = 'count') => [{
  declarations: [`input ${input}`, `local countPlural = ${input}: plural`],
  match: Object.fromEntries(Object.entries(forms).map(([category, pattern]) => [`countPlural=${category}`, pattern])),
}];
const commands = plural({ one: 'execute a command', other: 'execute {count} commands' });
const matches = plural({ one: '{total} match', other: '{total} matches' });
const move = 'Move {chat} to {board}';
const counts = '{enabled} enabled · {paused} paused';

describe('translation catalogs', () => {
  test('every shipped catalog is complete', () => {
    expect(translationProblems(resolve(import.meta.dir, '../../web'))).toEqual([]);
  });

  test('reports missing, extra and empty messages', () => {
    expect(catalogProblems(
      { $schema: 'x', kept: 'Keep', lost: 'Lost', blank: 'Blank' },
      { $schema: 'x', kept: 'Guardar', blank: ' ', stale: 'Viejo' },
    )).toEqual(['lost: missing', 'blank: empty', 'stale: not in English']);
  });

  test.each([
    ['inputs in another order', move, '{board} へ {chat} を移動'],
    ['a plural flattened to one form', commands, '执行 {count} 条命令'],
    ['a plural added to a plain message', '{count} commands', commands],
    ['a singular without the input that selects it', counts, plural({ one: 'activada · {paused} en pausa', other: '{enabled} activadas · {paused} en pausa' }, 'enabled')],
    ['an input that only selects the form', matches, plural({ one: '{total} coincidencia', other: '{total} coincidencias' })],
    ['a singular without inputs the English singular lacks', plural({ one: 'a chat', other: '{count} chats in {board}' }), plural({ one: 'un chat', other: '{count} chats en {board}' })],
    ['short text that matches English', 'Save changes', 'Save changes'],
    ['matching text made of inputs', '{executor}: {path} · #{chatId}', '{executor}: {path} · #{chatId}'],
    ['matching labels between inputs', 'Ln {line}, Col {column}', 'Ln {line}, Col {column}'],
  ])('accepts %s', (_, english, translated) => {
    expect(catalogProblems({ text: english }, { text: translated })).toEqual([]);
  });

  test.each([
    ['a missing input', move, 'Mover {chat}', 'inputs must be {board}, {chat}'],
    ['a renamed input', move, 'Mover {chat} a {tablero}', 'inputs must be {board}, {chat}'],
    ['a repeated input', move, 'Mover {chat} a {board} y {chat}', 'inputs must be {board}, {chat}'],
    ['a flattened plural without its input', commands, 'Ejecutar comandos', 'inputs must be {count}'],
    ['an "other" form without its input', commands, plural({ one: 'una orden', other: 'órdenes' }), 'inputs must be {count}'],
    ['a "many" form without its input', commands, plural({ one: 'una orden', many: 'órdenes', other: '{count} órdenes' }), 'inputs must be {count}'],
    ['a singular without a displayed input', counts, plural({ one: '{enabled} activada', other: '{enabled} activadas · {paused} en pausa' }, 'enabled'), 'inputs must be {enabled}, {paused}'],
    ['a plural selected by another input', matches, plural({ one: '{total} coincidencia', other: '{total} coincidencias' }, 'total'), 'plural must select by count'],
    ['long text left in English', 'Open the settings dialog now', 'Open the settings dialog now', 'same as English'],
  ])('rejects %s', (_, english, translated, problem) => {
    expect(catalogProblems({ text: english }, { text: translated })).toEqual([`text: ${problem}`]);
  });

  test('requires every plural category of the language unless a wildcard covers it', () => {
    const problems = (message: Parameters<typeof pluralProblems>[0][string]) => pluralProblems({ run: message }, 'es');
    expect(problems(plural({ one: 'a', many: 'b', other: 'c' }))).toEqual([]);
    expect(problems(plural({ '*': 'a' }))).toEqual([]);
    expect(problems(commands)).toEqual(['run: plural must cover many']);
    for (const empty of [[], plural({})]) {
      expect(problems(empty)).toEqual(['run: plural must cover one, many, other']);
    }
  });

  test('requires one plural definition that selects by one declared input', () => {
    const [definition] = plural({ one: 'a', many: 'b', other: 'c' });
    const total = { declarations: [...definition!.declarations, 'input total', 'local totalPlural = total: plural'] };
    for (const message of [
      [{ ...definition!, match: { 'other=one': 'a', 'other=many': 'b', 'other=other': 'c' } }],
      [{ ...total, match: { 'totalPlural=one': 'a', 'countPlural=*': 'b' } }],
      [{ ...total, match: { 'countPlural=*, totalPlural=one': 'a', 'countPlural=*': 'b' } }],
      [...plural({ one: 'a', many: 'b' }), ...plural({ '*': 'c' })],
    ]) {
      expect(pluralProblems({ run: message }, 'es')).toEqual(['run: plural must be one definition with one declared selector']);
    }
  });
});

describe('catalog files', () => {
  let dir = '';
  afterEach(() => rmSync(dir, { recursive: true, force: true }));

  test('must have canonical formatting, unique keys and every plural category', () => {
    dir = mkdtempSync(join(tmpdir(), 'garcon-translation-catalog-'));
    mkdirSync(join(dir, 'project.inlang'));
    mkdirSync(join(dir, 'messages'));
    writeFileSync(join(dir, 'project.inlang/settings.json'), JSON.stringify({ baseLocale: 'en', locales: ['en', 'es'] }));
    writeFileSync(join(dir, 'messages/en.json'), '{\n\t"saved": "Saved"\n}\n');
    const problems = (spanish: string) => {
      writeFileSync(join(dir, 'messages/es.json'), spanish);
      return translationProblems(dir);
    };
    expect(problems('{\n\t"saved": "Guardado"\n}\n')).toEqual([]);
    const unformatted = ["messages/es.json: catalog must equal JSON.stringify(JSON.parse(source), null, '\\t') + '\\n'"];
    expect(problems('{\n  "saved": "Guardado"\n}\n')).toEqual(unformatted);
    expect(problems(JSON.stringify({ saved: plural({ other: 'Guardados' }) }, null, '\t') + '\n'))
      .toEqual(['messages/es.json: saved: plural must cover one, many']);
    expect(problems('{\n\t"saved": "Guardado",\n\t"saved": "Otra vez"\n}\n')).toEqual(unformatted);
  });
});
