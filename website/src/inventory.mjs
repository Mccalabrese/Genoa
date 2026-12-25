import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { basename, resolve } from 'node:path';
import { parse } from 'smol-toml';

// Both the app drawer and contributor map use the checkout, without running Cargo.
export function inventory(root) {
  return readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .sort((a, b) => a.name.localeCompare(b.name, 'en'))
    .flatMap(({ name: id }) => {
      const dir = resolve(root, id);
      const manifest = resolve(dir, 'Cargo.toml');
      const services = readdirSync(dir).filter(file => file.endsWith('.service')).sort();
      const cargo = existsSync(manifest) ? parse(readFileSync(manifest, 'utf8')) : null;
      if (!cargo && !services.length) return [];

      const bins = cargo ? binaries(dir, cargo) : new Map();
      const dependencies = Object.values(cargo?.dependencies ?? {})
        .filter(dep => dep.path)
        .map(dep => resolve(dir, dep.path));
      return [{
        id, dir, bins, services, dependencies,
        kind: cargo ? 'Rust crate' : 'Systemd units',
        files: cargo ? [...bins.keys()] : services,
        name: cargo?.package.name,
        description: cargo?.package.description,
        href: `https://github.com/Mccalabrese/Genoa/tree/main/sysScripts/${encodeURIComponent(id)}`,
      }];
    });
}

function binaries(dir, cargo) {
  const bins = new Map();
  const explicit = cargo.bin ?? [];
  for (const bin of explicit) bins.set(bin.name, bin.path);
  if (cargo.package.autobins === false) return bins;

  function discover(path, name) {
    if (!existsSync(resolve(dir, path)) || explicit.some(bin => bin.path === path)) return;
    if (!bins.get(name)) bins.set(name, path);
  }
  discover('src/main.rs', cargo.package.name);
  const binDir = resolve(dir, 'src/bin');
  if (existsSync(binDir)) {
    for (const file of readdirSync(binDir, { withFileTypes: true })) {
      if (file.isDirectory()) discover(`src/bin/${file.name}/main.rs`, file.name);
      else if (file.name.endsWith('.rs')) discover(`src/bin/${file.name}`, basename(file.name, '.rs'));
    }
  }
  return bins;
}
