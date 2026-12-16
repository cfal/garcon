const manifest = new URL('../../web/static/site.webmanifest', import.meta.url);
const { icons } = await Bun.file(manifest).json();
const icon = icons.find(entry => entry.sizes === '512x512' && !entry.purpose);
if (!icon) throw new Error('Missing 512x512 launcher icon in site.webmanifest');
export const launcherIcon = new URL(icon.src, manifest);
