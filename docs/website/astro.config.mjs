import { satteri } from '@astrojs/markdown-satteri';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import { languages, repository, site, sourceRef } from './metadata.mjs';
import { sidebar } from './sidebar.mjs';

export default defineConfig({
  site,
  vite: { server: { fs: { allow: ['.', '../../screenshots'] } } },
  trailingSlash: 'always',
  markdown: { processor: satteri({ features: { attributes: true } }) },
  integrations: [starlight({
    title: 'Garcon Docs',
    locales: languages,
    customCss: ['./src/theme.css'],
    disable404Route: true,
    favicon: '/favicon.svg',
    social: [{ icon: 'github', label: 'Garcon on GitHub', href: repository }],
    components: { SiteTitle: './src/components/SiteTitle.astro' },
    head: [{ tag: 'meta', attrs: { name: 'garcon-source-ref', content: sourceRef } }],
    sidebar,
  })],
});
