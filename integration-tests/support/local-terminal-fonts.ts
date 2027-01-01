import { readFile } from 'node:fs/promises';
import type { BrowserContext } from 'playwright';

const MONASPACE_CDN_ORIGIN = 'https://cdn.jsdelivr.net';
const MONASPACE_FONT_DIRECTORY =
  '/gh/githubnext/monaspace@f31794b6e9e65698a062262e2f826f679dcb7070/fonts/Web%20Fonts/NerdFonts%20Web%20Fonts/Monaspace%20Neon';

const localFontByPathname = new Map<string, string>([
  [`${MONASPACE_FONT_DIRECTORY}/MonaspaceNeonNF-Regular.woff2`, 'IBMPlexMono-Regular.woff2'],
  [`${MONASPACE_FONT_DIRECTORY}/MonaspaceNeonNF-Bold.woff2`, 'IBMPlexMono-Bold.woff2'],
]);

const fontBytes = new Map<string, Promise<Buffer>>();

function localFontBytes(file: string): Promise<Buffer> {
  let pending = fontBytes.get(file);
  if (!pending) {
    pending = readFile(new URL(`../../web/src/lib/theme/assets/${file}`, import.meta.url));
    fontBytes.set(file, pending);
  }
  return pending;
}

export async function serveLocalTerminalFonts(context: BrowserContext): Promise<void> {
  await context.route(
    url => url.origin === MONASPACE_CDN_ORIGIN && localFontByPathname.has(url.pathname),
    async route => {
      const file = localFontByPathname.get(new URL(route.request().url()).pathname);
      if (!file) {
        await route.fallback();
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: 'font/woff2',
        headers: { 'Access-Control-Allow-Origin': '*' },
        body: await localFontBytes(file),
      });
    },
  );
}
