# Writ Launch Site

Static documentation-style launch page for Writ. No framework, no build step, no external requests.

## Files

- `index.html` — Page markup and static code/CLI examples.
- `style.css` — Light/dark semantic tokens (`prefers-color-scheme` plus manual toggle) and responsive layout.
- `main.js` — Theme toggle, `.writ` and CLI syntax highlighting, copy button, and rendering of `data.json`.
- `data.json` — All benchmark numbers, sample metadata (`label`, `n`, `date`), and external link targets.
- `SOURCES.md` — Exact commands and source files used to produce every snippet on the page.

## Preview locally

Because `main.js` fetches `./data.json`, serve `site/` over HTTP rather than opening `index.html` via `file://`:

```sh
cd site
python3 -m http.server 8000
```

Then open `http://127.0.0.1:8000/`.

## Updating benchmark numbers

All numbers in **The problem, measured** come from `site/data.json` so pilot results can be replaced by the full benchmark without editing HTML:

1. Update `benchmark.status` (for example `"pilot"` to `"full"`), `benchmark.date`, `benchmark.source_note`, `benchmark.sample_caveat`, and `benchmark.summary_finding`.
2. Update `benchmark.conditions[*].rows` (each row carries `label`, `n`, and `date`).
3. Update `benchmark.chart_series` with the matching silent-bug counts, `n`, `display`, `label`, and `date`.
4. Reload the preview and check both the chart and table.

## Replacing placeholder links before publishing

External links (`github`, `docs`, `reference`, `trust`, `red_team`, `cli`) currently use `"#"` in `site/data.json` with a `todo` field. Replace each `href` with the final public URL and remove the `todo` key before publishing.
