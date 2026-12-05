using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

namespace Icosa.Fidget.Editor
{
    internal static class NativeBuildInputs
    {
        internal const string Manifest = "unity/native-build-inputs.txt";

        // Same byte and ordering rules as unity/native_build_inputs.py, including CRLF normalization.
        internal static string Fingerprint(string root)
        {
            var paths = new SortedSet<string>(StringComparer.Ordinal);
            foreach (string line in File.ReadLines(Path.Combine(root, Manifest)))
            {
                var parts = line.Split('|');
                string path = parts[0];
                if (!path.EndsWith("/", StringComparison.Ordinal))
                {
                    paths.Add(path);
                    continue;
                }

                string suffix = parts.Length == 2 ? parts[1] : "";
                foreach (string file in Directory.EnumerateFiles(Path.Combine(root, path), "*", SearchOption.AllDirectories))
                {
                    string name = Path.GetFileName(file);
                    if (!name.StartsWith(".", StringComparison.Ordinal) && name.EndsWith(suffix, StringComparison.Ordinal))
                        paths.Add(Path.GetRelativePath(root, file).Replace('\\', '/'));
                }
            }

            using var sha = SHA256.Create();
            var entries = new StringBuilder();
            foreach (string path in paths)
            {
                var bytes = File.ReadAllBytes(Path.Combine(root, path));
                int length = 0;
                for (int i = 0; i < bytes.Length; i++)
                {
                    if (bytes[i] == 13 && i + 1 < bytes.Length && bytes[i + 1] == 10) continue;
                    bytes[length++] = bytes[i];
                }
                entries.Append(path).Append('\0').Append(Hex(sha.ComputeHash(bytes, 0, length))).Append('\n');
            }
            return Hex(sha.ComputeHash(Encoding.UTF8.GetBytes(entries.ToString())));
        }

        internal static bool Matches(string info, string inputs) =>
            File.Exists(info) && File.ReadLines(info).Contains("Build inputs: " + inputs);

        private static string Hex(byte[] hash) => BitConverter.ToString(hash).Replace("-", "").ToLowerInvariant();
    }
}
