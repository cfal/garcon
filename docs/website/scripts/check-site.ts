import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import { repository, site, sourceRef } from '../metadata.mjs';
import { screenshots } from './screenshots';

const previews = new Set<string>();
const pages = new Map<string, Set<string>>();
const links = new Map<string, Set<string>>();
const readme = await Bun.file('../../README.md').text();
for (const href of [site + '/', 'https://garconcode.com/']) {
  assert(readme.includes(`href="${href}"`), `README is missing ${href}`);
}
const sitemap = await Bun.file('dist/sitemap-0.xml').text();

async function readPage(file: string, route: string) {
  const ids = new Set<string>();
  const targets = new Set<string>();
  const html = await Bun.file(`dist/${file}`).text();
  const rewriter = new HTMLRewriter();
  for (const name of screenshots) {
    rewriter.on(`a[href="/screenshots/${name}.png"] img`, {
      element(el) {
        const src = el.getAttribute('src');
        assert(src, `${route}: missing preview for ${name}`);
        const url = new URL(src, site + route);
        assert.equal(url.origin, site);
        assert.match(url.pathname, new RegExp(`^/_astro/${name}[._]`), `${route}: unexpected preview ${src}`);
        previews.add(name);
      },
    });
  }
  rewriter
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
  assert(targets.has(`${repository}/commit/${sourceRef}`), `${route}: missing source revision`);
  assert(targets.has('https://garconcode.com/'), `${route}: missing product link`);
  assert.doesNotMatch(html, /trygarcon\.com|\{\{(?:DIAGRAM:|CONTENTS\}\})|Screenshot pending/);
  return { ids, targets };
}

for (const file of new Bun.Glob('**/index.html').scanSync('dist')) {
  const route = '/' + file.slice(0, -'index.html'.length);
  const { ids, targets } = await readPage(file, route);
  assert(sitemap.includes(`<loc>${site}${route}</loc>`), `${route}: missing from sitemap`);
  pages.set(route, ids);
  links.set(route, targets);
}

const notFoundRoute = '/404/';
const notFound = await readPage('404.html', notFoundRoute);
for (const path of [notFoundRoute, '/404.html']) {
  assert(!sitemap.includes(`<loc>${site}${path}</loc>`), '404 page in sitemap');
}

function checkLink(source: string, url: URL) {
  if (url.origin !== site) return;
  const path = decodeURIComponent(url.pathname);
  const ids = source === notFoundRoute && path === source ? notFound.ids : pages.get(path);
  if (!ids) {
    assert(statSync('dist' + path, { throwIfNoEntry: false })?.isFile(), `${source}: missing ${url}`);
  } else if (url.hash) {
    assert(ids.has(decodeURIComponent(url.hash.slice(1))), `${source}: missing ${url}`);
  }
}

for (const [route, targets] of links) {
  assert(links.get('/')?.has(route), `${route}: missing from manual navigation`);
  for (const href of targets) checkLink(route, new URL(href, site + route));
}

for (const href of notFound.targets) checkLink(notFoundRoute, new URL(href, site + notFoundRoute));

for (const [href] of readme.matchAll(/https:\/\/docs\.garconcode\.com\/[^\s)"'<>]*/g)) {
  checkLink('README.md', new URL(href));
}

for (const route of ['/browser/', '/garcon-script/', '/services/', '/switching-agents/', '/workflows/']) {
  assert(pages.has(route), `Missing article ${route}`);
}

const readmeImages = new HTMLRewriter();
const linkedImages = new Set<string>();
for (const name of screenshots) {
  const path = `screenshots/${name}.png`;
  const image = name === 'readme-agent-coordination-dark' ? 'screenshots/readme-devices.png' : path;
  readmeImages.on(`a[href="${path}"] img[src="${image}"]`, {
    element() {
      linkedImages.add(name);
    },
  });
  if (image !== path) assert(await Bun.file(`../../${image}`).exists(), `Missing source ${image}`);
  assert(await Bun.file(`../../${path}`).exists(), `Missing source ${path}`);
  assert(previews.has(name), `Missing linked preview for ${path}`);
}

readmeImages.transform(readme);
for (const name of screenshots) assert(linkedImages.has(name), `README missing linked image for ${name}`);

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
  assert.doesNotMatch(article, /(?:`|^[ \t]*)(?:\$ )?garcon[ \t]+executor(?=[\s`]|$)/m, `${file}: retired garcon executor command`);
}

const index = await Bun.file('dist/pagefind/pagefind-entry.json').json();
assert.equal(index.languages.en.page_count, pages.size, 'Search must cover every manual page');
console.log(`Verified ${pages.size} manual pages, internal links, bookmarks, sitemap and search.`);
