## Development

When starting the dev server, use background mode:

```
astro dev --background
```

Manage the background server with `astro dev stop`, `astro dev status`, and `astro dev logs`.

## Documentation

Full documentation: https://docs.astro.build

Consult these guides before working on related tasks:

- [Adding pages, dynamic routes, or middleware](https://docs.astro.build/en/guides/routing/)
- [Working with Astro components](https://docs.astro.build/en/basics/astro-components/)
- [Using React, Vue, Svelte, or other framework components](https://docs.astro.build/en/guides/framework-components/)
- [Adding or managing content](https://docs.astro.build/en/guides/content-collections/)
- [Adding styles or using Tailwind](https://docs.astro.build/en/guides/styling/)
- [Supporting multiple languages](https://docs.astro.build/en/guides/internationalization/)


# Genoa Agent Guidelines

## Source of Truth & Generated Files
Never edit generated website files directly. They are overwritten by `website/scripts/sync-docs.mjs` and `website/scripts/gen-repo-diagram.mjs` during `npm run sync` / `npm run build`:
- `website/src/content/docs/about.md` -> edit `README.md`
- `website/src/content/docs/start/new-to-arch.md` -> edit `docs/ARCH_GUIDE.md`
- `website/src/content/docs/start/install.md` -> edit `docs/INSTALL.md`
- `website/src/content/docs/contributing/index.md` -> edit `docs/CONTRIBUTING.md`
- `website/src/content/docs/contributing/architecture.md` -> edit `sysScripts/*/Cargo.toml` or `website/scripts/gen-repo-diagram.mjs`
- `website/src/content/docs/reference/*` -> edit the corresponding file in `docs/`
- `website/public/screenshots/*` -> edit `screenshots/`

Do not modify `website/scripts/sync-docs.mjs` or `website/scripts/gen-repo-diagram.mjs` unless explicitly asked.

## Documentation Invariants
- `docs/MANUAL_INSTALL.md` is updated automatically by `scripts/sync-manual-pkglist.sh`. Always read `scripts/sync-manual-pkglist.sh` before editing `docs/MANUAL_INSTALL.md`, preserve its exact HTML comment markers intact, and never hand-edit the generated package list block inside those markers.
- Document only behavior verified directly in `bootstrap.sh`, `scripts/`, and `sysScripts/`. Never invent flags, paths, wallet addresses, donation URLs, or social media handles.
- Keep prose concrete and technical—avoid generic marketing copy or filler.

## Verification Before Finishing
- **Website changes:** Run `cd website && npm run build` and confirm it succeeds with zero errors and zero new warnings.
- **Rust crate metadata/code changes:** Do not modify `Cargo.lock` unless asked; verify affected crates still pass `cargo test --locked` and `cargo clippy --all-targets --locked -- -D warnings`.
- **Shell script changes:** Run `shellcheck -x bootstrap.sh sidebar-toggle scripts/*.sh tests/test-bootstrap.sh` and `./tests/test-bootstrap.sh`.
