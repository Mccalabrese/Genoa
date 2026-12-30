import assert from 'node:assert/strict';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const home = readFileSync('dist/index.html', 'utf8');
const about = readFileSync('dist/about/index.html', 'utf8');
const architecture = readFileSync('dist/contributing/architecture/index.html', 'utf8');
assert.ok(home.includes('rel="canonical" href="https://genoa-linux.github.io/Genoa/"'), 'Unexpected Pages homepage URL');
assert.match(home, /id="desktops"/, 'The landing page must be built at the site root');
assert.match(home, /id="tools"/);
assert.ok(home.includes('href="/Genoa/about/#why-three-sessions"') && about.includes('id="why-three-sessions"'),
  'The session guide must link to the matching About section');
assert.match(about, /href="\/Genoa\/" class="site-title/, 'The docs logo must return home');

for (const dir of readdirSync('../sysScripts', { withFileTypes: true })) {
  if (!dir.isDirectory()) continue;
  const files = readdirSync(join('../sysScripts', dir.name));
  if (!files.some(file => file === 'Cargo.toml' || file.endsWith('.service'))) continue;
  const url = `https://github.com/genoa-linux/Genoa/tree/main/sysScripts/${encodeURIComponent(dir.name)}`;
  assert.ok(home.includes(`href="${url}"`), `Missing tool: ${dir.name}`);
  assert.ok(architecture.includes(`href="${url}"`), `Missing map entry: ${dir.name}`);
}

// The contributor guide works on GitHub and the site. Check in-page links
// against Starlight's rendered heading IDs, including links between pages.
for (const page of ['contributing', 'contributing/architecture']) {
  const html = readFileSync(`dist/${page}/index.html`, 'utf8');
  for (const [, path, id] of html.matchAll(/href="(?:\/Genoa\/(contributing(?:\/architecture)?)\/)?#([^"]+)"/g)) {
    const target = path && path !== page ? readFileSync(`dist/${path}/index.html`, 'utf8') : html;
    assert.ok(target.includes(`id="${id}"`), `${page}: broken link to #${id}`);
  }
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
