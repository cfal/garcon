import { readdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';

const require = createRequire(new URL('../../../legacy/server/package.json', import.meta.url));
const { version } = require('emoji-regex/package.json');
const { default: emojiRegex } = await import(require.resolve('emoji-regex'));
const { source, flags } = emojiRegex();
if (version !== '11.0.0' || flags !== 'g') {
  throw new Error('Recheck the Rust UTF-16 matcher before changing the pinned emoji-regex pattern.');
}
const packageDirectory = new URL('.', pathToFileURL(require.resolve('emoji-regex/package.json')));
const license = (await readdir(packageDirectory)).find((file) => /^LICENSE/i.test(file));
if (!license) throw new Error('The pinned emoji-regex package has no license file.');
const generatedDirectory = new URL('../src/recent_title_icons/', import.meta.url);
await Bun.write(new URL('emoji-pattern.txt', generatedDirectory), source);
await Bun.write(new URL('emoji-regex.LICENSE', generatedDirectory), Bun.file(new URL(license, packageDirectory)));
