import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const WEBSITE_DIR = path.resolve(SCRIPT_DIR, '..');
const REPO_ROOT = path.resolve(WEBSITE_DIR, '..');

const SOURCE_README = path.join(REPO_ROOT, 'README.md');
const SOURCE_DOCS = path.join(REPO_ROOT, 'docs');
const CONTENT_ROOT = path.join(WEBSITE_DIR, 'src/content/docs');
const DEST_REFERENCE = path.join(CONTENT_ROOT, 'reference');
const SOURCE_SCREENSHOTS = path.join(REPO_ROOT, 'screenshots');
const DEST_SCREENSHOTS = path.join(WEBSITE_DIR, 'public/screenshots');

// Set to '' if you move to a custom domain without a repo subpath
const BASE_PATH = '/Genoa';
const REPO_URL = 'https://github.com/Mccalabrese/Genoa';

// Docs routed outside reference/ (change 'INSTALL.md' to 'MANUAL_INSTALL.md' if reusing that file)
const DOC_OVERRIDES = {
  'ARCH_GUIDE.md': {
    destRel: 'start/new-to-arch.md',
    route: `${BASE_PATH}/start/new-to-arch/`,
    sidebarOrder: 1,
  },
  'INSTALL.md': {
    destRel: 'start/install.md',
    route: `${BASE_PATH}/start/install/`,
    sidebarOrder: 2,
  },
  'CONTRIBUTING.md': {
    destRel: 'contributing/index.md',
    route: `${BASE_PATH}/contributing/`,
    sidebarOrder: 1,
  },
};

function toSlug(filename) {
  return filename
    .replace(/\.md$/i, '')
    .toLowerCase()
    .replace(/[_\s]+/g, '-');
}

function filenameToTitle(filename) {
  return filename
    .replace(/\.md$/i, '')
    .replace(/[_-]+/g, ' ')
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function docRoute(filename) {
  return DOC_OVERRIDES[filename]?.route ?? `${BASE_PATH}/reference/${toSlug(filename)}/`;
}

function rewriteLinks(line, sourceKind, docFiles) {
  let out = line.replace(/(!?\[[^\]]*\])\(([^)\s]+)\)/g, (match, label, target) => {
    if (/^(https?:|mailto:|#)/i.test(target)) return match;

    const hashIdx = target.indexOf('#');
    const rawPath = hashIdx === -1 ? target : target.slice(0, hashIdx);
    const hash = hashIdx === -1 ? '' : target.slice(hashIdx);
    const cleanPath = rawPath.replace(/^\.\//, '');

    if (sourceKind === 'readme') {
      if (cleanPath.startsWith('docs/')) {
        const docName = cleanPath.slice('docs/'.length);
        if (docFiles.has(docName)) return `${label}(${docRoute(docName)}${hash})`;
      }
      if (cleanPath.startsWith('screenshots/')) {
        return `${label}(${BASE_PATH}/${cleanPath}${hash})`;
      }
      return `${label}(${REPO_URL}/blob/main/${cleanPath}${hash})`;
    }

    // Links originating from docs/*.md
    if (docFiles.has(cleanPath)) {
      return `${label}(${docRoute(cleanPath)}${hash})`;
    }
    if (rawPath === '../README.md') {
      return `${label}(${BASE_PATH}/about/${hash})`;
    }
    if (rawPath.startsWith('../screenshots/')) {
      const asset = rawPath.slice('../screenshots/'.length);
      return `${label}(${BASE_PATH}/screenshots/${asset}${hash})`;
    }
    if (rawPath.startsWith('../')) {
      const repoRel = rawPath.slice(3);
      return `${label}(${REPO_URL}/blob/main/${repoRel}${hash})`;
    }

    return match;
  });

  // Also rewrite raw HTML <img src="screenshots/..."> tags commonly used in GitHub READMEs
  if (sourceKind === 'readme') {
    out = out.replace(
      /src=(["'])(?:\.\/)?screenshots\/([^"']+)\1/g,
      `src=$1${BASE_PATH}/screenshots/$2$1`,
    );
  }

  return out;
}

function transformMarkdown(raw, { sourceKind, filename, editPath, docFiles, titleOverride, sidebarOrder }) {
  const lines = raw.split(/\r?\n/);
  const hasFrontmatter = lines[0]?.trim() === '---';

  let extractedTitle = null;
  let inFence = false;
  let inFrontmatter = hasFrontmatter;
  const bodyLines = [];

  for (let i = 0; i < lines.length; i++) {
    let line = lines[i];

    if (inFrontmatter) {
      bodyLines.push(line);
      if (i > 0 && line.trim() === '---') inFrontmatter = false;
      continue;
    }

    if (/^\s*(`{3,}|~{3,})/.test(line)) {
      if (!inFence) line = line.replace(/^(\s*`{3,})conf\b/, '$1ini');
      inFence = !inFence;
      bodyLines.push(line);
      continue;
    }

    // Strip the first H1 so Starlight doesn't render the title twice
    if (!inFence && !hasFrontmatter && extractedTitle === null) {
      const h1 = line.match(/^#\s+(.+)$/);
      if (h1) {
        extractedTitle = h1[1].trim().replace(/`/g, '');
        if (lines[i + 1]?.trim() === '') i++;
        continue;
      }
    }

    bodyLines.push(inFence ? line : rewriteLinks(line, sourceKind, docFiles));
  }

  if (hasFrontmatter) {
    return `${bodyLines.join('\n').trimEnd()}\n`;
  }

  const finalTitle = titleOverride ?? extractedTitle ?? filenameToTitle(filename);
  const fmLines = [
    '---',
    `title: ${JSON.stringify(finalTitle)}`,
    `editUrl: ${JSON.stringify(`${REPO_URL}/edit/main/${editPath}`)}`,
  ];
  if (sidebarOrder != null) {
    fmLines.push('sidebar:', `  order: ${sidebarOrder}`);
  }
  fmLines.push('---', '');

  return `${fmLines.join('\n')}${bodyLines.join('\n').trimStart().trimEnd()}\n`;
}

// 1. Discover docs/*.md
const docEntries = fs.existsSync(SOURCE_DOCS)
  ? fs
      .readdirSync(SOURCE_DOCS, { withFileTypes: true })
      .filter((d) => d.isFile() && d.name.endsWith('.md'))
      .map((d) => d.name)
  : [];
const docSet = new Set(docEntries);

// 2. Sync root README.md -> about.md
if (fs.existsSync(SOURCE_README)) {
  const raw = fs.readFileSync(SOURCE_README, 'utf8');
  const transformed = transformMarkdown(raw, {
    sourceKind: 'readme',
    filename: 'README.md',
    editPath: 'README.md',
    docFiles: docSet,
    titleOverride: 'About Genoa',
  });
  fs.writeFileSync(path.join(CONTENT_ROOT, 'about.md'), transformed, 'utf8');
  console.log('[sync-docs] Synced README.md -> src/content/docs/about.md');
}

// 3. Sync docs/*.md -> reference/ (in-place) or override destination
fs.mkdirSync(DEST_REFERENCE, { recursive: true });
const expectedRefFiles = new Set(
  docEntries.filter((f) => !DOC_OVERRIDES[f]).map((f) => `${toSlug(f)}.md`),
);

for (const existing of fs.readdirSync(DEST_REFERENCE)) {
  if (!expectedRefFiles.has(existing)) {
    fs.rmSync(path.join(DEST_REFERENCE, existing), { force: true });
  }
}

let refCount = 0;
for (const filename of docEntries) {
  const raw = fs.readFileSync(path.join(SOURCE_DOCS, filename), 'utf8');
  const override = DOC_OVERRIDES[filename];
  const destFile = override
    ? path.join(CONTENT_ROOT, override.destRel)
    : path.join(DEST_REFERENCE, `${toSlug(filename)}.md`);

  fs.mkdirSync(path.dirname(destFile), { recursive: true });
  const transformed = transformMarkdown(raw, {
    sourceKind: 'doc',
    filename,
    editPath: `docs/${filename}`,
    docFiles: docSet,
    sidebarOrder: override?.sidebarOrder,
  });
  fs.writeFileSync(destFile, transformed, 'utf8');

  if (override) {
    console.log(`[sync-docs] Synced docs/${filename} -> src/content/docs/${override.destRel}`);
  } else {
    refCount++;
  }
}

for (const filename of Object.keys(DOC_OVERRIDES)) {
  if (!docSet.has(filename)) {
    console.warn(`[sync-docs] WARN: docs/${filename} does not exist yet (skipping ${DOC_OVERRIDES[filename].destRel})`);
  }
}
console.log(`[sync-docs] Synced ${refCount} docs -> src/content/docs/reference/`);

// 4. Mirror root screenshots/ -> public/screenshots/
fs.rmSync(DEST_SCREENSHOTS, { recursive: true, force: true });
if (fs.existsSync(SOURCE_SCREENSHOTS)) {
  fs.cpSync(SOURCE_SCREENSHOTS, DEST_SCREENSHOTS, { recursive: true });
  console.log('[sync-docs] Synced screenshots/ -> public/screenshots/');
}
