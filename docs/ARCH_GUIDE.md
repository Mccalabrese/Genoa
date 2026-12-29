# Arch Linux installation guide for new users

This guide walks you through installing Arch Linux and then installing Genoa. Follow the steps in order. The Arch installation uses `archinstall` to set up a basic Sway desktop.

## 1. Prepare and install Arch Linux

### 1.1 Download and verify the Arch Linux image

On a working computer, open a terminal and download the Arch Linux ISO and its signature:

```sh
wget https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso
wget https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso.sig
pacman-key -v archlinux-x86_64.iso.sig
```

### 1.2 Create a bootable USB drive and install Arch

Write the ISO to a bootable USB drive, then use that USB drive to install Arch Linux on your laptop. There are many guides online for creating a bootable USB drive; Rufus is recommended on Windows, and `dd` is recommended on Linux or macOS.

## 2. Boot the Arch installation image

Start your laptop from the USB drive so that you reach the Arch installation environment.

### 2.1 Identify and wipe the target drive

First, list the available drives and identify the one where you intend to install Arch:

```sh
lsblk
```

Replace `{your target drive for arch}` in the commands below with the target drive you identified (for example, the appropriate `/dev/...` device). These commands erase filesystem and partition information on that drive, so make sure you have selected the correct one before running them.

```sh
sudo wipefs --all /dev/{your target drive for arch}
sudo sgdisk --zap-all /dev/{your target drive for arch}
```

### 2.2 Connect to Wi-Fi

Start the wireless control tool, list the wireless devices, scan for networks, and display the available networks:

```text
iwctl
device list
station wlan0 scan
station wlan0 get-networks
```

Connect to your network by replacing `yourwifi` with its name. Then exit `iwctl` and check that you have a network connection:

```text
station wlan0 connect "yourwifi"
exit
ping google.com
```

### 2.3 Start the Arch installer

Run the interactive installer:

```sh
archinstall
```

Work through the following settings in `archinstall`:

1. **Mirrors and repositories:** Select your region.
2. **Disk configuration:**
   1. Open **Partitioning** and choose the best-effort default partitioning layout.
   2. Select the target drive you identified earlier.
   3. Choose ext4 (recommended).
   4. Decide whether you want a separate partition for `/home`; this is up to you.
   5. Open **Disk encryption**. Encryption is highly recommended.
   6. Set the encryption type to LUKS, create an encryption password, and select your target drive under **Partitions**.
3. **Authentication:**
   1. Set a root password.
   2. Under **User account**, add a user by entering a username and password.
   3. Set **Make user a superuser** to **Yes**, then confirm and exit.
4. **Profile:** Set the type to **Desktop**, choose **Sway**, and select **systemd-login**.
5. **Network configuration:** Choose **Use NetworkManager** (the default backend).
6. **Timezone:** Select your timezone.
7. Review the selections, then choose **Install**.

## 3. Start the basic Sway desktop and connect to Wi-Fi

After installation and reboot, you should arrive at the basic Sway desktop. Press **Ctrl+Enter** to open a terminal. In the terminal, run `nmtui` and use it to connect to your Wi-Fi network.

## 4. Download and run the Genoa installer

Paste the following block into the terminal. Before running it, replace `genoa-vX.Y.Z` with the Genoa release tag you want to install, in the form shown by the validation rule in the script. The script checks the tag, verifies the release signing key and tag signature, and then starts `bootstrap.sh` from the verified checkout.

The quick-install release asset also embeds the signed tag's peeled commit SHA automatically and verifies that fetched source against it. No commit hash is entered by hand; the signed-tag procedure below independently verifies the source tree.

```bash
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
```

## 5. Resume after a reboot during installation

If the computer reboots while a verified installation is in progress, resume from the verified checkout. Open a terminal and run:

```sh
cd ~/Genoa
./bootstrap.sh
```
