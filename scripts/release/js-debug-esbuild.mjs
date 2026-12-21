// Run in the disposable, checksum-verified js-debug source tree.
import { execFileSync } from 'node:child_process';
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';

const read = path => JSON.parse(readFileSync(path, 'utf8'));
const host = process.platform + '-' + process.arch;
const name = '@esbuild/' + host;
const target = 'node_modules/' + name;
const { packages } = read('package-lock.json');
const wrapper = packages['node_modules/esbuild'];
const { version, integrity, resolved, os, cpu } = packages[target];

if (version !== wrapper.version || version !== wrapper.optionalDependencies[name] ||
    !/^\d+\.\d+\.\d+$/.test(version) || os[0] !== process.platform || cpu[0] !== process.arch ||
    resolved !== `https://registry.npmjs.org/${name}/-/${host}-${version}.tgz` ||
    !/^sha512-[A-Za-z0-9+/]{86}==$/.test(integrity)) {
  throw new Error('Invalid locked native esbuild package');
}

// npm can finish successfully without an optional dependency. Retry only this
// leaf as a required dependency, keeping its exact URL and SRI from the lock.
if (!lstatSync(target, { throwIfNoEntry: false })) {
  const cwd = mkdtempSync(resolve('native-'));
  const root = { dependencies: { [name]: version } };
  const leaf = { version, integrity, resolved, os, cpu };
  writeFileSync(cwd + '/package.json', JSON.stringify(root));
  writeFileSync(cwd + '/package-lock.json', JSON.stringify({
    lockfileVersion: 3, packages: { '': root, [target]: leaf },
  }));
  execFileSync('npm', [
    'ci', '--ignore-scripts', '--no-audit', '--no-fund', '--prefer-offline',
    '--fetch-retries=2', '--fetch-retry-mintimeout=1000', '--fetch-timeout=30000',
  ], { cwd, stdio: 'inherit', timeout: 120000 });
  mkdirSync('node_modules/@esbuild', { recursive: true });
  renameSync(cwd + '/' + target, target);
}

const native = read(target + '/package.json');
const binary = resolve(realpathSync('.'), target, 'bin/esbuild');
const fromWrapper = createRequire(resolve('node_modules/esbuild/lib/main.js'));
if (native.name !== name || native.version !== version ||
    read('node_modules/esbuild/package.json').version !== version ||
    fromWrapper.resolve(name + '/bin/esbuild') !== binary ||
    execFileSync(binary, ['--version'], { encoding: 'utf8', timeout: 10000 }).trim() !== version) {
  throw new Error('Unexpected native esbuild installation');
}
console.log(`Verified ${name} ${version}`);
