import { readFileSync } from 'node:fs';
import { languages } from './metadata.mjs';

const catalogs = Object.values(languages).map(({ lang }) =>
  [lang, JSON.parse(readFileSync(new URL(`./src/content/i18n/${lang}.json`, import.meta.url), 'utf8'))]);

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

export const sidebar = groups.map(({ key, ...group }) => {
  const translations = Object.fromEntries(catalogs.map(([lang, catalog]) => [lang, catalog[`sidebar.${key}`]]));
  return { label: translations.en, translations, ...group };
});
