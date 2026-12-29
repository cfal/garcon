import { afterEach, describe, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  catalogProblems,
  translationProblems,
} from '../../web/scripts/check-translations.ts';

const plural = (match: Record<string, string>) => [
  {
    declarations: ['input count', 'local countPlural = count: plural'],
    selectors: ['countPlural'],
    match,
  },
];

const temps: string[] = [];

afterEach(() => {
  for (const dir of temps.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function fixtureCatalog(english: Record<string, string>): string {
  const dir = mkdtempSync(join(tmpdir(), 'garcon-translation-catalog-'));
  temps.push(dir);
  mkdirSync(join(dir, 'project.inlang'), { recursive: true });
  mkdirSync(join(dir, 'messages'), { recursive: true });
  writeFileSync(
    join(dir, 'project.inlang', 'settings.json'),
    JSON.stringify({ baseLocale: 'en', locales: ['en', 'es'] }),
  );
  writeFileSync(join(dir, 'messages', 'en.json'), JSON.stringify(english, null, '\t') + '\n');
  return dir;
}

describe('translation catalogs', () => {
  test('every shipped catalog is complete', () => {
    expect(translationProblems(resolve(import.meta.dir, '../../web'))).toEqual([]);
  });

  test('reports missing, extra and empty messages', () => {
    expect(
      catalogProblems(
        { $schema: 'x', kept: 'Keep', lost: 'Lost', blank: 'Blank' },
        { $schema: 'x', kept: 'Guardar', blank: ' ', stale: 'Viejo' },
      ),
    ).toEqual(['lost: missing', 'blank: empty', 'stale: not in English']);
  });

  test('requires the same inputs in any order', () => {
    const english = { move: 'Move {chat} to {board}' };
    expect(catalogProblems(english, { move: '{board} へ {chat} を移動' })).toEqual([]);
    expect(catalogProblems(english, { move: 'Mover {chat}' })).toEqual([
      'move: inputs must be {board}, {chat}',
    ]);
    expect(catalogProblems(english, { move: 'Mover {chat} a {tablero}' })).toHaveLength(1);
  });

  test('lets a language add or drop plural forms', () => {
    const forms = plural({
      'countPlural=one': 'execute a command',
      'countPlural=other': 'execute {count} commands',
    });
    expect(catalogProblems({ run: forms }, { run: '执行 {count} 条命令' })).toEqual([]);
    expect(catalogProblems({ run: '{count} chats' }, { run: forms })).toEqual([]);
    expect(
      catalogProblems({ run: forms }, { run: plural({ 'countPlural=other': 'ejecutar {total}' }) }),
    ).toHaveLength(1);
  });

  test('requires a flattened plural to keep the inputs English shows', () => {
    const forms = plural({
      'countPlural=one': 'execute a command',
      'countPlural=other': 'execute {count} commands',
    });
    expect(catalogProblems({ run: forms }, { run: 'Ejecutar comandos' })).toEqual([
      'run: inputs must be {count}',
    ]);
  });

  test('requires a plural to display the inputs it declares and English shows', () => {
    const forms = plural({
      'countPlural=one': 'execute a command',
      'countPlural=other': 'execute {count} commands',
    });
    expect(
      catalogProblems(
        { run: forms },
        {
          run: plural({
            'countPlural=one': 'ejecutar una orden',
            'countPlural=other': 'ejecutar órdenes',
          }),
        },
      ),
    ).toEqual(['run: inputs must be {count}']);
  });

  test('requires translated other and many forms to show the English other inputs', () => {
    const forms = plural({
      'countPlural=one': 'execute a command',
      'countPlural=other': 'execute {count} commands',
    });
    expect(
      catalogProblems(
        { run: forms },
        {
          run: plural({
            'countPlural=one': '{count} orden',
            'countPlural=many': 'órdenes',
            'countPlural=other': '{count} órdenes',
          }),
        },
        'es',
      ),
    ).toEqual(['run: inputs must be {count}']);
  });

  test('requires each plural form to keep the inputs English shows, except the plural selector in a singular', () => {
    const english = { counts: '{enabled} enabled · {paused} paused · {total} total' };
    const declarations = [
      'input enabled',
      'input paused',
      'input total',
      'local countPlural = enabled: plural',
    ];
    const translated = (one: string) => ({
      counts: [
        {
          declarations,
          selectors: ['countPlural'],
          match: {
            'countPlural=one': one,
            'countPlural=many': '{enabled} de activadas · {paused} en pausa · {total} en total',
            'countPlural=other': '{enabled} activadas · {paused} en pausa · {total} en total',
          },
        },
      ],
    });
    expect(catalogProblems(english, translated('{enabled} activada'), 'es')).toEqual([
      'counts: inputs must be {enabled}, {paused}, {total}',
    ]);
    expect(
      catalogProblems(
        english,
        translated('activada · {paused} en pausa · {total} en total'),
        'es',
      ),
    ).toEqual([]);
  });

  test('allows inputs used only to select a plural form to disappear', () => {
    const declarations = ['input count', 'input total', 'local countPlural = count: plural'];
    const english = {
      count: [
        {
          declarations,
          selectors: ['countPlural'],
          match: { 'countPlural=one': '{total} match', 'countPlural=other': '{total} matches' },
        },
      ],
    };
    const translated = {
      count: [
        {
          declarations,
          selectors: ['countPlural'],
          match: {
            'countPlural=one': '{total} coincidencia',
            'countPlural=other': '{total} coincidencias',
          },
        },
      ],
    };
    expect(catalogProblems(english, translated)).toEqual([]);
  });

  test('requires plurals to select by the same input as English', () => {
    const declarations = ['input count', 'input total', 'local countPlural = count: plural'];
    const match = { 'countPlural=one': '{total} match', 'countPlural=other': '{total} matches' };
    const english = { count: [{ declarations, selectors: ['countPlural'], match }] };
    const translated = {
      count: [
        {
          declarations: ['input count', 'input total', 'local countPlural = total: plural'],
          selectors: ['countPlural'],
          match: {
            'countPlural=one': '{total} coincidencia',
            'countPlural=other': '{total} coincidencias',
          },
        },
      ],
    };
    expect(catalogProblems(english, translated)).toEqual(['count: plural must select by count']);
  });

  test('rejects a translated input shown more often than English shows it', () => {
    expect(
      catalogProblems(
        { move: 'Move {chat} to {board}' },
        { move: 'Mover {chat} a {board} y {chat}' },
      ),
    ).toEqual(['move: inputs must not repeat']);
  });

  test('rejects a plural with no forms', () => {
    expect(
      catalogProblems(
        { run: 'Run {count}' },
        {
          run: [
            {
              declarations: ['input count', 'local countPlural = count: plural'],
              selectors: ['countPlural'],
              match: {},
            },
          ],
        },
      ),
    ).toEqual(['run: plural has no forms']);
    expect(catalogProblems({ run: [] }, { run: [] })).toEqual(['run: plural has no forms']);
  });

  test('requires every plural category for the locale unless a wildcard covers it', () => {
    const forms = plural({
      'countPlural=one': 'execute a command',
      'countPlural=other': 'execute {count} commands',
    });
    const spanish = (match: Record<string, string>) => ({ run: plural(match) });
    expect(
      catalogProblems(
        { run: forms },
        spanish({
          'countPlural=one': '{count} archivo',
          'countPlural=many': '{count} archivos',
          'countPlural=other': '{count} archivos',
        }),
        'es',
      ),
    ).toEqual([]);
    expect(
      catalogProblems(
        { run: forms },
        spanish({
          'countPlural=one': '{count} archivo',
          'countPlural=other': '{count} archivos',
        }),
        'es',
      ),
    ).toEqual(['run: plural must cover many']);
    expect(
      catalogProblems({ run: forms }, spanish({ 'countPlural=*': '{count} archivos' }), 'es'),
    ).toEqual([]);
  });

  test('reports long translations that copy English after removing inputs', () => {
    expect(
      catalogProblems(
        { long: 'Open the settings dialog now' },
        { long: 'Open the settings dialog now' },
      ),
    ).toEqual(['long: same as English']);
    expect(catalogProblems({ short: 'Save changes' }, { short: 'Save changes' })).toEqual([]);
    for (const text of [
      '{executor}: {path} · #{chatId}',
      '{order} · {name} · {digest}',
      '{pre} → {post} tokens',
      'Ln {line}, Col {column}',
    ]) {
      expect(catalogProblems({ inputs: text }, { inputs: text })).toEqual([]);
    }
  });

  test('requires canonical catalog formatting and unique keys', () => {
    const dir = fixtureCatalog({ saved: 'Saved' });
    writeFileSync(
      join(dir, 'messages', 'es.json'),
      JSON.stringify({ saved: 'Guardado' }, null, '\t') + '\n',
    );
    expect(translationProblems(dir)).toEqual([]);
    writeFileSync(join(dir, 'messages', 'es.json'), JSON.stringify({ saved: 'Guardado' }, null, 2) + '\n');
    expect(translationProblems(dir)).toEqual([
      "messages/es.json: catalog must equal JSON.stringify(JSON.parse(source), null, '\\t') + '\\n'",
    ]);
    writeFileSync(
      join(dir, 'messages', 'es.json'),
      '{\n\t"saved": "Guardado",\n\t"saved": "Otra vez"\n}\n',
    );
    expect(translationProblems(dir)).toEqual([
      "messages/es.json: catalog must equal JSON.stringify(JSON.parse(source), null, '\\t') + '\\n'",
    ]);
  });
});
