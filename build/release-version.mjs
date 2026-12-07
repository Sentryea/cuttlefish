import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const root = new URL('../', import.meta.url);
const { packages: [pkg] } = JSON.parse(execFileSync('cargo', [
  'metadata', '--locked', '--no-deps', '--format-version=1',
], { cwd: root, encoding: 'utf8' }));
const product = pkg.metadata['tauri-winres'].ProductVersion;
const fields = /^(\d+\.\d+)\.(\d{4})$/.exec(product);
assert.ok(fields, 'ProductVersion must use a four-digit patch');
assert.equal(pkg.version, `${fields[1]}.${Number(fields[2])}`, 'Cargo package.version must match ProductVersion');
const read = (file) => JSON.parse(readFileSync(new URL(file, root), 'utf8'));
const web = read('web/package.json');
const lock = read('web/package-lock.json');
assert.equal(web.version, pkg.version, 'web/package.json version must match Cargo');
assert.equal(lock.version, pkg.version, 'web/package-lock.json version must match Cargo');
assert.equal(lock.packages[''].version, pkg.version, 'npm root package version must match Cargo');

const binary = process.argv[2];
if (binary) {
  const cli = execFileSync(resolve(binary), ['--version'], { encoding: 'utf8' }).trimEnd();
  assert.equal(cli, `${pkg.name} ${product}`, 'CLI product version');
}
console.log(product);
