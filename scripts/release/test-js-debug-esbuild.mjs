import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

// The two hosted runners' entries from js-debug 2509223932. Start without
// the optional package even when npm would normally install it.
const host = process.platform + '-' + process.arch;
const integrity = {
  'darwin-arm64': 'sha512-TZbWkQY7kvTAXbXUT7uVACR5cMHsDiSz9z7ZKAX/RTq/WJEk3QyRr0wZpNhBDX+/0CtdqUIJlOiodQcta6tY3Q==',
  'linux-x64': 'sha512-u/anNYF2mmVOEDwLtnQ1wOr3EZ9sTNGLWrsYGYwHWzGA3Si84IOkHXlbWTD1NB+9/1lcnweYKO54uhxZydNzfA==',
}[host];
const name = '@esbuild/' + host;
const target = 'node_modules/' + name;
const script = fileURLToPath(new URL('./js-debug-esbuild.mjs', import.meta.url));

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), 'js debug-'));
  t.after(() => rmSync(cwd, { force: true, recursive: true }));
  mkdirSync(join(cwd, 'node_modules/esbuild/lib'), { recursive: true });
  const write = (file, value) => writeFileSync(join(cwd, file), JSON.stringify(value));
  const run = () => spawnSync(process.execPath, [script], {
    cwd, encoding: 'utf8', env: { ...process.env, npm_config_cache: join(cwd, 'cache') },
  });
  function pin(version, sri) {
    write('node_modules/esbuild/package.json', { version });
    write('package-lock.json', { packages: {
      'node_modules/esbuild': { version, optionalDependencies: { [name]: version } },
      [target]: {
        version, integrity: sri, os: [process.platform], cpu: [process.arch], optional: true,
        resolved: `https://registry.npmjs.org/${name}/-/${host}-${version}.tgz`,
      },
    } });
  }
  return { cwd, write, run, pin };
}

test('recover a missing optional package and verify the actual executable', t => {
  const { cwd, write, run, pin } = fixture(t);
  pin('0.28.1', integrity);
  const recovered = run();
  assert.equal(recovered.status, 0, recovered.stderr);
  const binary = join(cwd, target, 'bin/esbuild');
  assert.equal(execFileSync(binary, ['--version'], { encoding: 'utf8' }).trim(), '0.28.1');
  const present = run();
  assert.equal(present.status, 0, present.stderr);

  // The manifests agree with each other but disagree with the executable.
  pin('0.28.2', integrity);
  write(target + '/package.json', { name, version: '0.28.2' });
  const mismatch = run();
  assert.equal(mismatch.status, 1);
  assert.match(mismatch.stderr, /Unexpected native esbuild installation/);
});

test('reject invalid lock metadata before installation', t => {
  const { cwd, run, pin } = fixture(t);
  pin('0.28.1', 'sha512-');
  const invalid = run();
  assert.equal(invalid.status, 1);
  assert.match(invalid.stderr, /Invalid locked native esbuild package/);
  assert.equal(existsSync(join(cwd, target)), false);
});

test('fail closed when npm rejects the native archive digest', t => {
  const { cwd, run, pin } = fixture(t);
  pin('0.28.1', 'sha512-' + Buffer.alloc(64).toString('base64'));
  const corrupt = run();
  assert.equal(corrupt.status, 1);
  assert.match(corrupt.stderr, /EINTEGRITY/);
  assert.equal(existsSync(join(cwd, target)), false);
});
