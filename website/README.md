# SystemCircuit website

The project website: marketing, documentation, guides, reference, and contributor docs in one
[Astro Starlight](https://starlight.astro.build) site. Published at
<https://manish0jha.github.io/SystemCircuit/> by `.github/workflows/website.yml`.

```bash
npm install
npm run dev          # http://localhost:4321/SystemCircuit/
npm run build        # static site in dist/
npm run check-links  # after a build: fails on any broken internal link
```

- Pages live in `src/content/docs/<section>/`; the sidebar is defined in `astro.config.mjs`.
- Internal links must include the base path, e.g. `/SystemCircuit/guides/import-traces/`.
- Mermaid is not rendered; use tables or `text` code blocks for diagrams.
- Landing page: `src/content/docs/index.mdx`, hero in `src/components/Hero.astro` and
  `src/components/CircuitTrace.astro` (drawn from `fixtures/synthetic/worked_example.json`).

See the "Writing docs" page on the site for style rules.
