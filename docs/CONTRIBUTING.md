# Contributing to Genoa

Each Rust project in `sysScripts/` has its own Cargo manifest and lockfile.
Start with the part you want to change.

- [Desktop apps and services](#desktop-apps-and-services) — build one tool and test it in your session.
- [Installer development](#installer-development) — test a change with mock system state, then [try your checkout on fresh Arch](#test-the-installer-on-fresh-arch-linux).
- [Repository map](https://genoa-linux.github.io/Genoa/contributing/architecture/) — follow a button, service or command back to the crate that implements it.
- [AI-assisted contributions](#ai-assisted-contributions) and [security audits](#security-audits) — how we review and report findings.

## Desktop apps and services

On a working Genoa desktop, you can test one app without running the installer.
Try the emoji picker from the repository root as your regular user. This
leaves the installed copy alone.

```bash
cd sysScripts/emoji-picker
cargo run --locked
```

To test the same change from a keybinding, install it from that directory
and launch it the way you normally do.

```bash
cargo install --path . --locked
```

Genoa's launchers look in `~/.cargo/bin`. The installer copies binaries there
directly, so Cargo may say the binary already exists. If you've confirmed
it's the Genoa copy you want to replace, repeat the command with `--force`.
Keep `--locked` so the build uses the dependencies checked into the repo.

### When rebuilding one binary isn't enough

- **Multiple binaries.** From `sysScripts/genoa-settings`, use
  `cargo run --locked --bin genoa-settings` to try the UI or
  `cargo install --path . --locked --bin genoa-settings` to replace just the UI.
  Omitting `--bin` on install also installs `genoa-idle` and `genoa-startup`.
- **Running processes.** Close and reopen the app. For a running user service,
  restart the affected unit, for example `systemctl --user restart battery-daemon.service`.
  The idle units in `sysScripts/idle-manager` are embedded in `genoa-idle`.
  Rebuild that binary from `sysScripts/genoa-settings` after editing them,
  then log out and back in to test session startup.
- **Shared code.** Both Settings and the installer compile the library in
  `sysScripts/package-manager`. Rebuild the consumer you're testing. Installing
  `genoa-packages` alone only changes the command Settings launches for installs.
- **System helpers.** The desktop calls `/usr/local/bin/genoa-lock` and
  `/usr/local/bin/genoa-idle-suspend`. The release locker uses
  `/usr/local/lib/genoa/genoa-lock-pam`, and `cf-toggle` calls
  `/usr/libexec/genoa/cf-toggle-helper` through Polkit. A Cargo install leaves
  those files and their policies untouched. Use the fresh-install path below
  to test the full integration.

### Before opening a PR

Run the same checks as CI from each Rust project you changed.

```bash
cargo fmt -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Tell us what you ran and what you saw. For desktop changes, include the
compositor and whether you tested a new login or restarted an existing app.

## Installer development

Start in [main.rs](../sysScripts/install-wizard/src/main.rs) to see when a
step runs on a fresh install and on a refresh. Then follow the call into
the module that owns it.

| If you're changing | Start here |
| --- | --- |
| Kernel selection and boot images | [kernel.rs](../sysScripts/install-wizard/src/kernel.rs) |
| Quiet boot, initramfs hooks or desktop sessions | [session.rs](../sysScripts/install-wizard/src/session.rs) |
| GPU detection and NVIDIA setup | [graphics.rs](../sysScripts/install-wizard/src/graphics.rs) |
| Package installation | [update.rs](../sysScripts/install-wizard/src/update.rs) |
| App builds, dotfile links and user config migrations | [user.rs](../sysScripts/install-wizard/src/user.rs) |

Give each helper only the [traits](../sysScripts/install-wizard/src/traits.rs)
it uses. For example, a hardware probe takes `&impl SystemProbe`. A helper that
also publishes a system file takes `&(impl SystemProbe + RootFiles)`.

Use `UserConfig` for user files and `UserCommands` for approved unprivileged
tools. Route package transactions through `PackageManager`, service changes
through `SystemServices`, and boot image work through `BootManager`. Keep
privileged command construction inside
[LiveEnv](../sysScripts/install-wizard/src/live_env.rs).

In [MockEnv](../sysScripts/install-wizard/src/mock_env.rs), seed the filesystem
and inject failures by operation, such as `env.fail_next(Operation::RebuildAll)`.
Check the resulting files and operation order. For a migration, run it twice
and check that the second pass leaves the finished setup alone. Add shared
[contract tests](../sysScripts/install-wizard/src/contracts.rs) for behavior
that can be exercised without elevation.

Run the Rust checks above in `sysScripts/install-wizard`. **`cargo run` here
starts the real installer.** If you changed the bootstrap script, also run
these checks from the repository root.

```bash
shellcheck -x bootstrap.sh sidebar-toggle scripts/*.sh tests/test-bootstrap.sh
./tests/test-bootstrap.sh
```

### Test the installer on fresh Arch Linux

**Run `bash bootstrap.sh` from the root of your own Genoa checkout.** The script
builds the local `install-wizard` and passes that same checkout to it as
`REPO_ROOT`. You can test both files together before opening a PR, without a
release tag or Genoa's signing key.

Use a spare SSD or a machine you can reinstall. Boot into the new Arch system
with internet access and log in as a regular user with sudo access. Only test
code you trust. The installer can change boot images, drivers and authentication.

#### Option A — Clone a branch from your fork

On your development machine, commit the changes you want to test and push
the branch to your fork. Run `git rev-parse HEAD` and save the commit ID.

On the fresh Arch system, replace `YOUR_USERNAME`, `YOUR_FORK` and `YOUR_BRANCH`
with your GitHub username, fork name and branch. Start with an unused `~/Genoa` path.

```bash
sudo pacman -Syu --needed git
git clone --branch YOUR_BRANCH --single-branch \
  https://github.com/YOUR_USERNAME/YOUR_FORK.git "$HOME/Genoa"
cd "$HOME/Genoa"
git status --short --branch
git rev-parse HEAD
```

Check that the branch and commit match your development machine. Downloading
just your fork's `bootstrap.sh` leaves the installer source behind. Without a
local checkout, the unstamped script offers to clone Genoa's upstream branch.

#### Option B — Transfer staged changes by USB

To test without committing or pushing, stage the files you want to include
on your development machine. Review the staged changes, then export the
whole repository as it appears in Git's index. Unstaged edits and untracked
files are excluded.

```bash
git diff --cached --stat
git archive --format=tar --output="$HOME/genoa-test.tar" "$(git write-tree)"
```

Copy `genoa-test.tar` to the test user's home directory using the USB drive.
On the fresh Arch system, extract it into a new directory.

```bash
mkdir "$HOME/Genoa" && tar -xf "$HOME/genoa-test.tar" -C "$HOME/Genoa"
```

This copy has no Git remote. Use option A if you also want to test how the
updater discovers releases.

#### Run the full installation

For either option, run the script as your regular user. It asks for sudo when needed.

```bash
cd "$HOME/Genoa" && bash bootstrap.sh
```

Expect this prompt when testing an untagged commit or an extracted archive.

```text
⚠️  Using an unpinned Genoa development checkout.
   This route may compile and run Genoa source that is not the stamped release.
Type yes to continue:
```

Type `yes` to use your local changes. Look for **Using existing Genoa checkout**
followed by your local path. If the script offers to download Genoa instead,
cancel and check that `bootstrap.sh` and `sysScripts/install-wizard/Cargo.toml`
are both present in your checkout.

If driver setup interrupts the installation for a reboot, log back in as the
same user and rerun the same checkout to finish.

```bash
cd "$HOME/Genoa" && bash bootstrap.sh
```

Keep the checkout in place after installation. Genoa links several desktop
configs to it. If the updater later offers to install a verified Genoa release,
decline that step while testing. Accepting it can replace your installed
development binaries even though your Git branch stays intact.

## AI-assisted contributions

You can use AI tools to ask questions, review a diff or help write code.
You're responsible for what you submit. Be ready to explain how the change
works, what can go wrong and how you tested it. Check suggestions against
the actual code before acting on them.

If you want a review that leaves the implementation to you, try this prompt.

> Act as a rigorous Senior Staff Engineer reviewing my systems-level code. I am focusing on building my architectural and debugging skills in languages like Rust and C++. Review the code I provide for memory safety, performance bottlenecks, idiomatic practices, and logic flaws.
>
> Leave the code as written. For each finding, do the following.
>
> - Point out the exact line or block where an issue exists.
> - Explain the underlying conceptual flaw or edge case I missed.
> - Ask me a direct, Socratic question that forces me to figure out the solution myself.
>
> Explain what evidence would confirm or rule out the problem.

## Security audits

You can report a potential problem without knowing how to fix it. We welcome
AI-assisted audits of Genoa's Rust, Bash, Polkit and PAM code. Separate what
you observed from what you suspect, and remove credentials and personal data
from any logs you share.

[Report suspected vulnerabilities privately](https://github.com/genoa-linux/Genoa/security/advisories/new),
including when you’re unsure of the severity. The [security policy](../SECURITY.md)
explains what to include. Use the [threat model](THREAT_MODEL.md) to check
which protections apply to the version you reviewed.
Examples include privilege escalation in `cloudflare-toggle` and lock-screen
bypasses in `genoa-lock`. Include the commit you reviewed and either steps
to reproduce the issue or the files and lines that led you to the finding.
