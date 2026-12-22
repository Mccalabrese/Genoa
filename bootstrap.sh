#!/bin/bash
#
# Arch Linux Bootstrap Script
#
# This script acts as the "Stage 0" bootloader for the installation process.
# It ensures the minimal viable environment exists (Network, Git, Rust)
# before handing control over to the compiled Rust "Install Wizard".
#
# Security Features:
# 1. Enforces non-root execution (to comply with makepkg security).
# 2. Uses "Fail Fast" mode (set -e) to prevent partial state corruption.
# 3. Validates network connectivity before attempting package operations.

# --- ANSI Colors ---
GREEN='\033[0;32m'
BLUE='\033[0;34m'
RED='\033[0;31m'
NC='\033[0m' # No Color

NEW_REPO_NAME="Genoa"
LEGACY_REPO_NAME="rust-wayland-power"
NEW_REPO_URL="https://github.com/Mccalabrese/Genoa.git"

# Release assets pin the signed tag to its peeled commit SHA. An untagged
# source copy is an explicit development route: it may build current source
# only after confirmation.
GENOA_RELEASE_TAG="__GENOA_RELEASE_TAG__"
GENOA_RELEASE_COMMIT="__GENOA_RELEASE_COMMIT__"

resolve_release_metadata() {
  local tag_unstamped=0
  local commit_unstamped=0

  if [[ "$GENOA_RELEASE_TAG" == *RELEASE_TAG* ]]; then
    tag_unstamped=1
  fi
  if [[ "$GENOA_RELEASE_COMMIT" == *RELEASE_COMMIT* ]]; then
    commit_unstamped=1
  fi

  if [ "$tag_unstamped" -eq 1 ] && [ "$commit_unstamped" -eq 1 ]; then
    GENOA_RELEASE_TAG=""
    GENOA_RELEASE_COMMIT=""
    return 0
  fi

  if [ "$tag_unstamped" -ne 0 ] || [ "$commit_unstamped" -ne 0 ]; then
    echo -e "${RED}❌ Incomplete embedded Genoa release metadata.${NC}" >&2
    return 1
  fi

  if [[ ! "$GENOA_RELEASE_TAG" =~ ^genoa-v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$ ]]; then
    echo -e "${RED}❌ Invalid embedded Genoa release tag.${NC}" >&2
    return 1
  fi

  if [[ ! "$GENOA_RELEASE_COMMIT" =~ ^[0-9a-f]{40}$ ]]; then
    echo -e "${RED}❌ Invalid embedded Genoa release commit.${NC}" >&2
    return 1
  fi
}

confirm_source_choice() {
  local message="$1"
  local answer

  echo -e "${RED}⚠️  ${message}${NC}"
  echo "   This route may compile and run Genoa source that is not the stamped release."
  read -r -p "Type yes to continue: " answer
  if [ "$answer" != "yes" ]; then
    echo "   Cancelled."
    exit 1
  fi
}

checkout_matches_release() {
  local checkout="$1"
  local actual status

  command -v git >/dev/null 2>&1 || return 1
  actual="$(git -C "$checkout" rev-parse --verify --quiet HEAD 2>/dev/null)" || return 1
  status="$(git -C "$checkout" status --porcelain 2>/dev/null)" || return 1
  [ "$GENOA_RELEASE_COMMIT" = "$actual" ] && [ -z "$status" ]
}

clone_pinned_release() {
  local target_dir="$1"
  local stage_dir fetched_commit

  stage_dir="$(mktemp -d "${PWD}/.genoa-bootstrap.XXXXXX")"
  if ! (
    git init -q "$stage_dir" \
      && git -C "$stage_dir" remote add origin "$NEW_REPO_URL" \
      && git -C "$stage_dir" fetch --depth 1 origin \
        "refs/tags/${GENOA_RELEASE_TAG}:refs/tags/${GENOA_RELEASE_TAG}"
  ); then
    rm -rf -- "$stage_dir"
    return 1
  fi

  fetched_commit="$(git -C "$stage_dir" rev-parse --verify "${GENOA_RELEASE_TAG}^{commit}" 2>/dev/null || true)"
  if [ "$fetched_commit" != "$GENOA_RELEASE_COMMIT" ]; then
    rm -rf -- "$stage_dir"
    echo -e "${RED}❌ Tag ${GENOA_RELEASE_TAG} resolved to ${fetched_commit:-unknown}, expected ${GENOA_RELEASE_COMMIT}.${NC}" >&2
    return 1
  fi

  if ! git -C "$stage_dir" checkout -q --detach "$GENOA_RELEASE_COMMIT"; then
    rm -rf -- "$stage_dir"
    return 1
  fi

  if ! mv -- "$stage_dir" "$target_dir"; then
    rm -rf -- "$stage_dir"
    return 1
  fi
}

checkout_is_clean_release_tag() {
  local checkout="$1"
  local tag status

  command -v git >/dev/null 2>&1 || return 1
  tag="$(git -C "$checkout" describe --exact-match --match 'genoa-v*' HEAD 2>/dev/null)" || return 1
  [[ "$tag" =~ ^genoa-v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$ ]] || return 1
  status="$(git -C "$checkout" status --porcelain 2>/dev/null)" || return 1
  [ -z "$status" ]
}

find_existing_checkout() {
  if [ -f "sysScripts/install-wizard/Cargo.toml" ]; then
    REPO_ROOT="$PWD"
    return 0
  fi

  if [ -d "$NEW_REPO_NAME" ]; then
    REPO_ROOT="$PWD/$NEW_REPO_NAME"
    return 0
  fi

  if [ -d "$LEGACY_REPO_NAME" ]; then
    REPO_ROOT="$PWD/$LEGACY_REPO_NAME"
    return 0
  fi

  return 1
}


main(){

  # --- Safety Flags ---
  # -e: Exit immediately if a command exits with a non-zero status.
  # -E: Inherit the ERR trap in subshells.
  set -eE

  # Error Trap: Provides a line number context if the script crashes.
  trap 'echo -e "\n❌ Bootstrap failed at line $LINENO"; exit 1' ERR

  # --- Context Resolution ---
  # Robustly determine the script's physical location, handling symlinks.
  START_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  if [ -z "$START_DIR" ] || [ "$START_DIR" = "/" ]; then
    START_DIR="$PWD"
  fi
  cd "$START_DIR"

  resolve_release_metadata || exit 1

  # We MUST NOT run as root because 'makepkg' (used later for AUR) strictly
  # forbids it to prevent arbitrary code execution risks during build.
  if [ "$EUID" -eq 0 ]; then
    echo -e "${RED}❌ Do not run this script as root!${NC}"
    echo "   The installer requires standard user permissions to build packages."
    echo "   It will ask for sudo passwords when necessary."
    exit 1
  fi

  REPO_ROOT=""
  if find_existing_checkout; then
    if [ ! -f "$REPO_ROOT/sysScripts/install-wizard/Cargo.toml" ]; then
      echo -e "${RED}❌ Existing Genoa directory does not contain the installer source.${NC}"
      echo "   Refusing to run an incomplete or unrelated checkout."
      exit 1
    fi

    if [ -z "$GENOA_RELEASE_TAG" ]; then
      # Unstamped bootstrap: recognize an exact, clean release checkout.
      if ! checkout_is_clean_release_tag "$REPO_ROOT"; then
        confirm_source_choice "Using an unpinned Genoa development checkout."
      fi
    else
      # Stamped bootstrap: require the checkout to match its embedded release.
      if ! checkout_matches_release "$REPO_ROOT"; then
        confirm_source_choice "Existing checkout does not exactly match release ${GENOA_RELEASE_TAG}."
      fi
    fi

  elif [ -z "$GENOA_RELEASE_TAG" ]; then
    confirm_source_choice "Downloading and running Genoa's current development branch."
  fi

  echo -e "${BLUE}🔵 [Stage 1] Bootstrapping Environment...${NC}"

  # 1. Pre-Flight Check: Connectivity
  echo -e "${BLUE}Checking network connectivity...${NC}"
  if ! ping -c 1 archlinux.org &>/dev/null; then
    echo -e "${RED}⚠️  No internet connection detected.${NC}"
    echo "   Please connect to Wi-Fi (iwctl) or Ethernet before proceeding."
    exit 1
  fi

  # 2. State Synchronization
  # We run a full system upgrade (-Syu) to ensure the local package database
  # matches the binaries we are about to install.
  echo -e "${BLUE}Synchronizing package databases...${NC}"
  sudo pacman -Syu --noconfirm archlinux-keyring pacman-mirrorlist

  # 3. Repository Discovery
  # A release asset gets an exact tag for a fresh clone. The unpinned source
  # route is deliberately for maintainers and testers who confirmed it above.
  if [ -n "$REPO_ROOT" ]; then
    echo -e "${GREEN}📂 Using existing Genoa checkout: ${REPO_ROOT}${NC}"
  else
    if ! command -v git >/dev/null 2>&1; then
      sudo pacman -S --needed --noconfirm git
    fi

    if [ -n "$GENOA_RELEASE_TAG" ]; then
      echo -e "${GREEN}Cloning Genoa release ${GENOA_RELEASE_TAG}...${NC}"
      clone_pinned_release "$NEW_REPO_NAME"
    else
      echo -e "${GREEN}Cloning Genoa development branch...${NC}"
      git clone -- "$NEW_REPO_URL" "$NEW_REPO_NAME"
    fi
    REPO_ROOT="$PWD/$NEW_REPO_NAME"
  fi

  # 4. Toolchain Provisioning
  # Installs the compiler infrastructure required to build the Rust wizard.
  echo -e "${BLUE}Provisioning build toolchain...${NC}"
  # base-devel: Required for compiling C dependencies (gcc, make, sudo, etc.)
  # rustup: The Rust toolchain installer (preferred over system 'rust' package for flexibility)
  sudo pacman -S --needed --noconfirm base-devel rustup git pkgconf wget curl ca-certificates

  # 5. Rust Environment Setup
  # We cannot rely on 'command -v cargo' because pacman installs empty shims.
  # We must explicitly force rustup to install the stable toolchain.
  echo -e "${GREEN}Ensuring Rust stable toolchain is active...${NC}"
  rustup default stable

  # Ensure cargo binaries are in PATH for this session
  export PATH="$HOME/.cargo/bin:$PATH"

  # 6. Handover to Rust
  echo -e "${BLUE}🔵 [Stage 2] Launching Install Wizard...${NC}"
  echo -e "Compiling installer binary..."

  # Verify directory exists before cd to prevent obscure error messages
  if [ ! -d "$REPO_ROOT/sysScripts/install-wizard" ]; then
    echo -e "${RED}❌ Critical Error: Installer source code not found at:${NC}"
    echo "   $REPO_ROOT/sysScripts/install-wizard"
    exit 1
  fi

  cd "$REPO_ROOT/sysScripts/install-wizard"

  # Build and execute the Rust installer in Release mode for speed and pass the REPO_ROOT to the installer.
  # The Rust binary handles the complex logic, hardware detection, and UI.
  # export REPO_ROOT="$REPO_ROOT"
  # cargo run --release
  REPO_ROOT="$REPO_ROOT" cargo run --release --locked


  echo -e "${GREEN}✅ Bootstrap complete! Rebooting is recommended.${NC}"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
