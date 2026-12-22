import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEBSITE_DIR = path.resolve(SCRIPT_DIR, '..');
const REPO_ROOT = path.resolve(WEBSITE_DIR, '..');

const SYS_SCRIPTS_DIR = path.join(REPO_ROOT, 'sysScripts');
const OUT_FILE = path.join(WEBSITE_DIR, 'src/content/docs/contributing/architecture.md');
const REPO_URL = 'https://github.com/Mccalabrese/Genoa';

// Optional overrides when a crate's tier or short tag isn't obvious from Cargo.toml alone
const CRATE_OVERRIDES = {
  'install-wizard': { tier: 'lifecycle', tag: 'Interactive Installer' },
  updater: { tier: 'lifecycle', tag: 'GPG-Verified Updates' },
  'package-manager': { tier: 'tier2', tag: 'Pacman / AUR' },
  'battery-daemon': { tier: 'tier2', tag: 'systemd · sysfs' },
  'rfkill-manager': { tier: 'tier2', tag: 'RF / Wireless' },
  'clip-manager': { tier: 'tier2', tag: 'Wayland Clipboard' },
  'wallpaper-manager': { tier: 'tier2', tag: 'Wallpapers' },
  'genoa-idle-suspend': { tier: 'tier2', tag: 'Idle · Suspend' },
};

function hasPolicyFile(dir) {
  const stack = [dir];
  while (stack.length > 0) {
    const current = stack.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (entry.name === 'target' || entry.name === '.git') continue;
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (entry.name.endsWith('.policy')) return true;
    }
  }
  return false;
}

function parseCargoToml(filePath) {
  const raw = fs.readFileSync(filePath, 'utf8');
  let section = '';
  let name = '';
  let description = '';
  const deps = new Set();

  for (const rawLine of raw.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;

    const sectionMatch = line.match(/^\[([^\]]+)\]$/);
    if (sectionMatch) {
      section = sectionMatch[1].trim();
      // Handle [dependencies.some-crate] table headers
      const subDep = section.match(/^(?:target\.[^.]+\.)?dependencies\.([A-Za-z0-9_-]+)$/);
      if (subDep) deps.add(subDep[1]);
      continue;
    }

    if (section === 'package') {
      const nameMatch = line.match(/^name\s*=\s*"([^"]+)"/);
      if (nameMatch) name = nameMatch[1];
      const descMatch = line.match(/^description\s*=\s*"([^"]+)"/);
      if (descMatch) description = descMatch[1];
      continue;
    }

    // Match [dependencies] and [target.'...'.dependencies], skip dev/build deps
    if (
      section === 'dependencies' ||
      (/^target\..+\.dependencies$/.test(section) &&
        !section.includes('dev-dependencies') &&
        !section.includes('build-dependencies'))
    ) {
      const depMatch = line.match(/^([A-Za-z0-9_-]+)\s*=/);
      if (depMatch) deps.add(depMatch[1]);
    }
  }

  return { name, description, deps };
}

function classifyCrate(dirName, { deps }, hasPolkit) {
  const override = CRATE_OVERRIDES[dirName];
  const depList = [...deps];
  const hasAny = (prefixes) =>
    depList.some((d) => prefixes.some((p) => d === p || d.startsWith(`${p}-`) || d.startsWith(`${p}_`)));

  const tags = [];
  const isGtk = hasAny(['gtk4', 'libadwaita', 'adw']);
  const isEds = hasAny(['clepsydre']);
  const isPam = hasAny(['pam']);
  const isWayland = hasAny(['wayland-client', 'wayland-protocols', 'smithay-client-toolkit']);
  const isSystemBus = hasAny(['zbus', 'dbus', 'udev', 'nix', 'rusqlite', 'sysinfo']);

  if (isGtk) tags.push('GTK4');
  if (isEds) tags.push('EDS');
  if (isPam) tags.push('PAM');
  if (isWayland) tags.push('Wayland');
  if (hasPolkit) tags.push('Polkit');
  if (isSystemBus && tags.length === 0) tags.push('System / D-Bus');

  let tier = override?.tier;
  if (!tier) {
    if (isGtk || isEds || isPam || isWayland || hasPolkit) {
      tier = 'tier3';
    } else if (isSystemBus) {
      tier = 'tier2';
    } else {
      tier = 'tier1';
    }
  }

  const tag = override?.tag ?? (tags.length > 0 ? tags.join(' · ') : 'Pure Rust');
  return { tier, tag };
}

function nodeId(prefix, name) {
  return `${prefix}_${name.replace(/[^A-Za-z0-9]/g, '_')}`;
}

function escapeMermaid(text) {
  return text.replace(/"/g, "'");
}

function escapeMdCell(text) {
  return text.replace(/\\/g, '\\\\').replace(/\|/g, '\\|');
}

// 1. Discover and classify every crate in sysScripts/
const crates = fs
  .readdirSync(SYS_SCRIPTS_DIR, { withFileTypes: true })
  .filter((d) => d.isDirectory() && fs.existsSync(path.join(SYS_SCRIPTS_DIR, d.name, 'Cargo.toml')))
  .map((d) => {
    const crateDir = path.join(SYS_SCRIPTS_DIR, d.name);
    const meta = parseCargoToml(path.join(crateDir, 'Cargo.toml'));
    const hasPolkit = hasPolicyFile(crateDir);
    const { tier, tag } = classifyCrate(d.name, meta, hasPolkit);

    return {
      dirName: d.name,
      packageName: meta.name || d.name,
      description: meta.description || '',
      tier,
      tag,
      id: nodeId('crate', d.name),
      url: `${REPO_URL}/tree/main/sysScripts/${d.name}`,
    };
  })
  .sort((a, b) => a.dirName.localeCompare(b.dirName));

const groups = {
  lifecycle: crates.filter((c) => c.tier === 'lifecycle'),
  tier1: crates.filter((c) => c.tier === 'tier1'),
  tier2: crates.filter((c) => c.tier === 'tier2'),
  tier3: crates.filter((c) => c.tier === 'tier3'),
};

// 2. Build Mermaid diagram (clickable nodes, stacked vertically for readability)
const lines = [
  'flowchart TB',
  '  subgraph Lifecycle["Entry, Release & Lifecycle"]',
  '    direction LR',
  '    script_bootstrap["bootstrap.sh (Stage 1)"]',
  '    script_render["render-release-bootstrap.sh (GPG Sign)"]',
  '    script_tests["tests/test-bootstrap.sh (CI Suite)"]',
];

for (const c of groups.lifecycle) {
  lines.push(`    ${c.id}["${escapeMermaid(`${c.dirName} (${c.tag})`)}"]`);
}
lines.push(
  '    script_render -. stamps tag .-> script_bootstrap',
  '    script_tests -. verifies .-> script_bootstrap',
);
if (groups.lifecycle.some((c) => c.dirName === 'install-wizard')) {
  lines.push(`    script_bootstrap --> ${nodeId('crate', 'install-wizard')}`);
}
lines.push('  end', '');

const tierDefs = [
  ['Tier1', 'Tier 1: Pure Rust CLI & TUI (Best First PRs)', groups.tier1],
  ['Tier2', 'Tier 2: System & Hardware Integration', groups.tier2],
  ['Tier3', 'Tier 3: Security Boundaries, Wayland & GTK4 GUI', groups.tier3],
];

for (const [subId, title, list] of tierDefs) {
  if (list.length === 0) continue;
  lines.push(`  subgraph ${subId}["${title}"]`, '    direction LR');
  for (const c of list) {
    lines.push(`    ${c.id}["${escapeMermaid(`${c.dirName} (${c.tag})`)}"]`);
  }
  lines.push('  end', '');
}

// Stack subgraphs top-to-bottom without inventing fake dependency arrows
const presentSubs = ['Lifecycle', ...tierDefs.filter(([, , l]) => l.length > 0).map(([id]) => id)];
for (let i = 0; i < presentSubs.length - 1; i++) {
  lines.push(`  ${presentSubs[i]} ~~~ ${presentSubs[i + 1]}`);
}
lines.push('');

// Attach clickable GitHub links to every node
lines.push(
  `  click script_bootstrap "${REPO_URL}/blob/main/bootstrap.sh" "Open bootstrap.sh"`,
  `  click script_render "${REPO_URL}/blob/main/scripts/render-release-bootstrap.sh" "Open release renderer"`,
  `  click script_tests "${REPO_URL}/blob/main/tests/test-bootstrap.sh" "Open Bash test suite"`,
);
for (const c of crates) {
  lines.push(`  click ${c.id} "${c.url}" "Open sysScripts/${c.dirName} on GitHub"`);
}

// 3. Build companion Markdown table so contributors can also Ctrl+F / scan linearly
const tierLabels = {
  lifecycle: 'Entry & Lifecycle',
  tier1: 'Tier 1 (Starter)',
  tier2: 'Tier 2 (System)',
  tier3: 'Tier 3 (Security / GUI)',
};

const tableRows = crates.map((c) => {
  const desc = c.description ? escapeMdCell(c.description) : '_Add `description` in Cargo.toml_';
  return `| [\`${c.dirName}\`](${c.url}) | ${tierLabels[c.tier]} | ${escapeMdCell(c.tag)} | ${desc} |`;
});

const markdown = `---
title: Repository Architecture & Crate Map
description: Auto-generated interactive map of Genoa's bootstrap pipeline and ${crates.length} Rust crates grouped by contributor entry barrier.
sidebar:
  order: 2
---

Click any box in the diagram below to jump straight to that script or crate on GitHub. This map is regenerated automatically at build time from \`sysScripts/*/Cargo.toml\`.

\`\`\`mermaid
${lines.join('\n')}
\`\`\`

## Crate Directory (${crates.length} Crates)

| Crate | Contributor Tier | Stack / Boundary | Description |
| :--- | :--- | :--- | :--- |
${tableRows.join('\n')}
`;

fs.mkdirSync(path.dirname(OUT_FILE), { recursive: true });
fs.writeFileSync(OUT_FILE, markdown, 'utf8');
console.log(`[gen-repo-diagram] Generated clickable diagram for ${crates.length} crates -> contributing/architecture.md`);
