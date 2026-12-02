// Computes what Bun.spawn reports for an executable it cannot find, for the
// `spawn_failure` module of garcon-agents-common. Takes a directory, builds a
// layout inside it, and runs every case in a child Bun process whose PATH,
// working directory, and name are fixed when it starts (PATH is fixed when a
// process starts, and Bun.which ignores a PATH changed through process.env).
// Prints the cases with Bun's answers as JSON: null when the process started,
// else the code and message of the error Bun threw.

import { chmodSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

if (Bun.version !== '1.4.3') throw new Error(`Expected Bun 1.4.3, got ${Bun.version}`);
const root = join(process.argv[2]!, 'layout');
rmSync(root, { recursive: true, force: true });
mkdirSync(root, { recursive: true });

function executable(path: string, mode = 0o755) {
  writeFileSync(path, '#!/bin/sh\nexit 0\n');
  chmodSync(path, mode);
}

const a = join(root, 'a');
const b = join(root, 'b');
const cwd = join(root, 'cwd');
const sub = join(a, 'sub');
for (const directory of [a, b, cwd, sub]) mkdirSync(directory, { recursive: true });
executable(join(a, 'tool'));
executable(join(a, 'noexec'), 0o644);
executable(join(b, 'tool'));
symlinkSync(join(a, 'missing-target'), join(a, 'broken'));
symlinkSync(join(a, 'tool'), join(a, 'link'));
const file = join(root, 'not-a-directory');
writeFileSync(file, 'file');

const CHILD = `
try {
  const child = Bun.spawn([process.env.PROBE_NAME!], {
    cwd: process.env.PROBE_CWD!, stdin: 'ignore', stdout: 'ignore', stderr: 'ignore',
  });
  child.kill();
  process.stdout.write('null');
} catch (error) {
  const { code, message } = error as { code?: string; message: string };
  process.stdout.write(JSON.stringify(code ? { code, message } : { message }));
}`;

interface Case {
  label: string;
  name: string;
  cwd: string;
}
const cases: Case[] = [];
const add = (label: string, name: string, directory = root) => {
  cases.push({ label, name, cwd: directory });
};

add('bare_missing', 'nothing');
add('bare_not_executable', 'noexec');
add('bare_directory', 'sub');
add('bare_broken_symlink', 'broken');
add('bare_missing_bad_cwd', 'nothing', file);
add('bare_unicode', 'ünïcödé nothing');
add('bare_space', 'with space nothing');
add('bare_quote', 'quote"nothing');
add('bare_backslash', 'back\\slash');
add('bare_newline', 'line1\nline2');
add('bare_empty', '');
add('bare_present', 'tool');
add('absolute_missing', join(a, 'nothing'));
add('absolute_not_executable', join(a, 'noexec'));
add('absolute_broken_symlink', join(a, 'broken'));
add('absolute_double_slash', `${a}//nothing`);
add('absolute_dot_inside', `${a}/./nothing`);
add('absolute_dotdot_inside', `${b}/../a/nothing`);
add('absolute_quote', join(a, 'quote"nothing'));
add('absolute_unicode', join(a, 'ünïcödé nothing'));
add('absolute_present', join(a, 'tool'));
add('absolute_symlink_to_executable', join(a, 'link'));
add('relative_dot_slash_missing', './nothing', a);
add('relative_dot_slash_not_executable', './noexec', a);
add('relative_directory_missing', 'sub/nothing', a);
add('relative_dot_slash_present', './tool', a);
add('relative_directory_present', 'a/tool', root);

const answers: Array<Case & { expected: { code?: string; message: string } | null }> = [];
for (const entry of cases) {
  const result = Bun.spawnSync({
    cmd: [process.execPath, '-e', CHILD],
    env: {
      PROBE_NAME: entry.name,
      PROBE_CWD: entry.cwd,
      PATH: `${a}:${b}`,
      HOME: process.env.HOME ?? root,
      TMPDIR: process.env.TMPDIR ?? '/tmp',
    },
    cwd: root,
  });
  if (result.exitCode !== 0) {
    throw new Error(
      `The child for ${entry.label} exited with ${result.exitCode}: ${new TextDecoder().decode(result.stderr)}`,
    );
  }
  answers.push({ ...entry, expected: JSON.parse(new TextDecoder().decode(result.stdout)) });
}

process.stdout.write(JSON.stringify({ path: `${a}:${b}`, cases: answers }));
