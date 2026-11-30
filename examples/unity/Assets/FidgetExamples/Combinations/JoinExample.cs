using Icosa.Fidget;
using UnityEngine;

namespace FidgetExamples
{
    public class JoinExample : FidgetMesh<JoinExample>
    {
        public enum JoinStyle { Rounded, Smooth, Chamfered, Columns, Stairs }
        public enum JoinOperation { Union, Intersection, Subtraction }

        [field: SerializeField] public JoinStyle Style { get; set; }
        [field: SerializeField, HideInInspector] public JoinOperation Operation { get; set; }
        [field: SerializeField, Range(0.1f, 0.25f)] public float JoinRadius { get; set; } = 0.18f;
        [field: SerializeField, Range(0.17f, 0.37f)] public float ArmWidth { get; set; } = 0.22f;
        [field: SerializeField, Range(2, 12), Tooltip("Number of columns or stairs.")]
        public int Count { get; set; } = 3;

        private JoinStyle _compiledStyle;
        private JoinOperation _compiledOperation;

        protected override Expression Define(ShapeBuilder<JoinExample> shape)
        {
            _compiledStyle = Style;
            _compiledOperation = Operation;
            var width = shape.Parameter(mesh => mesh.ArmWidth);
            var radius = shape.Parameter(mesh => mesh.JoinRadius);
            var count = shape.Parameter(mesh => mesh.Count);
            ExampleInputs.JoinInputs(shape, width, out var a, out var b);

            return (Style, Operation) switch
            {
                (JoinStyle.Rounded, JoinOperation.Union) => shape.UnionRound(a, b, radius),
                (JoinStyle.Rounded, JoinOperation.Intersection) => shape.IntersectRound(a, b, radius),
                (JoinStyle.Rounded, JoinOperation.Subtraction) => shape.SubtractRound(a, b, radius),
                (JoinStyle.Smooth, JoinOperation.Union) => shape.Blend(a, b, radius),
                (JoinStyle.Smooth, JoinOperation.Intersection) => shape.IntersectBlend(a, b, radius),
                (JoinStyle.Smooth, JoinOperation.Subtraction) => shape.SubtractBlend(a, b, radius),
                (JoinStyle.Chamfered, JoinOperation.Union) => shape.UnionChamfer(a, b, radius),
                (JoinStyle.Chamfered, JoinOperation.Intersection) => shape.IntersectChamfer(a, b, radius),
                (JoinStyle.Chamfered, JoinOperation.Subtraction) => shape.SubtractChamfer(a, b, radius),
                (JoinStyle.Columns, JoinOperation.Union) => shape.UnionColumns(a, b, radius, count),
                (JoinStyle.Columns, JoinOperation.Intersection) => shape.IntersectColumns(a, b, radius, count),
                (JoinStyle.Columns, JoinOperation.Subtraction) => shape.SubtractColumns(a, b, radius, count),
                (JoinStyle.Stairs, JoinOperation.Union) => shape.UnionStairs(a, b, radius, count),
                (JoinStyle.Stairs, JoinOperation.Intersection) => shape.IntersectStairs(a, b, radius, count),
                (JoinStyle.Stairs, JoinOperation.Subtraction) => shape.SubtractStairs(a, b, radius, count),
                _ => throw new System.InvalidOperationException($"Unsupported join: {Style} {Operation}"),
            };
        }

        protected override void LateUpdate()
        {
            if (_compiledStyle != Style || _compiledOperation != Operation) Rebuild();
            base.LateUpdate();
        }
    }
}
