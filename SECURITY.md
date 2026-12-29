# Security policy

**[Report a vulnerability privately](https://github.com/Mccalabrese/Genoa/security/advisories/new)**

If a problem could expose someone’s data, let someone past the lock screen, or allow an unexpected command to run with elevated privileges, please report it privately. If you’re unsure how serious it is, start there too. Please keep sensitive details out of public issues, pull requests and social channels.

## What to send

- The Genoa tag or commit, the affected tool and how you installed it.
- What you expected, what happened and what someone could do as a result.
- The smallest example you can share safely. A source file and line numbers are enough to start a review.
- For boot, lock or suspend problems, include the relevant hardware, kernel, compositor and boot configuration if you know them.

Please remove passwords, tokens, recovery keys, personal paths and location data. Share only the relevant lines of a log. If reproducing the issue could lock you out or leave a machine unbootable, **stop and report what you already know**.

## Affected versions and disclosure

Please include the version you tested, even if it’s an older release. If an upstream component is involved, tell us how Genoa configures or invokes it.

Use the private report to discuss affected versions, disclosure timing and how you’d like to be credited. There is no guaranteed response or release schedule. A fix on `main` reaches users through `sys-update` only after it ships in a signed release and they choose to install it.

## Verifying Genoa

The [verified installation instructions](docs/INSTALL.md#verified-installation) check a signed `genoa-v*` Git tag before you run its installer. The release signing key’s primary fingerprint is

```text
744C D469 098D 940E 32A5 19F4 4E95 7FAC F379 B7A8
```

For a first install, compare it with a copy you trust independently. If the fingerprint or signature doesn’t match, stop and report the discrepancy.

On a fresh install, the quick installer checks the fetched commit against a value embedded in the downloaded script. That check still depends on trusting the script itself. The signature on a Git tag authenticates Genoa’s source at that tag. It doesn’t cover every package, build tool or firmware update your machine installs.

See [how updates work](docs/UPDATES.md) and [what Genoa protects, assumes and still needs to improve](docs/THREAT_MODEL.md).
