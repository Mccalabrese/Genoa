#!/usr/bin/env bash
set -euo pipefail
export GIT_CONFIG_GLOBAL=/dev/null
export GIT_CONFIG_SYSTEM=/dev/null
ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
TMP_ROOT="$(mktemp -d)"
TEST_GNUPG=""
ATTACKER_GNUPG=""
# shellcheck disable=SC2329
cleanup() {
  if [[ -n "$TEST_GNUPG" ]]; then
    gpgconf --homedir "$TEST_GNUPG" --kill gpg-agent 2>/dev/null || true
  fi
  if [[ -n "$ATTACKER_GNUPG" ]]; then
    gpgconf --homedir "$ATTACKER_GNUPG" --kill gpg-agent 2>/dev/null || true
  fi
  rm -rf -- "$TMP_ROOT"
}
trap cleanup EXIT

PASS_COUNT=0
FAIL_COUNT=0

pass() {
  PASS_COUNT=$((PASS_COUNT + 1))
  printf '  [PASS] %s\n' "$1"
}

fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  printf '  [FAIL] %s\n' "$1" >&2
}

assert_ok() {
  local name="$1"
  shift
  if "$@"; then
    pass "$name"
  else
    fail "$name"
  fi
}

assert_fail() {
  local name="$1"
  shift
  local rc=0
  "$@" || rc=$?
  if [[ "$rc" -eq 0 ]]; then
    fail "$name (expected failure, got exit 0)"
  elif [[ "$rc" -eq 127 ]]; then
    fail "$name (command not found — exit 127)"
  else
    pass "$name"
  fi
}

make_git_repo() {
  local dir="$1"
  mkdir -p "$dir/sysScripts/install-wizard"
  git -C "$dir" init -q -b main
  git -C "$dir" config user.name "Genoa Test"
  git -C "$dir" config user.email "test@example.invalid"
  touch "$dir/sysScripts/install-wizard/Cargo.toml"
  cp "$ROOT_DIR/bootstrap.sh" "$dir/bootstrap.sh"
  git -C "$dir" add .
  git -C "$dir" commit -q -m "initial"
}

echo "==> 1. Repository invariants"

assert_ok "root and updater genoa-pubkey.asc match" \
  cmp -s "$ROOT_DIR/genoa-pubkey.asc" "$ROOT_DIR/sysScripts/updater/assets/genoa-pubkey.asc"

# shellcheck disable=SC2329
check_all_lockfiles_tracked() {
  local manifest dir
  for manifest in "$ROOT_DIR"/sysScripts/*/Cargo.toml; do
    dir="$(dirname "$manifest")"
    git -C "$ROOT_DIR" ls-files --error-unmatch "${dir#"$ROOT_DIR"/}/Cargo.lock" >/dev/null 2>&1 || {
      echo "Untracked or missing Cargo.lock in $dir" >&2
      return 1
    }
  done
}
assert_ok "every sysScripts crate has a Git-tracked Cargo.lock" check_all_lockfiles_tracked

echo "==> 2. bootstrap.sh unit tests"

# shellcheck source=/dev/null
source "$ROOT_DIR/bootstrap.sh"

# shellcheck disable=SC2329
check_scripts_executable() {
  local f
  for f in bootstrap.sh sidebar-toggle scripts/*.sh tests/test-bootstrap.sh; do
    [[ -x "$ROOT_DIR/$f" ]] || { echo "Not executable: $f" >&2; return 1; }
  done
}
assert_ok "entry-point and helper scripts are executable (100755)" check_scripts_executable

# shellcheck disable=SC2329
test_resolve_metadata() {
  local GENOA_RELEASE_TAG="$1"
  local GENOA_RELEASE_COMMIT="$2"
  local expected_tag="${3-}"
  local expected_commit="${4-}"

  resolve_release_metadata 2>/dev/null || return 1
  if [[ $# -ge 3 ]]; then
    [[ "$GENOA_RELEASE_TAG" == "$expected_tag" && "$GENOA_RELEASE_COMMIT" == "$expected_commit" ]]
  fi
}

assert_ok "unstamped placeholder resolves to empty" \
  test_resolve_metadata "__GENOA_RELEASE_TAG__" "__GENOA_RELEASE_COMMIT__" "" ""

assert_ok "valid stable tag resolves" \
  test_resolve_metadata "genoa-v1.2.3" "0123456789abcdef0123456789abcdef01234567" \
    "genoa-v1.2.3" "0123456789abcdef0123456789abcdef01234567"

assert_ok "valid RC tag resolves" \
  test_resolve_metadata "genoa-v1.2.3-rc2" "0123456789abcdef0123456789abcdef01234567"

assert_fail "rejects non-RC prerelease suffix" \
  test_resolve_metadata "genoa-v1.2.3-beta1" "0123456789abcdef0123456789abcdef01234567"

assert_fail "rejects half-stamped release metadata" \
  test_resolve_metadata "genoa-v1.2.3" "__GENOA_RELEASE_COMMIT__"

assert_fail "rejects invalid release commit" \
  test_resolve_metadata "genoa-v1.2.3" "not-a-commit"

# Test checkout_is_clean_release_tag & checkout_matches_release
REPO_A="$TMP_ROOT/repo-a"
make_git_repo "$REPO_A"
git -C "$REPO_A" tag -a genoa-v1.0.0 -m "release 1.0.0"

assert_ok "clean annotated release tag passes" \
  checkout_is_clean_release_tag "$REPO_A"

# shellcheck disable=SC2034
GENOA_RELEASE_TAG="genoa-v1.0.0"
GENOA_RELEASE_COMMIT="$(git -C "$REPO_A" rev-parse HEAD)"
assert_ok "stamped release matches clean tagged checkout" \
  checkout_matches_release "$REPO_A"

# Dirty working tree must fail both checks
echo "dirty" > "$REPO_A/untracked.txt"
assert_fail "dirty working tree fails checkout_is_clean_release_tag" \
  checkout_is_clean_release_tag "$REPO_A"
assert_fail "dirty working tree fails checkout_matches_release" \
  checkout_matches_release "$REPO_A"
rm -f "$REPO_A/untracked.txt"

# Untagged commit ahead of release tag must fail (guards against missing --exact-match)
echo "dev" > "$REPO_A/dev.txt"
git -C "$REPO_A" add dev.txt
git -C "$REPO_A" commit -q -m "dev commit"
assert_fail "commit ahead of tag fails checkout_is_clean_release_tag" \
  checkout_is_clean_release_tag "$REPO_A"
assert_fail "commit ahead of tag fails checkout_matches_release" \
  checkout_matches_release "$REPO_A"

# A local tag cannot spoof a checkout at a different commit.
git -C "$REPO_A" tag -f genoa-v1.0.0 HEAD >/dev/null
assert_fail "local tag cannot spoof stamped commit" \
  checkout_matches_release "$REPO_A"

# Test the staged release clone against a local origin, including mismatch cleanup.
REPO_PIN_SOURCE="$TMP_ROOT/repo-pin-source"
make_git_repo "$REPO_PIN_SOURCE"
git -C "$REPO_PIN_SOURCE" tag -a genoa-v3.0.0 -m "release 3.0.0"
GENOA_RELEASE_TAG="genoa-v3.0.0"
GENOA_RELEASE_COMMIT="$(git -C "$REPO_PIN_SOURCE" rev-parse HEAD)"
# shellcheck disable=SC2034 # clone_pinned_release reads this sourced-script global.
NEW_REPO_URL="$REPO_PIN_SOURCE"
CLONE_PARENT="$TMP_ROOT/clone-tests"
mkdir -p "$CLONE_PARENT"
ORIGINAL_PWD="$PWD"
cd "$CLONE_PARENT"

test_clone_commit_matches() {
  [ -d "Genoa-matching/sysScripts/install-wizard" ] \
    && [ "$(git -C Genoa-matching rev-parse HEAD)" = "$GENOA_RELEASE_COMMIT" ]
}

test_failed_clone_cleans_staging() {
  [ ! -e "Genoa-mismatch" ] \
    && [ -z "$(find . -maxdepth 1 -type d -name '.genoa-bootstrap.*' -print -quit)" ]
}

assert_ok "staged clone accepts matching pinned tag" \
  clone_pinned_release "Genoa-matching"
assert_ok "matching staged clone checks out pinned commit" \
  test_clone_commit_matches

GENOA_RELEASE_COMMIT="0000000000000000000000000000000000000000"
assert_fail "staged clone rejects mismatched tag commit" \
  clone_pinned_release "Genoa-mismatch"
assert_ok "mismatched staged clone cleans up staging directory" \
  test_failed_clone_cleans_staging
cd "$ORIGINAL_PWD"

# Lightweight (unsigned) tag must fail checkout_is_clean_release_tag
git -C "$REPO_A" tag genoa-v1.0.1
assert_fail "lightweight tag fails checkout_is_clean_release_tag" \
  checkout_is_clean_release_tag "$REPO_A"

# Annotated tag with invalid name must fail
git -C "$REPO_A" tag -a genoa-v1.0.2-wip -m "wip"
assert_fail "invalid annotated tag name fails checkout_is_clean_release_tag" \
  checkout_is_clean_release_tag "$REPO_A"

echo "==> 3. render-release-bootstrap.sh GPG end-to-end tests"

TEST_GNUPG="$TMP_ROOT/gnupg"
mkdir -p "$TEST_GNUPG"
chmod 700 "$TEST_GNUPG"

# Generate an ephemeral primary (cert) + subkey (sign) pair to test subkey handling too
if ! GNUPGHOME="$TEST_GNUPG" gpg --batch --gen-key >"$TMP_ROOT/gpg-primary.log" 2>&1 <<'EOF'
%no-protection
Key-Type: eddsa
Key-Curve: ed25519
Key-Usage: cert
Subkey-Type: eddsa
Subkey-Curve: ed25519
Subkey-Usage: sign
Name-Real: Genoa CI Primary
Name-Email: ci-primary@example.invalid
Expire-Date: 0
%commit
EOF
then
  cat "$TMP_ROOT/gpg-primary.log" >&2
  exit 1
fi

PRIMARY_FPR="$(GNUPGHOME="$TEST_GNUPG" gpg --batch --no-autostart --with-colons --list-keys \
  | awk -F: '$1 == "pub" { p = 1; next } $1 == "fpr" && p { print $10; exit }')"


# Generate a second attacker key for keyring-injection negative testing
ATTACKER_GNUPG="$TMP_ROOT/attacker-gnupg"
mkdir -p "$ATTACKER_GNUPG"
chmod 700 "$ATTACKER_GNUPG"
if ! GNUPGHOME="$ATTACKER_GNUPG" gpg --batch --gen-key >"$TMP_ROOT/gpg-attacker.log" 2>&1 <<'EOF'
%no-protection
Key-Type: eddsa
Key-Curve: ed25519
Name-Real: Genoa CI Attacker
Name-Email: attacker@example.invalid
Expire-Date: 0
%commit
EOF
then
  cat "$TMP_ROOT/gpg-attacker.log" >&2
  exit 1
fi

ATTACKER_FPR="$(GNUPGHOME="$ATTACKER_GNUPG" gpg --batch --no-autostart --with-colons --list-keys \
  | awk -F: '$1 == "pub" { p = 1; next } $1 == "fpr" && p { print $10; exit }')"


# Build a throwaway repo with a copy of render-release-bootstrap.sh pinned to our test key
REPO_GPG="$TMP_ROOT/repo-gpg"
make_git_repo "$REPO_GPG"
mkdir -p "$REPO_GPG/scripts"
sed "s/744CD469098D940E32A519F44E957FACF379B7A8/$PRIMARY_FPR/" \
  "$ROOT_DIR/scripts/render-release-bootstrap.sh" > "$REPO_GPG/scripts/render-release-bootstrap.sh"
chmod +x "$REPO_GPG/scripts/render-release-bootstrap.sh"

GNUPGHOME="$TEST_GNUPG" gpg --batch --no-autostart --armor --export "$PRIMARY_FPR" \
  > "$REPO_GPG/genoa-pubkey.asc"
git -C "$REPO_GPG" add scripts/render-release-bootstrap.sh genoa-pubkey.asc
git -C "$REPO_GPG" commit -q -m "add test key and renderer"

# Create a real signed release tag
GNUPGHOME="$TEST_GNUPG" git -C "$REPO_GPG" tag -s -u "$PRIMARY_FPR" genoa-v2.0.0 -m "Genoa v2.0.0"
# Render from a different working directory using a relative output path
OUT_DIR="$TMP_ROOT/out"
mkdir -p "$OUT_DIR"
# shellcheck disable=SC2329
render_relative_bootstrap() {
  (
    cd "$OUT_DIR" || exit 1
    "$REPO_GPG/scripts/render-release-bootstrap.sh" genoa-v2.0.0 ./bootstrap.sh >/dev/null
  )
}

# shellcheck disable=SC2329
rendered_bootstrap_has_exact_tag() {
  grep -qF 'GENOA_RELEASE_TAG="genoa-v2.0.0"' "$OUT_DIR/bootstrap.sh" \
    && grep -qE 'GENOA_RELEASE_COMMIT="[0-9a-f]{40}"' "$OUT_DIR/bootstrap.sh" \
    && ! grep -qE '__GENOA_RELEASE_(TAG|COMMIT)__' "$OUT_DIR/bootstrap.sh"
}

assert_ok "renders valid signed tag via relative output path" \
  render_relative_bootstrap

assert_ok "rendered bootstrap embeds exact tag and removes placeholder" \
  rendered_bootstrap_has_exact_tag

assert_fail "refuses to overwrite existing output file" \
  "$REPO_GPG/scripts/render-release-bootstrap.sh" genoa-v2.0.0 "$OUT_DIR/bootstrap.sh" 2>/dev/null

# Unsigned lightweight tag must fail
git -C "$REPO_GPG" tag genoa-v2.0.1
assert_fail "rejects unsigned lightweight tag" \
  "$REPO_GPG/scripts/render-release-bootstrap.sh" genoa-v2.0.1 "$OUT_DIR/bad1.sh" 2>/dev/null

# Keyring-injection attack: append attacker pubkey to genoa-pubkey.asc and sign tag with attacker key
GNUPGHOME="$ATTACKER_GNUPG" gpg --batch --no-autostart --armor --export \
  >> "$REPO_GPG/genoa-pubkey.asc"
git -C "$REPO_GPG" add genoa-pubkey.asc
git -C "$REPO_GPG" commit -q -m "inject attacker key"
GNUPGHOME="$ATTACKER_GNUPG" git -C "$REPO_GPG" tag -s -u "$ATTACKER_FPR" genoa-v2.0.2 -m "spoofed"
assert_fail "rejects keyring injection with second appended public key" \
  "$REPO_GPG/scripts/render-release-bootstrap.sh" genoa-v2.0.2 "$OUT_DIR/bad2.sh" 2>/dev/null

echo ""
echo "Results: $PASS_COUNT passed, $FAIL_COUNT failed"
[[ "$FAIL_COUNT" -eq 0 ]]
