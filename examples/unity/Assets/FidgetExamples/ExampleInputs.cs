using Icosa.Fidget;
using UnityEngine;
namespace FidgetExamples
{
    // Common intersecting inputs for comparing join operators.
    internal static class ExampleInputs
    {
        internal static void JoinInputs(ShapeBuilder shape, Expression armWidth, out Expression a, out Expression b)
        {
            // Leave room for the full join radius between parallel faces throughout the slider range.
            a = shape.BoxExact(new Expression3(0.78f, armWidth, 0.3f));
            b = shape.Translate(shape.BoxExact(new Expression3(armWidth, 0.8f, 0.62f)), new Vector3(-0.14f, 0.135f, 0));
        }
    }
}
