import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { repository, site, sourceRef } from './metadata.mjs';

export default defineConfig({
  site,
  vite: { server: { fs: { allow: ['.', '../../screenshots'] } } },
  trailingSlash: 'always',
  integrations: [starlight({
    title: 'Garcon Docs',
    customCss: ['./src/theme.css'],
    disable404Route: true,
    favicon: '/favicon.svg',
    social: [{ icon: 'github', label: 'Garcon on GitHub', href: repository }],
    components: { SiteTitle: './src/components/SiteTitle.astro' },
    head: [{ tag: 'meta', attrs: { name: 'garcon-source-ref', content: sourceRef } }],
    sidebar: [
      { label: 'Start', items: ['index', 'getting-started', 'installation', 'concepts', 'workflows'] },
      { label: 'Workspace', items: ['workspace', 'chats', 'queues-and-steering', 'permissions', 'chat-map', 'boards', 'canvases', 'tickets'] },
      { label: 'Context', items: ['switching-agents', 'search', 'preambles', 'snippets', 'history-and-sharing'] },
      { label: 'Development', items: ['files', 'browser', 'git', 'terminals', 'shell', 'pull-request-reviews'] },
      { label: 'Agents & providers', items: ['agents', 'providers', 'local-models'] },
      { label: 'Machines', items: ['executors', 'executors/connect', 'executor-docker', 'executors/providers', 'executors/handoffs'] },
      { label: 'Automation', items: ['commands', 'skills', 'garcon-amp', 'agent-commands', 'schedules', 'garcon-script', 'cli'] },
      { label: 'Operations', items: ['deployment', 'services', 'security', 'backups', 'troubleshooting'] },
      { label: 'Reference', items: ['settings', 'notifications', 'slash-commands', 'keyboard-shortcuts', 'configuration', 'cli-reference'] },
      { label: 'Garcon website', link: 'https://garconcode.com/' },
    ],
  })],
});
