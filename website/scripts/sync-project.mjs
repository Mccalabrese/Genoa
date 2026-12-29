import { readFile, writeFile } from 'node:fs/promises';
import sharp from 'sharp';

// Root project files live outside the docs/ reference collection.
const source = await readFile('../SECURITY.md', 'utf8');
const policy = source
  .replace(/^# (.+)\r?\n/, `---
title: "$1"
description: "Report vulnerabilities privately and verify Genoa’s release signing key."
editUrl: "https://github.com/genoa-linux/Genoa/edit/main/SECURITY.md"
---\n`)
  .replaceAll('(docs/INSTALL.md', '(/Genoa/start/install/')
  .replaceAll('(docs/UPDATES.md', '(/Genoa/reference/updates/')
  .replaceAll('(docs/THREAT_MODEL.md', '(/Genoa/reference/threat-model/');
await writeFile('src/content/docs/security.md', policy);

await sharp('../logo.svg').resize(192, 192).png().toFile('public/favicon.png');
