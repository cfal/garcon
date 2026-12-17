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
