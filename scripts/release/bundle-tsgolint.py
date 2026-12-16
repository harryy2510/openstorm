"""Install only the pinned Apple silicon lint child and its license."""

import base64
import hashlib
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import tarfile

VERSION = '7.0.2008'
INTEGRITY = 'sha512-RXcQ439KXqspwHtw39825cyFmvrkOa1AA2CnqFNNG0pVJB0FdhpfQZsDLjRc/3Mt/uEG0MWOG50Hl09J2Ra9UA=='
PACKAGE = '@oxlint-tsgolint/darwin-arm64'


def install(app, data):
    digest = base64.b64encode(hashlib.sha512(data).digest()).decode('ascii')
    if 'sha512-' + digest != INTEGRITY:
        raise ValueError('tsgolint integrity mismatch')

    # Read the same bytes we hashed. Never extract paths or follow tar links.
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as archive:
        members = archive.getmembers()
        expected = ['package/LICENSE', 'package/package.json', 'package/tsgolint']
        if sorted(m.name for m in members) != expected:
            raise ValueError('unexpected tsgolint package members')
        for member in members:
            if not member.isfile() or not member.size:
                raise ValueError(f'expected nonempty regular file: {member.name}')
        manifest = json.load(archive.extractfile('package/package.json'))
        if manifest['name'] != PACKAGE or manifest['version'] != VERSION:
            raise ValueError('unexpected tsgolint package version or name')
        license_text = archive.extractfile('package/LICENSE').read()
        if license_text != Path(__file__).with_name('tsgolint.LICENSE').read_bytes():
            raise ValueError('unexpected tsgolint license')
        binary = archive.extractfile('package/tsgolint').read()

    # Thin, little-endian MH_MAGIC_64, CPU_TYPE_ARM64 and MH_EXECUTE.
    if len(binary) < 32 or struct.unpack_from('<II4xI', binary) != (0xfeedfacf, 0x100000c, 2):
        raise ValueError('expected arm64 Mach-O executable')
    directory = app / 'Contents/Resources/tsgolint'
    directory.mkdir(parents=True)
    child = directory / 'tsgolint'
    child.write_bytes(binary)
    child.chmod(0o755)
    (directory / 'LICENSE').write_bytes(license_text)


if __name__ == '__main__':
    url = f'https://registry.npmjs.org/{PACKAGE}/-/darwin-arm64-{VERSION}.tgz'
    data = Path(sys.argv[2]).read_bytes() if len(sys.argv) == 3 else subprocess.check_output([
        'curl', '--fail', '--silent', '--show-error', '--location', '--retry', '3', url,
    ])
    install(Path(sys.argv[1]), data)
