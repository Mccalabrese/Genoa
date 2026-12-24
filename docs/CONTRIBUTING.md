# Contributing to Genoa

## Test the installer on fresh Arch Linux

**Run `bash bootstrap.sh` from the root of your own Genoa checkout.** The script
builds the local `install-wizard` and passes that same checkout to it as
`REPO_ROOT`. You can test both files together before opening a PR, without a
release tag or Genoa's signing key.

Use a spare SSD or a machine you can reinstall. Boot into the new Arch system
with internet access and log in as a regular user with sudo access. Only test
code you trust. The installer can change boot images, drivers and authentication.

### Option A — Clone a branch from your fork

On your development machine, commit the changes you want to test and push
the branch to your fork. Run `git rev-parse HEAD` and save the commit ID.

On the fresh Arch system, replace `YOUR_USERNAME` and `YOUR_BRANCH` below.
Start with an unused `~/Genoa` path.

```bash
sudo pacman -Syu --needed git
git clone --branch YOUR_BRANCH --single-branch \
  https://github.com/YOUR_USERNAME/Genoa.git "$HOME/Genoa"
cd "$HOME/Genoa"
git status --short --branch
git rev-parse HEAD
```

Check that the branch and commit match your development machine. Downloading
just your fork's `bootstrap.sh` leaves the installer source behind. Without a
local checkout, the unstamped script offers to clone Genoa's upstream branch.

### Option B — Transfer staged changes by USB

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

### Run the full installation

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

## Explore the repository architecture

Use the [Genoa repository architecture and crate map](https://mccalabrese.github.io/Genoa/contributing/architecture/) to explore the bootstrap pipeline and Rust crates. The interactive diagram links each component to its location in the repository, and the table below it provides a searchable directory.

## AI-assisted contributions

You may use AI tools to ask questions and help with coding. You are responsible for understanding and being able to explain and defend any code you contribute. Do not commit AI-generated code that you do not understand.

If you want an AI tool to help you reason through code without rewriting it, you can use a prompt like this:

> Act as a rigorous Senior Staff Engineer reviewing my systems-level code. I am focusing on building my architectural and debugging skills in languages like Rust and C++. Review the code I provide for memory safety, performance bottlenecks, idiomatic practices, and logic flaws.
>
> Under no circumstances rewrite the code for me. Instead:
>
> - Point out the exact line or block where an issue exists.
> - Explain the underlying conceptual flaw or edge case I missed.
> - Ask me a direct, Socratic question that forces me to figure out the solution myself.
>
> Treat me like an engineer who needs to understand the bare metal, not a junior developer asking for a copy-paste solution.

## Security audits

Security audits are an exception to the usual focus on understanding code before contributing it. Contributors with or without technical experience are welcome to use AI tools to help audit Genoa’s Rust, Bash, Polkit, and PAM surfaces.

Report high-severity findings privately through GitHub Security Advisories rather than in a public pull request. Examples include privilege escalation in `cloudflare-toggle` and lock-screen bypasses in `genoa-lock`. Include a concrete reproduction path or an exact file and line trace so maintainers can investigate the finding and avoid spending time on hallucinated reports.
