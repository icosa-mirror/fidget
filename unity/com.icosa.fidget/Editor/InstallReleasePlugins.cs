using System;
using System.IO;
using System.IO.Compression;
using UnityEditor;
using UnityEditor.PackageManager;
using UnityEngine;
using UnityEngine.Networking;

namespace Icosa.Fidget.Editor
{
    // A source checkout links to this local package, where native binaries are Git-ignored.
    [InitializeOnLoad]
    internal static class InstallReleasePlugins
    {
        private const string PackageName = "com.icosa.fidget";
        private const string BundleName = "fidget-unity-native.zip";
        private const string ReleaseMarker = ".fidget-release";
        private static UnityWebRequest _download;
        private static bool _resumePlay;

        static InstallReleasePlugins()
        {
            if (!Application.isBatchMode) EditorApplication.delayCall += InstallIfMissing;
        }

        private static void InstallIfMissing()
        {
            var package = UnityEditor.PackageManager.PackageInfo.FindForAssetPath($"Packages/{PackageName}/package.json");
            if (package == null || package.source != PackageSource.Local ||
                !Version.TryParse(package.version, out _) || _download != null)
                return;

            string runtime = Path.Combine(package.resolvedPath, "Runtime");
            if (!NeedsInstall(runtime, package.version)) return;

            string staging = Path.Combine(Path.GetTempPath(), $"fidget-unity-{Guid.NewGuid():N}");
            Directory.CreateDirectory(staging);
            string archive = Path.Combine(staging, BundleName);
            _download = new UnityWebRequest(
                $"https://github.com/icosa-mirror/fidget/releases/download/unity-v{package.version}/{BundleName}",
                UnityWebRequest.kHttpVerbGET, new DownloadHandlerFile(archive), null)
            {
                timeout = 180,
            };
            EditorApplication.playModeStateChanged += WaitForPlugins;
            _download.SendWebRequest().completed += _ => Finish(runtime, staging, archive, package.version);
        }

        private static void WaitForPlugins(PlayModeStateChange state)
        {
            if (state != PlayModeStateChange.ExitingEditMode) return;
            _resumePlay = true;
            EditorApplication.isPlaying = false;
        }

        private static void Finish(string runtime, string staging, string archive, string version)
        {
            EditorApplication.playModeStateChanged -= WaitForPlugins;
            try
            {
                if (_download.result != UnityWebRequest.Result.Success)
                    throw new IOException(_download.error);

                string extracted = Path.Combine(staging, "extracted");
                ZipFile.ExtractToDirectory(archive, extracted);
                InstallBundle(runtime, extracted, version);
                AssetDatabase.Refresh(ImportAssetOptions.ForceSynchronousImport);
                if (_resumePlay) EditorApplication.delayCall += () => EditorApplication.isPlaying = true;
            }
            catch (Exception error)
            {
                Debug.LogError($"Could not install the Fidget {version} native plugins. " +
                    $"Check that the Unity release is available or use the local build steps in examples/unity/README.md. {error.Message}");
            }
            finally
            {
                _resumePlay = false;
                _download.Dispose();
                _download = null;
                FileUtil.DeleteFileOrDirectory(staging);
            }
        }

        private static bool NeedsInstall(string runtime, string version)
        {
            string plugins = Path.Combine(runtime, "Plugins");
            string marker = Path.Combine(plugins, ReleaseMarker);
            return !Directory.Exists(plugins) || (File.Exists(marker) && File.ReadAllText(marker).Trim() != version);
        }

        internal static void InstallBundle(string runtime, string extracted, string version)
        {
            string source = Path.Combine(extracted, "Plugins");
            string destination = Path.Combine(runtime, "Plugins");
            if (!NeedsInstall(runtime, version)) return;

            string sourceMeta = source + ".meta";
            string[] libraries =
            {
                "Windows/x86_64/fidget_native.dll",
                "macOS/ARM64/libfidget_native.dylib",
                "macOS/x86_64/libfidget_native.dylib",
                "Linux/x86_64/libfidget_native.so",
                "Android/ARM64/libfidget_native.so",
                "Android/x86_64/libfidget_native.so",
                "iOS/FidgetNative.xcframework/ios-arm64/libfidget_native.a",
                "iOS/FidgetNative.xcframework/ios-arm64-simulator/libfidget_native.a",
            };
            if (!File.Exists(sourceMeta) || Array.Exists(libraries, file => !File.Exists(Path.Combine(source, file))))
                throw new IOException("The native archive is incomplete.");

            // Stage on the package's filesystem and let Unity see the completed directory in one operation.
            string temporary = Path.Combine(runtime, $".plugins-{Guid.NewGuid():N}");
            string previous = temporary + "-previous";
            try
            {
                FileUtil.CopyFileOrDirectory(source, temporary);
                File.WriteAllText(Path.Combine(temporary, ReleaseMarker), version);
                if (!File.Exists(destination + ".meta")) File.Copy(sourceMeta, destination + ".meta");
                if (Directory.Exists(destination)) Directory.Move(destination, previous);
                try { Directory.Move(temporary, destination); }
                catch
                {
                    if (Directory.Exists(previous)) Directory.Move(previous, destination);
                    throw;
                }
                FileUtil.DeleteFileOrDirectory(previous);
            }
            finally
            {
                FileUtil.DeleteFileOrDirectory(temporary);
            }
        }
    }
}
