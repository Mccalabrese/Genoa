# Publishing a Genoa release

Genoa's release boundary is an annotated, signed `genoa-v*` tag created from
the merged `main` commit. The GitHub Release carries a small bootstrap asset
for the convenient installation path; signed-tag verification remains the
authoritative way to authenticate the full source tree.

## Before tagging

Start from an up-to-date, clean `main` checkout. Do not tag a feature branch:

```bash
git fetch origin
git switch main
git pull --ff-only origin main
git status --short
```

Run the relevant tests, create the signed tag, verify it locally, and push the
specific tag:

```bash
git tag -s genoa-vX.Y.Z -m "Genoa vX.Y.Z"
git verify-tag genoa-vX.Y.Z
git push origin genoa-vX.Y.Z
```

For a release candidate, use a tag such as `genoa-vX.Y.Z-rc1`. Do not use
`git push --tags`; pushing the named tag avoids publishing unrelated local
tags.

## Create the quick-install asset

After the tag exists locally, render its standalone bootstrap asset. The
renderer reads `bootstrap.sh` from the tag itself, embeds that exact tag name
and the tag's peeled 40-character commit SHA, verifies the tag against Genoa's
pinned release fingerprint, and refuses to overwrite an existing output file.
The SHA is derived automatically during rendering; maintainers do not enter it
by hand:

```bash
mkdir -p /tmp/genoa-release
./scripts/render-release-bootstrap.sh \
  genoa-vX.Y.Z /tmp/genoa-release/bootstrap.sh
sha256sum /tmp/genoa-release/bootstrap.sh
```

Create the corresponding GitHub Release and attach the generated file with the
exact asset name `bootstrap.sh`. A stable GitHub Release becomes the target of
the README's `releases/latest/download/bootstrap.sh` command. Release
candidates should be marked as prereleases and are installed through their
explicit tag URL instead.

Do not attach a bootstrap file rendered from an untagged working tree. The
asset must be produced only after its signed tag exists.

## Verification model

The quick asset is intentionally convenient, not independently verified. It
fetches only the embedded `refs/tags/<tag>`, checks that the tag resolves to
the embedded commit SHA, and checks out that commit. This prevents a moved tag
or same-named branch from silently selecting different source, while the
bootstrap asset itself still has no independent signature verification.

The verified installation path imports `genoa-pubkey.asc`, checks the published
fingerprint through an independent channel, and uses `git verify-tag` before
running the tag's source. That signed tag covers the complete source snapshot,
including the bootstrap script and every Rust tool it builds. A detached
signature for `bootstrap.sh` may be published as an additional convenience,
but it is not a substitute for verifying the tag.
