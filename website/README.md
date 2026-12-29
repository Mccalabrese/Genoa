# Genoa website

Astro and Starlight publish the site at [genoa-linux.github.io/Genoa/](https://genoa-linux.github.io/Genoa/).

## Local development

Run these commands from `website/` with a current Node.js LTS installation.

```sh
npm ci
npm run build
npm run preview
```

Open the preview URL with `/Genoa/` appended. For live editing, run `npm run dev -- --background`. Use `npm run astro -- dev stop` to stop the development server.

## Editing the site

- The homepage is `src/content/docs/index.mdx`. It uses the splash header, harbor illustration, desktop gallery, tools, and guides in `src/components/`.
- The project README generates `/Genoa/about/`. Edit the repository README, the Markdown files in `docs/`, and the originals under `screenshots/`. Running `npm run sync` refreshes the generated files.
- Edit the root `SECURITY.md` for `/Genoa/security/` and `docs/THREAT_MODEL.md` for `/Genoa/reference/threat-model/`. The sync step also converts the root `logo.svg` to the 192 × 192 PNG favicon.
- The tool directory reads the manifests, binary targets, and service files in `sysScripts/` during the build. Set a friendly name, icon, and summary in `src/tools.ts`. New crates appear even without an entry.
- Edit the contributor guide in `docs/CONTRIBUTING.md` at the repo root. The architecture map and homepage share `src/inventory.mjs`. The map also reads local Cargo dependencies, user service commands, and literal launcher calls in the sidebar, Settings and managed compositor templates. Update `scripts/gen-repo-diagram.mjs` for relationships that need context, such as shared cache files. Include new input paths in the Pages workflow so those changes trigger a build.
- Add a tool screenshot as `screenshots/<directory-name>.png` at the repository root. The drawer checks that name first, then a configured legacy filename, then executable names such as `genoa-packages.png`. A camera marks each tool with a screenshot. The desktop gallery uses `niri.png`, `sway.png`, and `gnome.png`.
- The production build checks the landing page, tool coverage, and local page and asset links. Run `npm run postbuild` to repeat these checks against the current build.

## Publishing

In [Settings → Pages](https://github.com/genoa-linux/Genoa/settings/pages), set **Build and deployment → Source** to **GitHub Actions**. Branch publishing can overwrite the Astro site with the root README on any push to main.

[Deploy Website](https://github.com/genoa-linux/Genoa/actions/workflows/deploy-site.yml) checks the publishing source and deploys the built site when website inputs change on main. After changing the Pages setting, run the workflow on main or merge the website PR. Verify that the project root shows the desktop gallery and that About contains the README.

### Google Search favicon

[Google uses one favicon per hostname](https://developers.google.com/search/docs/appearance/favicon-in-search). The project publishes its logo at `/Genoa/favicon.png`. To use it across `genoa-linux.github.io`, the [organization Pages site](https://docs.github.com/en/pages/getting-started-with-github-pages/what-is-github-pages#types-of-github-pages-sites) must also declare it on its homepage.

After deploying Genoa, an organization owner can publish [this example homepage](github-pages-root/index.html) from the separate `genoa-linux.github.io` repository. If a homepage already exists, add just its icon link. Verify that both the root page and the PNG load publicly, then request a recrawl of the root URL in Search Console. The project stays at `/Genoa/`.
