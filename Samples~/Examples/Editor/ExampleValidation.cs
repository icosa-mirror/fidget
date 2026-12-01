using System;
using System.Linq;
using System.Collections.Generic;
using Icosa.Fidget;
using UnityEditor.SceneManagement;
using UnityEngine;
namespace FidgetExamples.Editor
{
    public static class ExampleValidation
    {
        private static void CheckBounds(string name, Vector3[] vertices, Bounds bounds)
        {
            bounds.Expand(-0.015f);
            foreach (var vertex in vertices)
                if (!bounds.Contains(vertex)) throw new Exception(name + " reaches its sampling boundary");
        }

        public static string Run(string name)
        {
            if (name == SamplingComparisonScene.Name) return SamplingComparisonScene.Validate();
            var entries = ExampleCatalog.Entries.Where(e => e.Scene == name).ToArray();
            if (entries.Length == 0) throw new ArgumentException(name);
            var scene = EditorSceneManager.OpenPreviewScene(ExampleSceneLayout.RootFolder() + "/Scenes/" + name + ".unity");
            int vertices = 0;
            try
            {
                foreach (var entry in entries)
                {
                    var mesh = scene.GetRootGameObjects().Where(g => entry.Type != typeof(JoinExample) || g.name == entry.Title)
                        .Select(g => g.GetComponent(entry.Type)).OfType<FidgetMesh>().Single();
                    entry.Type.GetMethod("Rebuild").Invoke(mesh, null);
                    var bounds = (Bounds)entry.Type.GetField("Bounds").GetValue(mesh);
                    ExampleControls.ForEachJoinStyle(mesh, () =>
                    {
                        var label = mesh is JoinExample join ? $"{join.Style} {mesh.name}" : entry.Type.Name;
                        var before = ExampleMeshChecks.Apply(mesh).vertices;
                        var parameters = mesh.Parameters;
                        CheckBounds(label, before, bounds);
                        var changed = new Dictionary<string, bool>();
                        ExampleControls.Sweep(mesh, control =>
                        {
                            var after = ExampleMeshChecks.Apply(mesh).vertices;
                            CheckBounds(label + " at " + control, after, bounds);
                            if (!ReferenceEquals(parameters, mesh.Parameters)) throw new Exception("Property change rebuilt the graph");
                            bool different = before.Length != after.Length;
                            for (int j = 0; !different && j < before.Length; j++)
                                different = (before[j] - after[j]).sqrMagnitude > 0.000001f;
                            changed[control] = different || (changed.TryGetValue(control, out var earlier) && earlier);
                        });
                        foreach (var control in changed)
                            if (!control.Value && control.Key != "combined sliders") throw new Exception(label + " ignored " + control.Key);
                    });
                    vertices += ExampleMeshChecks.Apply(mesh).vertexCount;
                }
                ExampleRender.Capture(scene, name);
                return "PASS " + name + ": " + entries.Length + " meshes; " + vertices + " vertices; finite normals, parameter sweep and bounds";
            }
            finally
            {
                foreach (var mesh in scene.GetRootGameObjects().SelectMany(g => g.GetComponentsInChildren<FidgetMesh>())) UnityEngine.Object.DestroyImmediate(mesh);
                EditorSceneManager.ClosePreviewScene(scene);
            }
        }
    }
}
