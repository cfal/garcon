import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import { repository, site, sourceRef } from '../metadata.mjs';

const pages = new Map<string, Set<string>>();
const links = new Map<string, Set<string>>();
const readme = await Bun.file('../../README.md').text();
for (const href of [site + '/', 'https://garconcode.com/']) {
  assert(readme.includes(`href="${href}"`), `README is missing ${href}`);
}
const sitemap = await Bun.file('dist/sitemap-0.xml').text();

for (const file of new Bun.Glob('**/index.html').scanSync('dist')) {
  const route = '/' + file.slice(0, -'index.html'.length);
  const ids = new Set<string>();
  const targets = new Set<string>();
  const html = await Bun.file(`dist/${file}`).text();
  new HTMLRewriter()
    .on('[id]', {
      element(el) {
        const id = el.getAttribute('id')!;
        assert(!ids.has(id), `${route}: duplicate #${id}`);
        ids.add(id);
      },
    })
    .on('a[href], img[src], link[href], script[src]', {
      element(el) {
        targets.add(el.getAttribute('href') ?? el.getAttribute('src')!);
      },
    })
    .transform(html);
  assert(html.includes(`rel="canonical" href="${site}${route}"`), `${route}: wrong canonical URL`);
  assert(sitemap.includes(`<loc>${site}${route}</loc>`), `${route}: missing from sitemap`);
  assert(targets.has(`${repository}/commit/${sourceRef}`), `${route}: missing source revision`);
  assert(targets.has('https://garconcode.com/'), `${route}: missing product link`);
  assert.doesNotMatch(html, /trygarcon\.com|\{\{(?:DIAGRAM:|CONTENTS\}\})|Screenshot pending/);
  pages.set(route, ids);
  links.set(route, targets);
}

for (const [route, targets] of links) {
  assert(links.get('/')?.has(route), `${route}: missing from manual navigation`);
  for (const href of targets) {
    const url = new URL(href, site + route);
    if (url.origin !== site) continue;
    const path = decodeURIComponent(url.pathname);
    const ids = pages.get(path);
    if (!ids) {
      assert(statSync('dist' + path, { throwIfNoEntry: false })?.isFile(), `${route}: missing ${href}`);
    } else if (url.hash) {
      assert(ids.has(decodeURIComponent(url.hash.slice(1))), `${route}: missing ${href}`);
    }
  }
}

const bookmarks = {
  '/': ['requirements', 'install', 'account', 'connect', 'first-chat', 'skills', 'configuration', 'security'],
  '/workspace/': ['model', 'first-chat', 'control', 'organize', 'context', 'search', 'review', 'mobile', 'shortcuts', 'persistence'],
  '/commands/': ['slash', 'composer', 'skills', 'agent-commands', 'results', 'cli'],
};
for (const [route, anchors] of Object.entries(bookmarks)) {
  for (const id of anchors) assert(pages.get(route)?.has(id), `Missing bookmark ${route}#${id}`);
}

for (const file of new Bun.Glob('**/*.{md,mdx}').scanSync('src/content/docs')) {
  const article = await Bun.file(`src/content/docs/${file}`).text();
  assert.doesNotMatch(article, /bun (?:run start\b|(?:cli|server)\/main\.ts)/, `${file}: retired TypeScript command`);
}

const index = await Bun.file('dist/pagefind/pagefind-entry.json').json();
assert.equal(index.languages.en.page_count, pages.size, 'Search must cover every manual page');
console.log(`Verified ${pages.size} manual pages, internal links, bookmarks, sitemap and search.`);
