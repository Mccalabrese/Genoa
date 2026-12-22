#!/usr/bin/env bash
# Render the standalone bootstrap.sh asset for one already-created Genoa tag.
# The resulting file is meant to be attached to that GitHub Release as exactly
# "bootstrap.sh"; it is intentionally not committed back into the repository.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "Usage: $0 <genoa-vX.Y.Z tag> <output path>" >&2
  exit 2
fi

RELEASE_TAG="$1"
RAW_OUTPUT_PATH="$2"
ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
PLACEHOLDER='__GENOA_RELEASE_TAG__'
COMMIT_PLACEHOLDER='__GENOA_RELEASE_COMMIT__'
RELEASE_SIGNER_FINGERPRINT='744CD469098D940E32A519F44E957FACF379B7A8'
RELEASE_TAG_REGEX='^genoa-v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$'

if [[ ! "$RELEASE_TAG" =~ $RELEASE_TAG_REGEX ]]; then
  echo "Refusing invalid Genoa release tag: $RELEASE_TAG" >&2
  exit 1
fi

# Resolve output path before changing directories so relative paths work safely.
OUTPUT_DIR_RAW="$(dirname -- "$RAW_OUTPUT_PATH")"
OUTPUT_NAME="$(basename -- "$RAW_OUTPUT_PATH")"
if [[ ! -d "$OUTPUT_DIR_RAW" ]]; then
  echo "Output directory does not exist: $OUTPUT_DIR_RAW" >&2
  exit 1
fi

OUTPUT_DIR="$(cd -- "$OUTPUT_DIR_RAW" && pwd)"
OUTPUT_PATH="$OUTPUT_DIR/$OUTPUT_NAME"
if [[ -e "$OUTPUT_PATH" || -L "$OUTPUT_PATH" ]]; then
  echo "Refusing to overwrite existing output: $OUTPUT_PATH" >&2
  exit 1
fi

cd -- "$ROOT_DIR"
REF="refs/tags/$RELEASE_TAG"

if ! git rev-parse --verify --quiet "$REF^{tag}" >/dev/null; then
  echo "Annotated release tag does not exist locally: $RELEASE_TAG" >&2
  exit 1
fi

if ! command -v gpg >/dev/null 2>&1; then
  echo "GnuPG is required to verify the release tag." >&2
  exit 1
fi

VERIFY_KEYRING="$(mktemp -d)"
TEMPLATE=""
RENDERED=""
cleanup() {
  if [[ -n "$TEMPLATE" ]]; then
    rm -f -- "$TEMPLATE"
  fi
  if [[ -n "$RENDERED" ]]; then
    rm -f -- "$RENDERED"
  fi
  rm -rf -- "$VERIFY_KEYRING"
}
trap cleanup EXIT
chmod 700 "$VERIFY_KEYRING"

# Import the release key from the tag itself and require strictly one primary key
# matching the pinned fingerprint.
git show "$REF:genoa-pubkey.asc" \
  | GNUPGHOME="$VERIFY_KEYRING" gpg --batch --no-autostart --import >/dev/null 2>&1

KEYRING_KEYS="$(GNUPGHOME="$VERIFY_KEYRING" gpg --batch --no-autostart --with-colons --list-keys)"
if ! printf '%s\n' "$KEYRING_KEYS" | awk -F: \
  -v expected="$RELEASE_SIGNER_FINGERPRINT" '
  $1 == "pub" {
    pub_count++
    awaiting_primary_fpr = 1
    next
  }
  $1 == "sub" {
    awaiting_primary_fpr = 0
    next
  }
  $1 == "fpr" && awaiting_primary_fpr {
    primary_fpr = $10
    awaiting_primary_fpr = 0
  }
  END {
    exit !(pub_count == 1 && primary_fpr == expected)
  }
'; then
  echo "Genoa release-key fingerprint mismatch; refusing to render." >&2
  exit 1
fi

if ! VERIFIED_TAG="$(GNUPGHOME="$VERIFY_KEYRING" git -c gpg.minTrustLevel=undefined \
  verify-tag --format='%(tag)' "$REF")"; then
  echo "Release tag $RELEASE_TAG did not verify." >&2
  exit 1
fi

if [[ "$VERIFIED_TAG" != "$RELEASE_TAG" ]]; then
  echo "Signed tag name mismatch (expected $RELEASE_TAG, got $VERIFIED_TAG)." >&2
  exit 1
fi

TEMPLATE="$(mktemp)"
RENDERED="$(mktemp)"
git show "$REF:bootstrap.sh" > "$TEMPLATE"

PLACEHOLDER_COUNT="$(grep -cF -- "$PLACEHOLDER" "$TEMPLATE" || true)"
if [[ "$PLACEHOLDER_COUNT" -ne 1 ]]; then
  echo "Expected exactly 1 placeholder in $RELEASE_TAG:bootstrap.sh, found $PLACEHOLDER_COUNT." >&2
  exit 1
fi
COMMIT_PLACEHOLDER_COUNT="$(grep -cF -- "$COMMIT_PLACEHOLDER" "$TEMPLATE" || true)"
if [[ "$COMMIT_PLACEHOLDER_COUNT" -ne 1 ]]; then
  echo "Expected exactly 1 commit placeholder in $RELEASE_TAG:bootstrap.sh, found $COMMIT_PLACEHOLDER_COUNT." >&2
  exit 1
fi

RELEASE_COMMIT="$(git rev-parse --verify "$REF^{commit}")"
if [[ ! "$RELEASE_COMMIT" =~ ^[0-9a-f]{40}$ ]]; then
  echo "Resolved an invalid release commit for $RELEASE_TAG." >&2
  exit 1
fi

sed \
  -e "s/${PLACEHOLDER}/${RELEASE_TAG}/g" \
  -e "s/${COMMIT_PLACEHOLDER}/${RELEASE_COMMIT}/g" \
  "$TEMPLATE" > "$RENDERED"
if grep -qE '__GENOA_RELEASE_(TAG|COMMIT)__' "$RENDERED"; then
  echo "Rendered bootstrap still contains release placeholders." >&2
  exit 1
fi
bash -n "$RENDERED"

install -m 0755 -- "$RENDERED" "$OUTPUT_PATH"
echo "Rendered $OUTPUT_PATH for $RELEASE_TAG"
