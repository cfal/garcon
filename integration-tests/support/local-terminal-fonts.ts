import { fileURLToPath } from 'node:url';
import type { BrowserContext } from 'playwright';

const cdnFont = /^https:\/\/cdn\.jsdelivr\.net\/gh\/githubnext\/monaspace@.*\/MonaspaceNeonNF-(Regular|Bold)\.woff2$/;

export async function serveLocalTerminalFonts(context: BrowserContext): Promise<void> {
  await context.route(cdnFont, async route => {
    const weight = cdnFont.exec(route.request().url())![1];
    await route.fulfill({
      path: fileURLToPath(new URL(`../../web/src/lib/theme/assets/IBMPlexMono-${weight}.woff2`, import.meta.url)),
      headers: { 'Access-Control-Allow-Origin': '*' },
    });
  });
}
