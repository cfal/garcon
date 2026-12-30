# Garcon manual

This standalone Astro and Starlight project serves [docs.garconcode.com](https://docs.garconcode.com/). Product pages live at [garconcode.com](https://garconcode.com/). The application in `web/` and its native server build independently.

## Local development

Use Node 24 and Bun 1.4.5. From `docs/website/` run:

```sh
bun install --frozen-lockfile
bun run dev
```

Run `bun run check` to build and validate the static site. Use `bun run preview` to try Pagefind search against the built index. Both servers listen on all interfaces.

Edit articles in `src/content/docs/` and keep the sidebar in `sidebar.mjs` in reading order. Link to the manual root as `/` and articles as `/installation/`, including the trailing slash. Edit the CLI reference in [docs/cli.md](../cli.md). Development startup and production builds regenerate its manual page. Restart the dev server after changing that source.

## Translations

`languages` in `metadata.mjs` configures the language selector. Each translated article mirrors the English path under `src/content/docs/<prefix>/`. Translated labels for the search box, diagrams and sidebar groups live in `src/content/i18n/<locale>.json`; `sidebar.mjs` builds the sidebar from those catalogs. Translate the CLI reference in `docs/cli.<prefix>.md`, which keeps its own `title` and `description`.

Give each translated heading its English anchor, and prefix internal links and card addresses with the language:

```md
## 安装 {#install}

[配置提供商](/zh-cn/providers/)
```

`bun run check` compares every translation with English and reports missing pages, changed anchors, code samples, links and images. Starlight silently shows English for a missing page, so the check looks at source files as well as built pages.

## Shared images

Development and build startup copy the Jade favicon from `web/src/lib/assets/favicon.svg` and the full-resolution PNGs listed in `scripts/screenshots.ts` from the repository's `screenshots/` directory into `public/`. Edit the originals and restart after changes. No application build is required.

For a top-level article, use a relative Markdown image so Astro optimizes the preview, wrapped in a link to the original. The site check verifies the root README references, linked previews and built files.

```md
[![Chats grouped by progress on a board](../../../../../screenshots/readme-chat-board-light.png)](/screenshots/readme-chat-board-light.png)
```

## Publishing

The [documentation workflow](../../.github/workflows/docs.yml) checks pull requests and pushes to `main`. A separate publisher in `garconcode/garconcode.github.io` can select a successful push of `docs.yml`, check out that exact Garcon commit, and run the following in `docs/website/`:

```sh
bun install --frozen-lockfile
GARCON_DOCS_REF="$(git rev-parse HEAD)" bun run check
```

Publish only `docs/website/dist/` at the domain root. The full lowercase SHA identifies the development revision in the header and source links. Local builds default to the checkout's HEAD. The publisher owns GitHub Pages settings, custom domain and rollback.

## Redirects at cutover

Configure the old host to redirect `/docs` to `https://docs.garconcode.com/` and `/docs/<path>` to `https://docs.garconcode.com/<path>/`. Normalize existing trailing slashes and legacy `.html` suffixes. Apply these exceptions first:

| Old path | Destination on docs.garconcode.com |
| --- | --- |
| `/guide` | `/workspace/` |
| `/commands` | `/commands/` |
| `/install` | `/installation/` |
| `/docs/quickstart` | `/getting-started/` |
| `/docs/find` | `/` (use the search dialog) |

Preserve queries and fragment navigation. Pagefind runs in the browser and does not serve the former search results endpoint. Keep product routes on `garconcode.com`. For example, `/agents` is a product page while `/docs/agents` is a manual article.
