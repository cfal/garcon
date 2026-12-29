import assert from 'node:assert/strict';
import { existsSync, statSync } from 'node:fs';
import { languages, repository, site, sourceRef, translations } from '../metadata.mjs';
import { screenshots } from './screenshots';
import {
  leftoverBoldMarkers,
  manualPageProblems,
  nestedStrongMarkers,
  catalogTranslationProblems,
  missingInlineCode,
} from './site-checks';

interface Article {
  ids: string[];
  blocks: string[];
  inline: string[];
  links: string[];
  images: string[];
  title: string;
  description: string;
  paragraphs: string[];
}

const previews = new Set<string>();
const pages = new Map<string, Set<string>>();
const links = new Map<string, Set<string>>();
const articles = new Map<string, Article>();
const pageTextProblems: string[] = [];
const readme = await Bun.file('../../README.md').text();
for (const href of [site + '/', 'https://garconcode.com/']) {
  assert(readme.includes(`href="${href}"`), `README is missing ${href}`);
}
const sitemap = await Bun.file('dist/sitemap-0.xml').text();

function languageOf(route: string): string {
  const prefix = route.split('/')[1]!;
  return translations.includes(prefix) ? prefix : 'root';
}

function homeOf(language: string): string {
  return language === 'root' ? '/' : `/${language}/`;
}

function readArticle(html: string): Article {
  const article: Article = { ids: [], blocks: [], inline: [], links: [], images: [], title: '', description: '', paragraphs: [] };
  let inBlock = false;
  let inCode = false;
  new HTMLRewriter()
    .on('title', { text(chunk) { article.title += chunk.text; } })
    .on('meta[name="description"]', { element(el) { article.description = el.getAttribute('content') ?? ''; } })
    .on('.sl-markdown-content p', {
      element() {
        article.paragraphs.push('');
      },
      text(chunk) { article.paragraphs[article.paragraphs.length - 1] += chunk.text; },
    })
    .on('.sl-markdown-content [id]', { element(el) { article.ids.push(el.getAttribute('id')!); } })
    .on('.sl-markdown-content a[href]', { element(el) { article.links.push(el.getAttribute('href')!); } })
    .on('.sl-markdown-content img[src]', { element(el) { article.images.push(el.getAttribute('src')!); } })
    .on('.sl-markdown-content pre', {
      element(el) {
        inBlock = true;
        article.blocks.push('');
        el.onEndTag(() => { inBlock = false; });
      },
      text(chunk) { article.blocks[article.blocks.length - 1] += chunk.text; },
    })
    .on('.sl-markdown-content code', {
      element(el) {
        if (inBlock) return;
        inCode = true;
        article.inline.push('');
        el.onEndTag(() => { inCode = false; });
      },
      text(chunk) { if (inCode) article.inline[article.inline.length - 1] += chunk.text; },
    })
    .transform(html);
  return article;
}

async function readPage(file: string, route: string) {
  const ids = new Set<string>();
  const targets = new Set<string>();
  const html = await Bun.file(`dist/${file}`).text();
  for (const snippet of leftoverBoldMarkers(html)) pageTextProblems.push(`${route}: unrendered ** in text: ${snippet}`);
  for (const snippet of nestedStrongMarkers(html)) pageTextProblems.push(`${route}: nested <strong> in text: ${snippet}`);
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
  const home = homeOf(languageOf(route));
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

function missingFrom(expected: readonly string[], actual: readonly string[]): string[] {
  const remaining = [...actual];
  return expected.filter((value) => {
    const index = remaining.indexOf(value);
    if (index !== -1) remaining.splice(index, 1);
    return index === -1;
  });
}

function difference(expected: readonly string[], actual: readonly string[]): string[] {
  return [
    ...missingFrom(expected, actual).map((value) => `missing ${value.trim().slice(0, 100)}`),
    ...missingFrom(actual, expected).map((value) => `unexpected ${value.trim().slice(0, 100)}`),
  ];
}

const translationProblems: string[] = [];
for (const file of new Bun.Glob('**/*.{md,mdx}').scanSync('src/content/docs')) {
  if (translations.includes(file.split('/')[0]!)) {
    const source = file.slice(file.indexOf('/') + 1);
    if (!existsSync(`src/content/docs/${source}`)) translationProblems.push(`${file}: no English page`);
    continue;
  }
  const route = `/${file.replace(/(?:^|\/)index\.mdx?$|\.mdx?$/, '')}/`.replace('//', '/');
  const english = articles.get(route)!;
  for (const language of translations) {
    if (!existsSync(`src/content/docs/${language}/${file}`)) {
      translationProblems.push(`${language}/${file}: missing translation`);
      continue;
    }
    const home = homeOf(language);
    const translated = articles.get(home + route.slice(1))!;
    const internal = (href: string) => href.startsWith('/') && !href.startsWith('/screenshots/');
    const localized = translated.links.map((href) => {
      if (!internal(href)) return href;
      return href.startsWith(home) ? `/${href.slice(home.length)}` : `${href} (needs the ${home} prefix)`;
    });
    translationProblems.push(
      ...[
        ...difference(english.ids, translated.ids).map((problem) => `anchor: ${problem}`),
        ...difference(english.blocks, translated.blocks).map((problem) => `code sample: ${problem}`),
        ...missingInlineCode(english.inline, translated.inline).map((code) => `inline code: missing ${code}`),
        ...difference(english.links, localized).map((problem) => `link: ${problem}`),
        ...difference(english.images, translated.images).map((problem) => `image: ${problem}`),
        ...manualPageProblems(english, translated),
      ].map((problem) => `${language}/${file}: ${problem}`),
    );
  }
}
const nonEnglishLanguages = Object.values(languages).filter(({ lang }) => lang !== 'en').map(({ lang }) => lang);
const englishI18n = await Bun.file('src/content/i18n/en.json').json() as Record<string, unknown>;
for (const language of nonEnglishLanguages) {
  const path = `src/content/i18n/${language}.json`;
  if (!existsSync(path)) {
    translationProblems.push(`${path}: missing translation`);
    continue;
  }
  const translatedI18n = await Bun.file(path).json() as Record<string, unknown>;
  for (const problem of catalogTranslationProblems(englishI18n, translatedI18n)) {
    translationProblems.push(`${path}: ${problem}`);
  }
}
assert.equal(translationProblems.length, 0, `Translated pages must match English:\n${translationProblems.join('\n')}`);
assert.equal(pageTextProblems.length, 0, `Built pages contain unrendered ** or nested <strong>:\n${pageTextProblems.join('\n')}`);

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
