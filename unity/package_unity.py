#!/usr/bin/env python3
"""Assemble a local UPM package from source and ABI-v10 native build artifacts."""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile
import uuid
from native_build_inputs import fingerprint

ROOT = Path(__file__).resolve().parent.parent
PLATFORMS = {
    "x86_64-pc-windows-msvc": ("Windows/x86_64", "fidget_native.dll", "Standalone", "Win64", "x86_64", "Windows"),
    "aarch64-apple-darwin": ("macOS/ARM64", "libfidget_native.dylib", "Standalone", "OSXUniversal", "ARM64", "OSX"),
    "x86_64-apple-darwin": ("macOS/x86_64", "libfidget_native.dylib", "Standalone", "OSXUniversal", "x86_64", "OSX"),
    "x86_64-unknown-linux-gnu": ("Linux/x86_64", "libfidget_native.so", "Standalone", "Linux64", "x86_64", "Linux"),
    "aarch64-linux-android": ("Android/ARM64", "libfidget_native.so", "Android", "Android", "ARM64", None),
    "x86_64-linux-android": ("Android/x86_64", "libfidget_native.so", "Android", "Android", "x86_64", None),
    "aarch64-apple-ios": ("iOS", "libfidget_native.a", "iPhone", "iOS", "AnyCPU", None),
    "aarch64-apple-ios-sim": ("iOS", "libfidget_native.a", "iPhone", "iOS", "AnyCPU", None),
}
IOS_TARGETS = ("aarch64-apple-ios", "aarch64-apple-ios-sim")


def guid(path):
    return uuid.uuid5(uuid.NAMESPACE_URL, f"com.icosa.fidget/{path}").hex


def plugin_meta(path, platform):
    _, _, group, target, cpu, editor_os = platform
    editor = 1 if editor_os else 0
    return f"""fileFormatVersion: 2
guid: {guid(path)}
PluginImporter:
  serializedVersion: 2
  isPreloaded: 0
  isOverridable: 0
  isExplicitlyReferenced: 0
  validateReferences: 1
  platformData:
  - first:
      Any:
    second:
      enabled: 0
      settings: {{}}
  - first:
      Editor: Editor
    second:
      enabled: {editor}
      settings:
        CPU: {cpu if editor else 'AnyCPU'}
        OS: {editor_os or 'AnyOS'}
  - first:
      {group}: {target}
    second:
      enabled: 1
      settings:
        CPU: {cpu}
"""


def add_plugins(package, sources):
    if all(target in sources for target in IOS_TARGETS):
        relative = Path("Runtime/Plugins/iOS/FidgetNative.xcframework")
        destination = package / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run([
            "xcodebuild", "-create-xcframework",
            "-library", str(sources[IOS_TARGETS[0]] / "libfidget_native.a"),
            "-library", str(sources[IOS_TARGETS[1]] / "libfidget_native.a"),
            "-output", str(destination.resolve()),
        ], check=True)
        destination.with_suffix(".xcframework.meta").write_text(
            plugin_meta(relative.as_posix(), PLATFORMS[IOS_TARGETS[0]])
        )
        for target in IOS_TARGETS:
            shutil.copy2(sources[target] / "BUILD-INFO.txt", destination.parent / f"{target}-BUILD-INFO.txt")
        sources = {target: source for target, source in sources.items() if target not in IOS_TARGETS}

    for target, source in sources.items():
        platform = PLATFORMS[target]
        relative = Path("Runtime/Plugins") / platform[0] / platform[1]
        destination = package / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / platform[1], destination)
        shutil.copy2(source / "BUILD-INFO.txt", destination.parent / "BUILD-INFO.txt")
        destination.with_name(f"{destination.name}.meta").write_text(plugin_meta(relative.as_posix(), platform))


def add_metadata(package):
    # Stable identities across package rebuilds. Unity fills in importer defaults.
    for path in list(package.rglob("*")):
        if path.name.endswith(".meta") or any(parent.suffix == ".xcframework" for parent in path.parents):
            continue
        meta = path.with_name(f"{path.name}.meta")
        if not meta.exists():
            folder = "folderAsset: yes\n" if path.is_dir() else ""
            meta.write_text(f"fileFormatVersion: 2\nguid: {guid(path.relative_to(package).as_posix())}\n{folder}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    destination = parser.add_mutually_exclusive_group()
    destination.add_argument("--output", type=Path, default=ROOT / "target/unity-package/com.icosa.fidget")
    destination.add_argument("--install-local", action="store_true",
                             help="Install native plugins into the package used by this checkout's Unity example")
    parser.add_argument("--targets", nargs="+", choices=PLATFORMS, required=True)
    args = parser.parse_args()
    if not args.install_local and args.output.exists():
        parser.error("Output already exists; choose a new destination to avoid stale native plugins")
    sources = {}
    inputs = fingerprint(ROOT)
    for target in args.targets:
        source = args.artifacts / target
        if not source.is_dir():
            source = args.artifacts / f"fidget-native-{target}"
        info = (source / "BUILD-INFO.txt").read_text()
        if "ABI: 10\n" not in info:
            parser.error(f"{target} needs ABI-v10 artifacts for cubic meshing bounds")
        if f"Build inputs: {inputs}" not in info.splitlines():
            parser.error(f"{target} was built from different sources. Build or download the matching artifact.")
        if not (source / PLATFORMS[target][1]).is_file():
            parser.error(f"Missing library for {target}")
        sources[target] = source.resolve()
    package_source = ROOT / "unity/com.icosa.fidget"
    if args.install_local:
        with tempfile.TemporaryDirectory() as temporary:
            package = Path(temporary)
            add_plugins(package, sources)
            add_metadata(package)
            shutil.copytree(package / "Runtime", package_source / "Runtime", dirs_exist_ok=True)
            if any(target in sources for target in IOS_TARGETS):
                ios = package_source / "Runtime/Plugins/iOS"
                if all(target in sources for target in IOS_TARGETS):
                    (ios / "libfidget_native.a").unlink(missing_ok=True)
                    (ios / "libfidget_native.a.meta").unlink(missing_ok=True)
                    (ios / "BUILD-INFO.txt").unlink(missing_ok=True)
                    (ios / "BUILD-INFO.txt.meta").unlink(missing_ok=True)
                else:
                    framework = ios / "FidgetNative.xcframework"
                    if framework.exists():
                        shutil.rmtree(framework)
                    framework.with_suffix(".xcframework.meta").unlink(missing_ok=True)
                    for target in IOS_TARGETS:
                        (ios / f"{target}-BUILD-INFO.txt").unlink(missing_ok=True)
                        (ios / f"{target}-BUILD-INFO.txt.meta").unlink(missing_ok=True)
            (package_source / "Runtime/Plugins/.fidget-release").unlink(missing_ok=True)
        print(f"Installed {len(sources)} target(s): {package_source / 'Runtime/Plugins'}")
        return

    shutil.copytree(package_source, args.output,
                    ignore=shutil.ignore_patterns("Plugins", "Plugins.meta", ".DS_Store", ".DS_Store.meta"))
    # The runnable Unity project is the single source for the UPM sample assets.
    shutil.copytree(ROOT / "examples/unity/Assets/FidgetExamples", args.output / "Samples~/Examples",
                    ignore=shutil.ignore_patterns(".DS_Store", ".DS_Store.meta"))
    shutil.copy2(ROOT / "examples/unity/Assets/FidgetExamples.meta", args.output / "Samples~/Examples.meta")
    shutil.copy2(ROOT / "LICENSE.txt", args.output / "LICENSE.md")
    add_plugins(args.output, sources)
    add_metadata(args.output)
    print(f"Packaged {len(sources)} target(s): {args.output.resolve()}")


if __name__ == "__main__":
    main()
