"""Mac CI tests for the shared Nightly packaging path."""

import base64
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
HELPER = (HERE / 'bundle-tsgolint.py').read_text()
LICENSE = (HERE / 'tsgolint.LICENSE').read_bytes()


def require(condition, reason):
    if not condition:
        raise AssertionError(reason)


def linux_version():
    workflow = (ROOT / '.github/workflows/ci.yml').read_text()
    versions = re.findall(r'@oxlint-tsgolint/linux-x64/-/linux-x64-([0-9.]+)\.tgz', workflow)
    require(len(versions) == 1, 'expected one Linux smoke test pin')
    return versions[0]


def tsgolint_archive(archive, scratch):
    # The installer requires the verified tarball manifest to match this pin.
    versions = re.findall(r"^VERSION = '([^']+)'$", HELPER, re.MULTILINE)
    require(versions == [linux_version()], 'Mac and Linux tsgolint versions differ')
    unpacked = scratch / 'ZIP contents'
    subprocess.run(['ditto', '-x', '-k', archive, unpacked], check=True)
    app = unpacked / 'OpenStorm.app'
    resources = app / 'Contents/Resources'
    directory = resources / 'tsgolint'
    require(directory.is_dir() and not directory.is_symlink(), 'invalid tsgolint directory')
    require({p.name for p in directory.iterdir()} == {'tsgolint', 'LICENSE'}, 'wrong payload')
    child = directory / 'tsgolint'
    license_file = directory / 'LICENSE'
    for path in [child, license_file, resources / 'typescript/lib/tsc',
                 resources / 'typescript/lib/lib.d.ts', resources / 'typescript/LICENSE',
                 resources / 'js-debug/src/flatSessionLauncher.js', resources / 'js-debug/LICENSE']:
        info = path.lstat()
        require(stat.S_ISREG(info.st_mode) and info.st_size > 0, f'invalid file: {path}')
    for path in [child, resources / 'typescript/lib/tsc']:
        require(path.stat().st_mode & stat.S_IXUSR, f'cannot execute {path}')
    arch = subprocess.check_output(['lipo', '-archs', child], text=True).strip()
    require(arch == 'arm64', f'unexpected architecture: {arch}')
    header = subprocess.check_output(['otool', '-hv', child], text=True)
    require('MH_MAGIC_64' in header and 'EXECUTE' in header, header)
    text = license_file.read_bytes()
    require(text == LICENSE, 'incomplete MIT license')
    for notice in [b'Copyright (c) 2025 July-present VoidZero Inc. & Contributors',
                   b'Copyright (c) 2025 July typescript-eslint and other contributors']:
        require(notice in text, 'missing copyright notice')
    subprocess.run(['codesign', '--verify', '--strict', child], check=True)
    subprocess.run(['codesign', '--verify', '--deep', '--strict', app], check=True)


def fixture(path, entries):
    with tarfile.open(path, 'w:gz') as archive:
        for name, value in entries.items():
            entry = tarfile.TarInfo('package/' + name)
            if value in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                entry.type = value
                entry.linkname = 'package/package.json'
                archive.addfile(entry)
            else:
                entry.size = len(value)
                archive.addfile(entry, io.BytesIO(value))


def reject_tsgolint_package(scratch):
    # Re-pin only a disposable copy for structural cases. No production digest override.
    scripts = scratch / 'scripts/release'
    scripts.mkdir(parents=True)
    shutil.copy(ROOT / 'Cargo.toml', scratch)
    shutil.copy(HERE / 'package-macos.sh', scripts)
    shutil.copy(HERE / 'tsgolint.LICENSE', scripts)
    package = scratch / 'input.tgz'
    output = scratch / 'nightly.zip'
    manifest = {'name': '@oxlint-tsgolint/darwin-arm64', 'version': linux_version()}
    intel = scratch / 'intel'
    subprocess.run(['clang', '-arch', 'x86_64', '-x', 'c', '-', '-o', intel],
                   input=b'int main(void) { return 0; }', check=True)
    entries = {'package.json': json.dumps(manifest).encode(), 'LICENSE': LICENSE,
               'tsgolint': intel.read_bytes()}

    def reject(description, expected, source):
        (scripts / 'bundle-tsgolint.py').write_text(source)
        result = subprocess.run(['bash', scripts / 'package-macos.sh', intel, output,
                                 'unreached-typescript.tgz', package],
                                stderr=subprocess.PIPE, text=True)
        require(result.returncode != 0 and expected in result.stderr,
                f'{description}: unexpected packaging result {result.returncode}, {result.stderr}')
        require(not output.exists(), f'{description}: emitted a ZIP')

    package.write_bytes(b'corrupt archive')
    reject('corruption before extraction', 'tsgolint integrity mismatch', HELPER)

    def malformed(description, expected, members):
        fixture(package, members)
        digest = base64.b64encode(hashlib.sha512(package.read_bytes()).digest()).decode()
        source = re.sub(r"^INTEGRITY = '.*'$", f"INTEGRITY = 'sha512-{digest}'",
                        HELPER, flags=re.MULTILINE)
        reject(description, expected, source)

    for name in ('tsgolint', 'LICENSE'):
        missing = entries.copy()
        del missing[name]
        malformed(f'missing {name}', 'unexpected tsgolint package members', missing)
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
            malformed(f'linked {name} {kind}', f'expected nonempty regular file: package/{name}',
                      {**entries, name: kind})
    malformed('truncated license', 'unexpected tsgolint license', {**entries, 'LICENSE': LICENSE[:80]})
    other = json.dumps({**manifest, 'version': '0.0.0'}).encode()
    malformed('wrong version', 'unexpected tsgolint package version', {**entries, 'package.json': other})
    malformed('Intel executable', 'expected arm64 Mach-O executable', entries)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as temp:
        tsgolint_archive(Path(sys.argv[1]), Path(temp))
        reject_tsgolint_package(Path(temp))
