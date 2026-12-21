guide for new users less familiar with Arch

1. Preparation: Install Arch Linux

The first step is to install Arch Linux. You can get the iso in the terminal of a working computer by running:

wget https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso
wget https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso.sig
pacman-key -v archlinux-x86_64.iso.sig

After this, you will need to install the iso to a bootable USB drive and install Arch on your laptop. There are many guides online for this, but I recommend using Rufus on Windows or dd on Linux/Mac.

2. boot into the iso
- wipe target drive
  - lsblk confirm target drive
  - sudo wipefs --all /dev/{your target drive for arch}
  - sudo sgdisk --zap-all /dev/{your target drive for arch}
- connect to wifi 
  - iwctl
  - device list
  - station wlan0 scan
  - station wlan0 get-networks
  - station wlan0 connect "yourwifi"
  - exit
  - ping google.com
- run archinstall
  - mirrors and repositories
    - select region - find your region
  - disk configuration
    - Partitioning
      - use best-effort default partitioning layout
        - select your drive
          - we recommend ext4
          - up to user if they want seperate partition for home
    - disk encryption
      - highly recommended
      - encryption type
        - luks
      - encryption password
        - set a password
      - partitions
        - select your target drive
  - Authentication
    - root password
      - set root password
    - user account
      - add user
        - enter a username
        - enter a password
        - make user a superuser -> yes
        - confirm and exit
  - profile
    - type
      - desktop
        - sway
          - systemd-login
  - network configuration
    - use network manager (default backend)
  - timezone
    - select your timezone
  - hit install

## once in basic sway desktop
  - ctrl + enter for a terminal
  - nmtui - connect to your wifi
  - run the installer(paste into terminal):
  (
    set -e
    TAG="genoa-vX.Y.Z"
    REPO_URL="https://github.com/Mccalabrese/Genoa.git"
    EXPECTED_FINGERPRINT="744CD469098D940E32A519F44E957FACF379B7A8"
    if [[ ! "$TAG" =~ ^genoa-v[0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?$ ]]; then
        echo "Invalid Genoa release tag: $TAG" >&2
        exit 1
    fi
    sudo pacman -S --needed git gnupg
    git ls-remote --exit-code --tags "$REPO_URL" "refs/tags/$TAG" >/dev/null
    cd ~
    git clone --no-checkout "$REPO_URL" Genoa
    cd Genoa
    REF="refs/tags/$TAG"
    (
        set -e -o pipefail
        GNUPGHOME="$(mktemp -d)"
        trap 'rm -rf -- "$GNUPGHOME"' EXIT
        export GNUPGHOME
        chmod 700 "$GNUPGHOME"
        git show "$REF:genoa-pubkey.asc" | \
            gpg --batch --no-autostart --import
        KEYRING_KEYS="$(gpg --batch --no-autostart \
            --with-colons --list-keys)"
        if ! printf '%s\n' "$KEYRING_KEYS" | awk -F: \
            -v expected="$EXPECTED_FINGERPRINT" '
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
            echo "Genoa release-key fingerprint mismatch; refusing to continue." >&2
            exit 1
        fi
        echo "Genoa release key verified."
        if ! VERIFIED_TAG="$(git -c gpg.minTrustLevel=undefined \
            verify-tag --format='%(tag)' "$REF")"; then
            echo "Release signature verification failed; refusing to continue." >&2
            exit 1
        fi
        if [[ "$VERIFIED_TAG" != "$TAG" ]]; then
            echo "Signed tag name mismatch; refusing to continue." >&2
            exit 1
        fi
        echo "Genoa release signature and tag name verified."
    )
    git switch --detach "$REF"
    echo "Starting verified Genoa installation..."
    ./bootstrap.sh
)
-After any reboot during a verified installation, resume from the verified checkout instead of re-cloning:
cd ~/Genoa
./bootstrap.sh
      
