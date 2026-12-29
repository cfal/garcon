import { readdirSync, readFileSync } from 'node:fs';

const catalogRoot = new URL('./src/content/i18n/', import.meta.url);
const readCatalog = (locale) => JSON.parse(readFileSync(new URL(`${locale}.json`, catalogRoot), 'utf8'));
const english = readCatalog('en');
const catalogs = Object.fromEntries(
  readdirSync(catalogRoot)
    .filter((file) => file.endsWith('.json') && file !== 'en.json')
    .map((file) => file.slice(0, -'.json'.length))
    .sort()
    .map((locale) => [locale, readCatalog(locale)]),
);

const groups = [
  { key: 'start', items: ['index', 'getting-started', 'installation', 'concepts', 'workflows'] },
  { key: 'workspace', items: ['workspace', 'chats', 'queues-and-steering', 'permissions', 'chat-map', 'boards', 'canvases', 'tickets'] },
  { key: 'context', items: ['switching-agents', 'search', 'preambles', 'snippets', 'history-and-sharing'] },
  { key: 'development', items: ['files', 'browser', 'git', 'pull-requests', 'terminals', 'shell'] },
  { key: 'agents', items: ['agents', 'providers', 'local-models'] },
  { key: 'machines', items: ['executors', 'executors/connect', 'executor-docker', 'executors/providers', 'executors/handoffs'] },
  { key: 'automation', items: ['commands', 'skills', 'garcon-amp', 'agent-commands', 'schedules', 'garcon-script', 'cli'] },
  { key: 'operations', items: ['deployment', 'services', 'security', 'backups', 'troubleshooting'] },
  { key: 'reference', items: ['settings', 'notifications', 'slash-commands', 'keyboard-shortcuts', 'configuration', 'cli-reference'] },
  { key: 'website', link: 'https://garconcode.com/' },
];

export const sidebar = groups.map(({ key, ...group }) => ({
  label: english[`sidebar.${key}`],
  translations: Object.fromEntries(
    Object.entries(catalogs).map(([locale, catalog]) => [locale, catalog[`sidebar.${key}`]]),
  ),
  ...group,
}));
