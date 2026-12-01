# Assembling the Unity package

Applications consume the complete package through Unity Package Manager:

```json
"com.icosa.fidget": "https://github.com/icosa-mirror/fidget.git#upm"
```

The `upm` branch and the release's `fidget-unity.tgz` contain both C# and all
native libraries. The iOS XCFramework contains distinct ARM64 device and
simulator slices. Existing `upm-simulator` installations receive the same package.
The example lives in `examples/unity`.

To release, update the version in `com.icosa.fidget/package.json`, then tag the
reviewed source commit `unity-v<version>` and push the tag to `icosa-mirror/fidget`.
The native workflow builds all eight targets, assembles one package, updates the
Git package branches together, and publishes versioned download assets on GitHub.
Ordinary branch pushes build without publishing.

The [example project](../examples/unity/README.md#source-and-packaging) uses this
checkout's `com.icosa.fidget` source through a relative package path. The Unity
Editor installs the matching native release bundle on first open. Use
`package_unity.py --install-local` for native development and unpublished builds.

The runnable project's
`examples/unity/Assets/FidgetExamples` folder is the single source for UPM samples;
packaging copies it to `Samples~/Examples`, preserving its asset GUIDs. Native
binaries and generated package files are assembled under `target/`. Local
installs place the selected plugins in Git-ignored `Runtime/Plugins`.
Rust/CI build artifacts must contain `ABI: 10` in `BUILD-INFO.txt`; older archives
intentionally fail this check.

For a local Windows package:

```text
python fidget-native/build.py --target x86_64-pc-windows-msvc --smoke
python unity/package_unity.py --artifacts target/native-artifacts --targets x86_64-pc-windows-msvc --output target/unity-package/com.icosa.fidget
```

The output must be a new directory, so old platform binaries cannot silently
survive a rebuild. `--artifacts` accepts either the local native-artifacts layout
or the directories produced by downloading the native CI artifacts. Supply the
required Rust targets after `--targets`. Selecting both iOS variants uses Xcode
to assemble them into a single XCFramework.
The script writes deterministic asset GUIDs and explicit plugin compatibility
settings.

The native workflow assembles an installable UPM tarball and a native-only ZIP
for the checkout. The tarball contains the platform libraries, importer settings,
runtime sources, examples, Editor integration check and license.

See the [package README](com.icosa.fidget/README.md) for the ownership model,
installation, usage and the current validation limits.

Apple Silicon macOS and iOS libraries are cross-compiled on Intel macOS runners
because hosted ARM runner shortages can prevent a complete package build. Before
pushing a release tag, validate the reviewed source revision's CI-built Apple
Silicon library with the C smoke test and Unity Editor integration checks. The CI build record
correctly marks that target's desktop smoke execution as false; local runtime
validation is an additional release check.

Push and PR runs for the same source head share a concurrency group, retaining
both checks while preventing them from competing for macOS runners.
