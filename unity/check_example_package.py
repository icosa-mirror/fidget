#!/usr/bin/env python3
"""Verify that the Unity example uses the package source in this checkout."""
import json
from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parent.parent
PACKAGES = ROOT / 'examples/unity/Packages'
PACKAGE = 'com.icosa.fidget'
LOCAL_PATH = f'file:../../../unity/{PACKAGE}'


def main():
    manifest = json.loads((PACKAGES / 'manifest.json').read_text())
    lockfile = json.loads((PACKAGES / 'packages-lock.json').read_text())
    dependency = manifest['dependencies'][PACKAGE]
    locked = lockfile['dependencies'][PACKAGE]
    if (dependency != LOCAL_PATH or locked['source'] != 'local'
            or locked['version'] != dependency or locked['depth'] != 0 or 'hash' in locked):
        sys.exit(f'Use {LOCAL_PATH} in both Unity example package files.')

    package = (PACKAGES / dependency.removeprefix('file:')).resolve()
    if package != ROOT / 'unity' / PACKAGE:
        sys.exit('The Unity example package path must resolve inside this checkout.')
    metadata = json.loads((package / 'package.json').read_text())
    if metadata['name'] != PACKAGE:
        sys.exit(f'The local Unity package must be named {PACKAGE}.')
    print(f'Unity example uses the local {PACKAGE} package.')


if __name__ == '__main__':
    main()
