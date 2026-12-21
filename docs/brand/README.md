# Garcon logo

[Jade](garcon-jade.svg) pairs `#00564D` on the left with `#07976A` on the right. Keep the original aspect ratio and colors across themes.

- The repository README uses the [transparent PNG](garcon-jade.png) at 156 px wide.
- The [transparent avatar](garcon-jade-avatar.png) is 1024 × 1024 px with 8% padding on each side for circular crops.
- Browser, in-app, PWA and native icons center the mark on a rounded white square for contrast on light and dark surfaces.
- Apple touch and maskable PWA icons use a full-bleed white background. The mark spans 68% of the width to fit within the central 80% diameter safe circle.

## Regenerate

Run from the repository root with Python 3, Bun and `rsvg-convert` from librsvg installed.

```sh
python3 scripts/create-logo.py 00564D 07976A -o docs/brand/garcon-jade.svg
bun scripts/generate-brand-assets.ts
```

The second command renders the README and avatar PNGs, the in-app SVG and the browser icons. It updates the app shell and web manifest and removes superseded exports. Filenames in `web/static/icons/` include the first 12 hex digits of the file's SHA-256 digest for immutable caching.

The native build reads the regular 512 px PNG from the manifest and passes it to Tauri to generate platform icons.
