# The website

[mgao6767.github.io/rdv](https://mgao6767.github.io/rdv/), built with [Starlight](https://starlight.astro.build).

```sh
npm ci
npm run dev       # work on it in the browser
npm run build     # the whole site, in dist
npm run check     # do all links lead somewhere?
```

- The usage guide is in `src/content/docs`. It is for people who analyse data and have not used a terminal much. What it shows as an answer of rdv is what rdv wrote.
- The pages for developers come from `docs`, `FORMAT.md`, `CHANGELOG.md`, `benchmarks` and the `README.md` of the repository. Change them there. `scripts/docs.mjs` turns them into pages.
- `llms.txt` and an `index.md` beside every page are made from the same text.
- Links between pages begin at the root, such as `/start/install/`. `site.mjs` says where the site is served.

A push to `main` publishes it.
