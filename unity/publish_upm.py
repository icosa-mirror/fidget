#!/usr/bin/env python3
"""Publish complete CI packages as UPM Git branches."""
import argparse
import json
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import tarfile


def git(directory, *args, capture=False):
    result = subprocess.run(['git', '-C', str(directory), *args], check=True,
                            text=True, capture_output=capture)
    return result.stdout.strip() if capture else None


def stable_version(version):
    if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', version):
        raise ValueError(f'Expected a stable UPM version, got {version!r}')
    return tuple(map(int, version.split('.')))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--artifacts', type=Path, required=True)
    parser.add_argument('--repository', required=True)
    parser.add_argument('--run-id', required=True)
    parser.add_argument('--source-commit', help='Require the binaries to come from this source revision')
    parser.add_argument('--work-dir', type=Path, required=True)
    parser.add_argument('--dry-run', action='store_true', help='Validate both packages without creating or pushing Git branches')
    args = parser.parse_args()
    # A new directory prevents touching any pre-existing checkout or local work.
    args.work_dir.mkdir(parents=True, exist_ok=False)
    unified = (args.artifacts / 'fidget-unity.tgz').is_file()
    variants = [('unified', 8)] if unified else [('device', 7), ('simulator', 3)]
    prepared = []
    for variant, count in variants:
        extracted = args.work_dir / f'extracted-{variant}'
        filename = 'fidget-unity.tgz' if unified else f'fidget-unity-{variant}.tgz'
        with tarfile.open(args.artifacts / filename) as archive:
            archive.extractall(extracted, filter='data')
        package = extracted / 'package'
        manifest = json.loads((package / 'package.json').read_text())
        if manifest['name'] != 'com.icosa.fidget':
            raise ValueError('Unexpected package identity')
        stable_version(manifest['version'])
        if (package / '.git').exists():
            raise ValueError('Package must not contain Git repository metadata')
        libraries = [p for p in package.rglob('*') if p.suffix in ('.dll', '.so', '.dylib', '.a')]
        if len(libraries) != count:
            raise ValueError(f'{variant}: expected {count} platform libraries')
        ios = package / 'Runtime/Plugins/iOS'
        framework = ios / 'FidgetNative.xcframework'
        slice_targets = {}
        if unified:
            with (framework / 'Info.plist').open('rb') as plist:
                slices = plistlib.load(plist)['AvailableLibraries']
            for entry in slices:
                if entry['SupportedArchitectures'] != ['arm64'] or entry['SupportedPlatform'] != 'ios':
                    raise ValueError('Unexpected XCFramework architecture or platform')
                variant_name = entry.get('SupportedPlatformVariant', '')
                suffix = {'': '', 'simulator': '-sim'}[variant_name]
                slice_targets[framework / entry['LibraryIdentifier'] / entry['LibraryPath']] = 'aarch64-apple-ios' + suffix
            if len(slices) != 2 or set(slice_targets.values()) != {'aarch64-apple-ios', 'aarch64-apple-ios-sim'}:
                raise ValueError('The iOS XCFramework must contain the device and simulator slices')
            if not slice_targets.keys() <= set(libraries):
                raise ValueError('Missing XCFramework slice library')
        source_commits = set()
        for library in libraries:
            if library in slice_targets:
                info = (ios / f'{slice_targets[library]}-BUILD-INFO.txt').read_text()
                importer = Path(f'{framework}.meta')
            else:
                info = (library.parent / 'BUILD-INFO.txt').read_text()
                importer = Path(f'{library}.meta')
            if 'ABI: 10\n' not in info or not importer.is_file():
                raise ValueError(f'{library}: missing ABI-v10 provenance or importer metadata')
            source_commits.add(next(line for line in info.splitlines() if line.startswith('Source commit: ')))
        if len(source_commits) != 1:
            raise ValueError('Package contains libraries from different source commits')
        if args.source_commit and source_commits != {f'Source commit: {args.source_commit}'}:
            raise ValueError('Package libraries do not match the requested source revision')
        branches = ('upm', 'upm-simulator') if unified else (('upm',) if variant == 'device' else ('upm-simulator',))
        prepared.extend((branch, package, manifest['version']) for branch in branches)

    if args.dry_run:
        for branch, package, version in prepared:
            print(f'{branch}: validated complete package {version} at {package.resolve()}')
        return

    remote = f'https://github.com/{args.repository}.git'
    checkout = args.work_dir / 'publication'
    checkout.mkdir()
    git(checkout, 'init')
    git(checkout, 'remote', 'add', 'origin', remote)
    git(checkout, 'config', 'user.name', 'github-actions[bot]')
    git(checkout, 'config', 'user.email', '41898282+github-actions[bot]@users.noreply.github.com')
    updates = []
    for branch, package, version in prepared:
        published = None
        exists = git(checkout, 'ls-remote', '--heads', 'origin', f'refs/heads/{branch}', capture=True)
        if exists:
            git(checkout, 'fetch', '--depth', '1', 'origin', branch)
            published = json.loads(git(checkout, 'show', 'FETCH_HEAD:package.json', capture=True))['version']
            if stable_version(version) < stable_version(published):
                parser.error(f'{branch} already serves {published}; refusing to publish older version {version}')
            git(checkout, 'checkout', '-B', branch, 'FETCH_HEAD')
            git(checkout, 'rm', '-r', '--ignore-unmatch', '.')
        else:
            git(checkout, 'switch', '--orphan', branch)
        shutil.copytree(package, checkout, dirs_exist_ok=True)
        git(checkout, 'add', '--all')
        if not git(checkout, 'diff', '--cached', '--name-only', capture=True):
            print(f'{branch}: package already current')
            continue
        if version == published:
            parser.error(f'{branch} already serves different package contents at version {version}; bump the version before publishing')
        git(checkout, 'commit', '-m', f'Keep UPM consumers on matching Fidget {version} libraries from native CI run {args.run_id}')
        updates.append(f'refs/heads/{branch}:refs/heads/{branch}')
    if updates:
        # Advance both compatibility URLs together and reject concurrent updates.
        git(checkout, 'push', '--atomic', 'origin', *updates)
        for ref in updates:
            branch, _ = ref.split(':')
            print(f'{branch}: {git(checkout, "rev-parse", branch, capture=True)}')


if __name__ == '__main__':
    main()
