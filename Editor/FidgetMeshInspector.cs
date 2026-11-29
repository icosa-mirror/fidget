using UnityEditor;
using UnityEditor.UIElements;
using UnityEngine.UIElements;

namespace Icosa.Fidget.Editor
{
    [CustomEditor(typeof(FidgetMesh), true, isFallback = true)]
    [CanEditMultipleObjects]
    internal sealed class FidgetMeshInspector : UnityEditor.Editor
    {
        public override VisualElement CreateInspectorGUI()
        {
            var root = new VisualElement();
            InspectorElement.FillDefaultInspector(root, serializedObject, this);
            if (targets.Length != 1) return root;

            var timing = new HelpBox(null, HelpBoxMessageType.None)
            {
                tooltip = "Worker time includes sampling, normals, and buffer writes. Apply time is spent on the main thread."
            };
            root.Add(timing);

            void UpdateTiming()
            {
                var stream = target is FidgetMesh mesh && mesh ? mesh.Stream : null;
                if (stream == null || (stream.AppliedDepth == 0 && !stream.CellBudgetExceeded))
                {
                    timing.style.display = DisplayStyle.None;
                    return;
                }

                timing.style.display = DisplayStyle.Flex;
                timing.text = stream.CellBudgetExceeded
                    ? $"Cell budget reached ({stream.LastVisitedCells:N0} cells)\nWorker {stream.LastWorkerMilliseconds:F2} ms"
                    : $"Last build · Depth {stream.AppliedDepth}\nWorker {stream.LastWorkerMilliseconds:F2} ms · Apply {stream.LastApplyMilliseconds:F2} ms";
            }

            UpdateTiming();
            timing.schedule.Execute(UpdateTiming).Every(200);
            return root;
        }
    }
}
