import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const home = readFileSync('dist/index.html', 'utf8');
const about = readFileSync('dist/about/index.html', 'utf8');
assert.match(home, /id="desktops"/, 'The landing page must be built at the site root');
assert.match(home, /id="tools"/);
assert.match(about, /href="\/Genoa\/" class="site-title/, 'The docs logo must return home');

for (const dir of readdirSync('../sysScripts', { withFileTypes: true })) {
  if (!dir.isDirectory()) continue;
  const files = readdirSync(join('../sysScripts', dir.name));
  if (!files.some(file => file === 'Cargo.toml' || file.endsWith('.service'))) continue;
  const url = `https://github.com/Mccalabrese/Genoa/tree/main/sysScripts/${encodeURIComponent(dir.name)}`;
  assert.ok(home.includes(`href="${url}"`), `Missing tool: ${dir.name}`);
}

// Check the published directory layout, including the GitHub Pages project prefix.
for (const file of readdirSync('dist', { recursive: true }).filter(path => path.endsWith('.html'))) {
  const html = readFileSync(join('dist', file), 'utf8');
  for (const [, url] of html.matchAll(/(?:href|src)="(\/[^"?#]*)/g)) {
    if (url.startsWith('//')) continue;
    assert.ok(url.startsWith('/Genoa/'), `${file}: missing site prefix on ${url}`);
    const target = join('dist', decodeURIComponent(url.slice('/Genoa/'.length)));
    assert.ok(existsSync(url.endsWith('/') ? join(target, 'index.html') : target), `${file}: broken link to ${url}`);
  }
}
console.log('Checked homepage, tool directory, and local page and asset links.');
