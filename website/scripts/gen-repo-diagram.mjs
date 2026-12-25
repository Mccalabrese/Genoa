import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inventory } from '../src/inventory.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const output = join(root, 'website/src/content/docs/contributing/architecture.md');
const repo = 'https://github.com/Mccalabrese/Genoa';
const tools = inventory(join(root, 'sysScripts'));
const crates = tools.filter(tool => tool.name);
const binaries = new Map();
const units = new Map();

function escape(text) {
  return text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;');
}

function link(label, href) {
  return `<a href="${escape(href)}">${escape(label)}</a>`;
}

function source(label, file) {
  if (!existsSync(join(root, file))) throw new Error(`Missing map source: ${file}`);
  return link(label, `${repo}/blob/main/${file.split('/').map(encodeURIComponent).join('/')}`);
}

for (const tool of tools) {
  for (const [name, path] of tool.bins) {
    if (binaries.has(name)) throw new Error(`Multiple crates provide ${name}`);
    binaries.set(name, source(name, `sysScripts/${tool.id}/${path}`));
  }
  for (const name of tool.services) units.set(name, `sysScripts/${tool.id}/${name}`);
}

function bin(name) {
  if (!binaries.has(name)) throw new Error(`Unknown binary on the contributor map: ${name}`);
  return binaries.get(name);
}

// Each row reads as a sentence, including without CSS or JavaScript.
function flow(from, action, to) {
  const targets = Array.isArray(to) ? to : [to];
  const layout = targets.length > 3 ? 'repo-flow repo-fan' : 'repo-flow';
  return `<div class="${layout}"><div>${from}</div> <span>${escape(action)}</span> <div>${targets.join(' ')}</div></div>`;
}

function diagram(...rows) {
  return `<div class="repo-map">\n${rows.join('\n')}\n</div>`;
}

// Group callers by the shared library they compile. Resolve by path so renamed
// dependencies and directories with a different Cargo package name work too.
const libraries = [];
for (const library of crates) {
  const users = crates.filter(crate => crate.dependencies.includes(library.dir));
  if (!users.length) continue;
  const manifests = users.map(crate => source(crate.id, `sysScripts/${crate.id}/Cargo.toml`));
  libraries.push(flow(manifests.join(' '), 'compile against', link(library.name, library.href)));
}

// Follow literal arguments to specific launcher helpers instead of searching
// for binary names, which also occur in diagnostics and config migrations.
function launches(program, file, ...patterns) {
  const code = readFileSync(join(root, file), 'utf8').replace(/^\s*\/\/.*$/gm, '');
  const names = new Set();
  for (const pattern of patterns) {
    for (const match of code.matchAll(pattern)) names.add(match[1]);
  }
  if (!names.size) throw new Error(`Check the launcher calls in ${file}`);
  return flow(source(program, file), 'launches', [...names].sort().map(bin));
}

const serviceGroups = new Map();
for (const [name, file] of units) {
  const unit = readFileSync(join(root, file), 'utf8');
  for (const [, phase, executable] of unit.matchAll(/^ExecStart(Pre)?=(\S+)/gm)) {
    const target = executable.split('/').at(-1);
    if (!binaries.has(target)) continue;
    const key = `${phase ?? 'start'}:${target}`;
    if (!serviceGroups.has(key)) serviceGroups.set(key, { phase, target, callers: [] });
    serviceGroups.get(key).callers.push(source(name, file));
  }
}
const services = Array.from(serviceGroups.values(), ({ callers, phase, target }) =>
  flow(callers.join(' '), phase ? 'ExecStartPre' : 'ExecStart', bin(target)));

const directory = tools.map(tool => {
  const targets = [...tool.bins.keys()].map(bin);
  for (const name of tool.services) targets.push(source(name, units.get(name)));
  return `| ${link(tool.id, tool.href)} | ${targets.join(' · ') || 'Library'} |`;
});

// Keep the few relationships that depend on control flow or a shared file
// explicit. Link to the implementation on each side for review.
const markdown = `---
title: How Genoa fits together
description: Trace Genoa's installer, desktop commands, user services and shared Rust code back to their source.
sidebar:
  order: 2
---

Start with what you clicked or ran. Follow the arrows to the code that does
the work, or [look up an executable](#source-directory) to find its crate.
The links open source files on GitHub.

## Installation and updates

${diagram(
  flow(source('bootstrap.sh', 'bootstrap.sh'), 'builds and runs', bin('install-wizard')),
  flow(bin('updater'), 'refreshes via', bin('install-wizard')),
  flow(bin('install-wizard'), 'builds tools with', source('build_custom_apps', 'sysScripts/install-wizard/src/user.rs')),
  flow(source('build_custom_apps', 'sysScripts/install-wizard/src/user.rs'), 'copies user tools to', '~/.cargo/bin'),
)}

On a fresh install, the bootstrap script passes the checkout to the wizard.
When you accept a signed update, the updater runs the wizard with
\`--refresh-configs --release-root\`. Both paths can replace local test binaries.
See [how to test your own checkout](/Genoa/contributing/#test-the-installer-on-fresh-arch-linux).

For release builds, ${source('render-release-bootstrap.sh', 'scripts/render-release-bootstrap.sh')}
verifies the tag and stamps the tag and commit into the downloadable script.
${source('test-bootstrap.sh', 'tests/test-bootstrap.sh')} exercises checkout selection and verification.

## Sidebar and Settings

${diagram(
  flow(source('sidebar-toggle', 'sidebar-toggle'), 'opens or closes', bin('sidebar')),
  launches('sidebar', 'sysScripts/sidebar/src/ui.rs',
    /helpers::(?:run_home_bin|get_output_home_bin)\(\s*"([\w-]+)"/g,
    /helpers::run_in_ghostty\(\s*"[^"]*"\s*,\s*"([\w-]+)"/g),
  launches('genoa-settings', 'sysScripts/genoa-settings/src/settings.rs', /current_user_binary\(\s*"([\w-]+)"/g),
  flow(bin('cf-toggle'), 'asks Polkit to run', bin('cf-toggle-helper')),
)}

The sidebar reads the update count from \`update-check\`. Clicking the button
starts \`updater\`. For DNS, \`cf-status\` reads the current state and
\`cf-toggle\` requests a change through a root-owned helper.

## Shared Rust code

${diagram(...libraries)}

Settings compiles the optional package catalog into the app and launches
\`genoa-packages\` in a terminal for installs. If the list looks right but the
install fails, check which copy of that executable is in \`~/.cargo/bin\`.

## Session startup

${diagram(
  flow(bin('install-wizard'), 'requests config from', bin('genoa-settings')),
  launches('Niri', 'sysScripts/genoa-settings/data/niri-managed.kdl', /^spawn-sh-at-startup .*?\.cargo\/bin\/([\w-]+)/gm),
  launches('Sway', 'sysScripts/genoa-settings/data/sway-managed.conf', /^exec(?:_always)? .*?\.cargo\/bin\/([\w-]+)/gm),
)}

Settings [renders the managed fragments](${repo}/blob/main/sysScripts/genoa-settings/src/managed_config.rs)
for each compositor. With Bluetooth startup enabled, Niri also runs
${bin('genoa-startup')} to give the tray time to appear before starting Blueman.

### User services

${diagram(...services)}

The idle units record a suspend baseline in \`ExecStartPre\` before starting
the timer process in \`ExecStart\`. The units live in \`idle-manager\`, but
the executable comes from \`genoa-settings\`.

## Idle, suspend and authentication

${diagram(
  flow(bin('genoa-idle'), 'starts and waits for', bin('genoa-lock')),
  flow(bin('genoa-idle'), 'requests idle suspend via', bin('genoa-idle-suspend')),
  flow(source('genoa-lock', 'sysScripts/genoa-lock/src/auth.rs'), 'authenticates via', bin('genoa-lock-pam')),
)}

The active compositor selects a user service. Its idle timer starts the
locker and waits for it before requesting suspend. The suspend helper
checks for timers that expired while the machine was asleep.

## Wallpapers and weather

${diagram(
  flow(bin('wp-daemon'), 'indexes wallpapers for', source('genoa-settings', 'sysScripts/genoa-settings/src/wallpaper.rs')),
  flow(bin('genoa-settings'), 'saves the lock image path for', source('genoa-lock', 'sysScripts/genoa-lock/src/visual.rs')),
  flow(bin('waybar-weather'), 'caches conditions for', source('genoa-lock', 'sysScripts/genoa-lock/src/visual.rs')),
)}

Settings reads \`~/.cache/wallpapers.json\` and calls \`wp-apply\` for the
desktop. The locker reads the separate \`genoa/lock-wallpaper\` setting under
the user's config directory and cached weather from \`~/.cache/.weather_cache.json\`.

## Source directory

${crates.length} Rust crates · ${binaries.size} binaries · ${units.size} user services.
Select a folder to see the whole project, or a command or unit to open its file.

| Folder in \`sysScripts/\` | Binaries and service files |
| :--- | :--- |
${directory.join('\n')}

The site rebuilds this directory, local Cargo dependencies, service commands
and direct launcher calls from the checkout. We document the remaining
runtime relationships in the [map generator](${repo}/blob/main/website/scripts/gen-repo-diagram.mjs).
`;

mkdirSync(dirname(output), { recursive: true });
writeFileSync(output, markdown);
console.log(`[gen-repo-diagram] Mapped ${crates.length} crates, ${binaries.size} binaries and ${units.size} units.`);
