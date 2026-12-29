import { defineCollection } from 'astro:content';
import { z } from 'astro/zod';
import { docsLoader, i18nLoader } from '@astrojs/starlight/loaders';
import { docsSchema, i18nSchema } from '@astrojs/starlight/schema';

const diagram = z.object({
  'diagram.browser': z.string(),
  'diagram.browserLink': z.string(),
  'diagram.controller': z.string(),
  'diagram.localExecutor': z.string(),
  'diagram.executorLink': z.string(),
  'diagram.developmentMachine': z.string(),
  'diagram.buildMachine': z.string(),
  'diagram.remoteExecutor': z.string(),
  'diagram.caption': z.string(),
});

export const collections = {
  i18n: defineCollection({ loader: i18nLoader(), schema: i18nSchema({ extend: diagram }) }),
  docs: defineCollection({ loader: docsLoader(), schema: docsSchema() }),
};
