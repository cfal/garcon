import assert from 'node:assert/strict';
import { existsSync, statSync } from 'node:fs';
import { languages, repository, site, sourceRef, translations } from '../metadata.mjs';
import { screenshots } from './screenshots';
import { catalogProblems } from '../../../web/scripts/check-translations';
import { boldProblems, collapseWhitespace, collectText, manualPageProblems, missingFrom } from './site-checks';

const previews = new Set<string>();
const pages = new Map<string, Set<string>>();
const links = new Map<string, Set<string>>();
const articles = new Map<string, ReturnType<typeof readArticle>>();
const problems: string[] = [];
const readme = await Bun.file('../../README.md').text();
for (const href of [site + '/', 'https://garconcode.com/']) {
  assert(readme.includes(`href="${href}"`), `README is missing ${href}`);
}
const sitemap = await Bun.file('dist/sitemap-0.xml').text();

function homeOf(route: string): string {
  const prefix = route.split('/')[1]!;
  return translations.includes(prefix) ? `/${prefix}/` : '/';
}

function readArticle(html: string) {
  const rewriter = new HTMLRewriter();
  const texts = (selector: string) => collectText(rewriter, `.sl-markdown-content ${selector}`);
  const attributes = (selector: string, name: string) => {
    const values: string[] = [];
    rewriter.on(selector, { element(el) { values.push(el.getAttribute(name)!); } });
    return values;
  };
  const title = collectText(rewriter, 'title');
  const description = attributes('meta[name="description"]', 'content');
  const article = {
    ids: attributes('.sl-markdown-content [id]', 'id'),
    blocks: texts('pre'),
    inline: collectText(rewriter, '.sl-markdown-content > code, .sl-markdown-content :not(pre) > code'),
    links: attributes('.sl-markdown-content a[href]', 'href'),
    images: attributes('.sl-markdown-content img[src]', 'src'),
    paragraphs: texts('p'),
  };
  rewriter.transform(html);
  return { ...article, title: title.join(), description: description.join() };
}

async function readPage(file: string, route: string) {
  const ids = new Set<string>();
  const targets = new Set<string>();
  const html = await Bun.file(`dist/${file}`).text();
  problems.push(...boldProblems(html).map((problem) => `${route}: ${problem}`));
  articles.set(route, readArticle(html));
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
  const home = homeOf(route);
  assert(links.get(home)?.has(route), `${route}: missing from manual navigation at ${home}`);
  for (const href of targets) checkLink(route, new URL(href, site + route));
}

const notFoundAlternates = translations.map((prefix) => `${site}/${prefix}${notFoundRoute}`);
for (const href of notFound.targets) {
  if (!notFoundAlternates.includes(href)) checkLink(notFoundRoute, new URL(href, site + notFoundRoute));
}

for (const [href] of readme.matchAll(/https:\/\/docs\.garconcode\.com\/[^\s)"'<>]*/g)) {
  checkLink('README.md', new URL(href));
}

for (const route of ['/browser/', '/garcon-script/', '/services/', '/switching-agents/', '/workflows/']) {
  assert(pages.has(route), `Missing article ${route}`);
}

const readmeImages = new HTMLRewriter();
const missingImages = new Set<string>();
function requireReadmeImage(target: string, source = target) {
  missingImages.add(target);
  readmeImages.on(`a[href="screenshots/${target}.png"] img[src="screenshots/${source}.png"]`, {
    element() {
      missingImages.delete(target);
    },
  });
}

requireReadmeImage('readme-workspace', 'readme-devices');
for (const name of screenshots) {
  assert(previews.has(name), `Missing linked preview for screenshots/${name}.png`);
  if (name !== 'readme-agent-coordination-dark') requireReadmeImage(name);
}
for (const name of [...screenshots, 'readme-workspace', 'readme-devices']) {
  const path = `screenshots/${name}.png`;
  assert(await Bun.file(`../../${path}`).exists(), `Missing source ${path}`);
}

readmeImages.transform(readme);
assert.equal(missingImages.size, 0, `README missing linked images for ${[...missingImages].join(', ')}`);

const bookmarks = {
  '/': ['requirements', 'install', 'account', 'connect', 'first-chat', 'skills', 'configuration', 'security'],
  '/workspace/': ['model', 'first-chat', 'control', 'organize', 'context', 'search', 'review', 'mobile', 'shortcuts', 'persistence'],
  '/commands/': ['slash', 'composer', 'skills', 'agent-commands', 'results', 'cli'],
};
for (const [route, anchors] of Object.entries(bookmarks)) {
  for (const id of anchors) assert(pages.get(route)?.has(id), `Missing bookmark ${route}#${id}`);
}

function difference(expected: readonly string[], actual: readonly string[]): string[] {
  return [
    ...missingFrom(expected, actual).map((value) => `missing ${value.trim().slice(0, 100)}`),
    ...missingFrom(actual, expected).map((value) => `unexpected ${value.trim().slice(0, 100)}`),
  ];
}

for (const file of new Bun.Glob('**/*.{md,mdx}').scanSync('src/content/docs')) {
  if (translations.includes(file.split('/')[0]!)) {
    const source = file.slice(file.indexOf('/') + 1);
    if (!existsSync(`src/content/docs/${source}`)) problems.push(`${file}: no English page`);
    continue;
  }
  const route = `/${file.replace(/(?:^|\/)index\.mdx?$|\.mdx?$/, '')}/`.replace('//', '/');
  const english = articles.get(route)!;
  for (const language of translations) {
    if (!existsSync(`src/content/docs/${language}/${file}`)) {
      problems.push(`${language}/${file}: missing translation`);
      continue;
    }
    const home = `/${language}/`;
    const translated = articles.get(home + route.slice(1))!;
    const internal = (href: string) => href.startsWith('/') && !href.startsWith('/screenshots/');
    const localized = translated.links.map((href) => {
      if (!internal(href)) return href;
      return href.startsWith(home) ? `/${href.slice(home.length)}` : `${href} (needs the ${home} prefix)`;
    });
    problems.push(
      ...[
        ...difference(english.ids, translated.ids).map((problem) => `anchor: ${problem}`),
        ...difference(english.blocks, translated.blocks).map((problem) => `code sample: ${problem}`),
        ...missingFrom(english.inline.map(collapseWhitespace), translated.inline.map(collapseWhitespace)).map((code) => `inline code: missing ${code}`),
        ...difference(english.links, localized).map((problem) => `link: ${problem}`),
        ...difference(english.images, translated.images).map((problem) => `image: ${problem}`),
        ...manualPageProblems(english, translated),
      ].map((problem) => `${language}/${file}: ${problem}`),
    );
  }
}
const englishLabels = await Bun.file('src/content/i18n/en.json').json();
for (const { lang } of Object.values(languages).filter(({ lang }) => lang !== 'en')) {
  const path = `src/content/i18n/${lang}.json`;
  problems.push(...catalogProblems(englishLabels, await Bun.file(path).json()).map((problem) => `${path}: ${problem}`));
}
assert.equal(problems.length, 0, `Manual pages and labels need fixing:\n${problems.join('\n')}`);

for (const file of new Bun.Glob('**/*.{md,mdx}').scanSync('src/content/docs')) {
  const article = await Bun.file(`src/content/docs/${file}`).text();
  assert.doesNotMatch(article, /bun (?:run start\b|(?:cli|server)\/main\.ts)/, `${file}: retired TypeScript command`);
  assert.doesNotMatch(article, /(?:`|^[ \t]*)(?:\$ )?garcon[ \t]+executor(?=[\s`]|$)/m, `${file}: retired garcon executor command`);
}

const index = await Bun.file('dist/pagefind/pagefind-entry.json').json();
const pagesPerLanguage = pages.size / Object.keys(languages).length;
for (const { lang } of Object.values(languages)) {
  assert.equal(index.languages[lang.toLowerCase()]?.page_count, pagesPerLanguage, `Search must cover every ${lang} page`);
}
console.log(`Verified ${pages.size} manual pages in ${Object.keys(languages).length} languages, internal links, bookmarks, sitemap and search.`);
