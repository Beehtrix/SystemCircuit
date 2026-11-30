---
title: Documentation
description: How the SystemCircuit website is built and deployed, where pages and the sidebar live, and the writing rules for docs.
---

SystemCircuit has two layers of documentation:

- **This website**, for people using and contributing to SystemCircuit. It lives in `website/`.
- **Design documents** in [`docs/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/docs), including the architecture decision records in [`docs/adr/`](https://github.com/Manish0Jha/SystemCircuit/tree/main/docs/adr) and build reports in `docs/dev/`. These record why things are the way they are. Link to them from the website rather than copying them.

## How the website works

The site is built with [Astro Starlight](https://starlight.astro.build/). Each Markdown or MDX file under `website/src/content/docs/` becomes a page, and its path becomes the URL.

| What | Where |
| :--- | :--- |
| Pages | `website/src/content/docs/<section>/<page>.md`, for example `guides/compare-releases.md` |
| Sidebar order and labels | The `sidebar` array in `website/astro.config.mjs` |
| Home page | `website/src/content/docs/index.mdx` |
| Theme and components | `website/src/styles/` and `website/src/components/` |
| Internal link checker | `website/scripts/check-links.mjs` |

A new page does not appear in the sidebar until you add its slug to `astro.config.mjs`.

## Run it locally

You need Node.js. CI builds the site with Node 24.

```bash
cd website
npm install
npm run dev
```

The dev server prints a local URL; pages are served under `/SystemCircuit/`. To check a production build and its links:

```bash
npm run build
npm run check-links
```

`check-links` reads `website/dist/` and fails if any page links to an internal page or asset that does not exist.

## Base path and links

The site is published as a GitHub Pages project site at `https://manish0jha.github.io/SystemCircuit/`, so every URL starts with `/SystemCircuit/`. The `site` and `base` values are set in `astro.config.mjs`, and `trailingSlash` is `always`.

Write internal links as absolute paths that include the base path and end with a slash:

```md
See [compare releases](/SystemCircuit/guides/compare-releases/).
```

Links without the base path or the trailing slash break on the published site. Link to files in the repository with full GitHub URLs, for example `https://github.com/Manish0Jha/SystemCircuit/blob/main/deny.toml`.

:::note
Hosting the site somewhere else, such as a custom domain served at `/`, means changing `site` and `base` in `astro.config.mjs`, the base in `scripts/check-links.mjs`, and every internal link in the content.
:::

## Deployment

The Pages workflow, `.github/workflows/website.yml`, runs on pull requests and pushes to `main` that touch `website/`. It runs `npm ci`, `npm run build`, and `npm run check-links`. On `main` it uploads `website/dist` and deploys it to GitHub Pages. A pull request that breaks the build or a link fails this check.

## Page format

Every page starts with frontmatter:

```md
---
title: Compare two releases
description: One sentence, under 160 characters, that says what the page covers.
---
```

- Use sentence-case headings (`## Run the tests`, not `## Run The Tests`).
- Give every code fence a language, such as `bash`, `yaml`, `json`, or `text`.
- Use Starlight asides for notes and warnings: `:::note`, `:::tip`, and `:::caution`.
- Do not use Mermaid; it is not set up. Use a table, a list, or plain text instead.
- Rename a page to `.mdx` only if you need Starlight components.

## Writing style

- **Be plain and direct.** Write in the second person ("you"). Short sentences, no marketing language, no emojis.
- **Verify every command.** Copy flags and paths from the code or from a run you did, not from memory. If you could not run it, say so.
- **Be honest about status.** Say what is verified locally, what is verified only against emulators, and what is untested. Do not describe a design target as a measured result.
- **Keep caveats visible.** SystemCircuit's outputs never hide warnings; the docs should not either.
- **Be fair about other tools.** Claims about other projects need a link to their official docs, and "not documented" is better than a guess.
- **Use descriptive link text.** Link the words that describe the target, not "click here".

## Decision records

Changes to shared contracts, graph semantics, clock and completeness rules, alignment, or the public CLI or HTTP v1 API need a decision record in `docs/adr/`. See [governance](/SystemCircuit/contribute/governance/) for the list of current records.
