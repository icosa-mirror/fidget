using System;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Runtime.InteropServices;
using UnityEditor;
using UnityEditor.Build;
using UnityEditor.Build.Reporting;
using UnityEditor.PackageManager;
using UnityEngine;
using UnityEngine.Networking;

namespace Icosa.Fidget.Editor
{
    [InitializeOnLoad]
    internal sealed class InstallReleasePlugins : IPreprocessBuildWithReport
    {
        private const string PackageName = "com.icosa.fidget";
        private const string Releases = "https://github.com/icosa-mirror/fidget/releases/download";
        private const string SessionInputs = "Icosa.Fidget.OpenedNativeInputs";
        private static UnityWebRequest _download;
        private static bool _resumePlay;

        static InstallReleasePlugins()
        {
            if (Application.isBatchMode) return;
            EditorApplication.delayCall += () => EnsureEditorPlugins(false);
            EditorApplication.playModeStateChanged += state =>
            {
                if (state == PlayModeStateChange.ExitingEditMode && !EnsureEditorPlugins(true))
                    EditorApplication.isPlaying = false;
            };
        }

        private static (string root, string runtime, string version) FindCheckout()
        {
            var package = UnityEditor.PackageManager.PackageInfo.FindForAssetPath($"Packages/{PackageName}/package.json");
            if (package == null || package.source != PackageSource.Local) return default;

            string root = Path.GetFullPath(Path.Combine(package.resolvedPath, "..", ".."));
            if (!File.Exists(Path.Combine(root, NativeBuildInputs.Manifest))) return default;

            return (root, Path.Combine(package.resolvedPath, "Runtime"), package.version);
        }

        private static string EditorLibrary()
        {
            return Application.platform switch
            {
                RuntimePlatform.OSXEditor when RuntimeInformation.ProcessArchitecture == Architecture.Arm64 =>
                    "macOS/ARM64/libfidget_native.dylib",
                RuntimePlatform.OSXEditor when RuntimeInformation.ProcessArchitecture == Architecture.X64 =>
                    "macOS/x86_64/libfidget_native.dylib",
                RuntimePlatform.WindowsEditor when RuntimeInformation.ProcessArchitecture == Architecture.X64 =>
                    "Windows/x86_64/fidget_native.dll",
                RuntimePlatform.LinuxEditor when RuntimeInformation.ProcessArchitecture == Architecture.X64 =>
                    "Linux/x86_64/libfidget_native.so",
                _ => throw new NotSupportedException("This Editor platform has no Fidget native build."),
            };
        }

        private static bool EnsureEditorPlugins(bool requestedPlay)
        {
            var checkout = FindCheckout();
            if (checkout.root == null) return true;
            try
            {
                string inputs = NativeBuildInputs.Fingerprint(checkout.root);
                string openedInputs = SessionState.GetString(SessionInputs, "");
                if (openedInputs.Length != 0 && openedInputs != inputs)
                    throw new IOException("Fidget source inputs changed while Unity was open. Restart the Editor to load the matching native plugins.");

                string library = Path.Combine(checkout.runtime, "Plugins", EditorLibrary());
                if (File.Exists(library) && NativeBuildInputs.Matches(Path.Combine(Path.GetDirectoryName(library), "BUILD-INFO.txt"), inputs))
                {
                    SessionState.SetString(SessionInputs, inputs);
                    return true;
                }

                _resumePlay |= requestedPlay;
                if (_download == null)
                {
                    string staging = Path.Combine(Path.GetTempPath(), $"fidget-unity-{Guid.NewGuid():N}");
                    Directory.CreateDirectory(staging);
                    string file = $"fidget-unity-native-{inputs}.zip";
                    string[] urls = { $"{Releases}/unity-v{checkout.version}/{file}", $"{Releases}/unity-dev/{file}" };
                    Download(checkout.root, checkout.runtime, inputs, staging, urls, 0);
                }
            }
            catch (Exception error)
            {
                Debug.LogError(error.Message);
            }
            return false;
        }

        private static void Download(string root, string runtime, string inputs, string staging, string[] urls, int index)
        {
            string archive = Path.Combine(staging, "bundle.zip");
            var handler = new DownloadHandlerFile(archive) { removeFileOnAbort = true };
            _download = new UnityWebRequest(urls[index], UnityWebRequest.kHttpVerbGET, handler, null) { timeout = 180 };
            _download.SendWebRequest().completed += _ =>
            {
                var request = _download;
                _download = null;
                bool tryNext = request.responseCode == 404 && index + 1 < urls.Length;
                try
                {
                    if (tryNext) return;
                    if (request.result != UnityWebRequest.Result.Success)
                        throw new IOException("No matching Fidget build is available yet. Wait for native CI or use the local build steps in examples/unity/README.md.");
                    if (NativeBuildInputs.Fingerprint(root) != inputs)
                        throw new IOException("Fidget sources changed during download. Reopen the sample or press Play to retry.");

                    string extracted = Path.Combine(staging, "extracted");
                    ZipFile.ExtractToDirectory(archive, extracted);
                    InstallBundle(runtime, extracted, inputs);
                    AssetDatabase.Refresh(ImportAssetOptions.ForceSynchronousImport);
                    if (_resumePlay) EditorApplication.delayCall += () => EditorApplication.isPlaying = true;
                }
                catch (Exception error)
                {
                    Debug.LogError(error.Message);
                }
                finally
                {
                    request.Dispose();
                    if (tryNext)
                    {
                        File.Delete(archive);
                        Download(root, runtime, inputs, staging, urls, index + 1);
                    }
                    else
                    {
                        _resumePlay = false;
                        FileUtil.DeleteFileOrDirectory(staging);
                    }
                }
            };
        }

        internal static void InstallBundle(string runtime, string extracted, string inputs)
        {
            string source = Path.Combine(extracted, "Plugins");
            string destination = Path.Combine(runtime, "Plugins");
            string sourceMeta = source + ".meta";
            (string library, string info)[] platforms =
            {
                ("Windows/x86_64/fidget_native.dll", "Windows/x86_64/BUILD-INFO.txt"),
                ("macOS/ARM64/libfidget_native.dylib", "macOS/ARM64/BUILD-INFO.txt"),
                ("macOS/x86_64/libfidget_native.dylib", "macOS/x86_64/BUILD-INFO.txt"),
                ("Linux/x86_64/libfidget_native.so", "Linux/x86_64/BUILD-INFO.txt"),
                ("Android/ARM64/libfidget_native.so", "Android/ARM64/BUILD-INFO.txt"),
                ("Android/x86_64/libfidget_native.so", "Android/x86_64/BUILD-INFO.txt"),
                ("iOS/FidgetNative.xcframework/ios-arm64/libfidget_native.a", "iOS/aarch64-apple-ios-BUILD-INFO.txt"),
                ("iOS/FidgetNative.xcframework/ios-arm64-simulator/libfidget_native.a", "iOS/aarch64-apple-ios-sim-BUILD-INFO.txt"),
            };
            if (!File.Exists(sourceMeta) || platforms.Any(p => !File.Exists(Path.Combine(source, p.library)) ||
                    !NativeBuildInputs.Matches(Path.Combine(source, p.info), inputs)))
                throw new IOException("The downloaded native bundle is incomplete or was built from different Fidget sources.");

            // Stage on the package's filesystem before replacing the existing directory.
            string temporary = Path.Combine(runtime, $".plugins-{Guid.NewGuid():N}");
            string previous = temporary + "-previous";
            try
            {
                FileUtil.CopyFileOrDirectory(source, temporary);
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

        public int callbackOrder => 0;

        public void OnPreprocessBuild(BuildReport report)
        {
            var checkout = FindCheckout();
            if (checkout.root == null) return;
            var target = report.summary.platform;
            if (target is not (BuildTarget.StandaloneWindows or BuildTarget.StandaloneWindows64 or
                BuildTarget.StandaloneOSX or BuildTarget.StandaloneLinux64 or BuildTarget.Android or BuildTarget.iOS))
                return;
            string inputs = NativeBuildInputs.Fingerprint(checkout.root);
            string openedInputs = SessionState.GetString(SessionInputs, "");
            if (openedInputs.Length != 0 && openedInputs != inputs)
                throw new BuildFailedException("Fidget sources changed while Unity was open. Restart the Editor before building.");

            CheckPlayerPlugins(Path.Combine(checkout.runtime, "Plugins"), target, inputs);
        }

        internal static void CheckPlayerPlugins(string plugins, BuildTarget target, string inputs)
        {
            void Require(string library, string info = null, string legacyTarget = null)
            {
                var path = Path.Combine(plugins, library);
                var record = info == null ? Path.Combine(Path.GetDirectoryName(path), "BUILD-INFO.txt") : Path.Combine(plugins, info);
                if (!File.Exists(path) || !NativeBuildInputs.Matches(record, inputs) ||
                    (legacyTarget != null && !File.ReadLines(record).Contains("Target: " + legacyTarget)))
                    throw new BuildFailedException($"Missing matching Fidget player plugin: {library}. See examples/unity/README.md.");
            }

            string DesktopArchitecture() => EditorUserBuildSettings.GetPlatformSettings(
                BuildPipeline.GetBuildTargetName(target), "Architecture")?.ToLowerInvariant();

            BuildFailedException Unsupported(string architecture) =>
                new BuildFailedException($"Fidget has no native player plugin for {target} architecture {architecture}.");

            switch (target)
            {
                case BuildTarget.Android:
                    var android = PlayerSettings.Android.targetArchitectures;
                    const AndroidArchitecture supported = AndroidArchitecture.ARM64 | AndroidArchitecture.X86_64;
                    if (android == 0 || (android & ~supported) != 0) throw Unsupported(android.ToString());
                    if ((android & AndroidArchitecture.ARM64) != 0) Require("Android/ARM64/libfidget_native.so");
                    if ((android & AndroidArchitecture.X86_64) != 0) Require("Android/x86_64/libfidget_native.so");
                    break;
                case BuildTarget.StandaloneOSX:
                    switch (DesktopArchitecture())
                    {
                        case null:
                        case "":
                        case "arm64":
                            Require("macOS/ARM64/libfidget_native.dylib");
                            break;
                        case "x64":
                            Require("macOS/x86_64/libfidget_native.dylib");
                            break;
                        case "x64arm64":
                            Require("macOS/ARM64/libfidget_native.dylib");
                            Require("macOS/x86_64/libfidget_native.dylib");
                            break;
                        default:
                            throw Unsupported(DesktopArchitecture());
                    }
                    break;
                case BuildTarget.StandaloneWindows:
                    throw Unsupported("x86");
                case BuildTarget.StandaloneWindows64:
                    var windows = DesktopArchitecture();
                    if (!string.IsNullOrEmpty(windows) && windows != "x64") throw Unsupported(windows);
                    Require("Windows/x86_64/fidget_native.dll");
                    break;
                case BuildTarget.StandaloneLinux64:
                    Require("Linux/x86_64/libfidget_native.so");
                    break;
                case BuildTarget.iOS:
                    bool simulator = PlayerSettings.iOS.sdkVersion == iOSSdkVersion.SimulatorSDK;
                    if (simulator && PlayerSettings.iOS.simulatorSdkArchitecture != AppleMobileArchitectureSimulator.ARM64)
                        throw Unsupported(PlayerSettings.iOS.simulatorSdkArchitecture.ToString());
                    string slice = simulator ? "ios-arm64-simulator" : "ios-arm64";
                    string rustTarget = simulator ? "aarch64-apple-ios-sim" : "aarch64-apple-ios";
                    const string framework = "iOS/FidgetNative.xcframework";
                    if (Directory.Exists(Path.Combine(plugins, framework)))
                        Require($"{framework}/{slice}/libfidget_native.a", $"iOS/{rustTarget}-BUILD-INFO.txt");
                    else
                        Require("iOS/libfidget_native.a", legacyTarget: rustTarget);
                    break;
            }
        }
    }
}
