import { mkdir } from 'node:fs/promises';
import { screenshots } from './screenshots';
import { repository, sourceRef } from '../metadata.mjs';

const source = await Bun.file('../cli.md').text();
const article = source
  .replace(/^# .+\n/, '')
  .replace(/\]\((?:\.\/)?([\w/-]+\.md)(#[^)]*)?\)/g, `](${repository}/blob/${sourceRef}/docs/$1$2)`);

await Bun.write('src/content/docs/cli-reference.md', `---
title: CLI reference
description: Controller, executor and garcon-cli options, command syntax and examples.
---
${article}`);

await mkdir('public/screenshots', { recursive: true });
await Bun.write('public/favicon.svg', Bun.file('../../web/src/lib/assets/favicon.svg'));
for (const name of screenshots) {
  const path = `screenshots/${name}.png`;
  await Bun.write(`public/${path}`, Bun.file(`../../${path}`));
}
