import { mkdir } from 'node:fs/promises';
import { screenshots } from './screenshots';
import { repository, sourceRef, translations } from '../metadata.mjs';

function linkToSource(article: string): string {
  return article.replace(/\]\((?:\.\/)?([\w/-]+\.md)(#[^)]*)?\)/g, `](${repository}/blob/${sourceRef}/docs/$1$2)`);
}

const source = await Bun.file('../cli.md').text();
await Bun.write('src/content/docs/cli-reference.md', `---
title: CLI reference
description: Controller, executor and garcon-cli options, command syntax and examples.
---
${linkToSource(source.replace(/^# .+\n/, ''))}`);
for (const prefix of translations) {
  const translation = await Bun.file(`../cli.${prefix}.md`).text();
  await Bun.write(`src/content/docs/${prefix}/cli-reference.md`, linkToSource(translation));
}

await mkdir('public/screenshots', { recursive: true });
await Bun.write('public/favicon.svg', Bun.file('../../web/src/lib/assets/favicon.svg'));
for (const name of screenshots) {
  const path = `screenshots/${name}.png`;
  await Bun.write(`public/${path}`, Bun.file(`../../${path}`));
}
