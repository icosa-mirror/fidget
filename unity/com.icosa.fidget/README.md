# Fidget for Unity

Create implicit geometry in C#, compile its expression once, and update parameters
without rebuilding the expression. Native libraries are included in the UPM
package for Windows x64, macOS Intel/ARM64, Linux x64, Android ARM64/x64, and iOS
ARM64 device and simulator. The evaluator uses Fidget's VM, not runtime-generated machine code.

## Install

In Package Manager, choose **Install package from Git URL** and enter:

```text
https://github.com/icosa-mirror/fidget.git#upm
```

For reproducible projects, pin the published commit instead of the moving branch.
The same package supports the iOS device and simulator SDKs. To install from a
download, use the `fidget-unity.tgz` asset from a Unity release in Package Manager.
The package includes the native libraries and requires no Rust installation.

Fidget requires Unity 6.3 or later and the Universal Render Pipeline (URP).
Package Manager installs URP with Fidget. Use a URP project or assign a URP
Pipeline Asset in **Project Settings > Graphics** before importing **Examples**
from the package's Samples tab. Check that any render pipeline override for the
active quality level also uses URP.

The committed example project uses Unity 6000.6.0f1 and URP 17.6.0.

## Component workflow

Add `FidgetMesh` to a GameObject and assign a material to its MeshRenderer. Build a
shape in your script's `Start`, then update its parameters in `Update`:

```csharp
public sealed class Cutter : FidgetMesh<Cutter>
{
    public float Offset { get; set; }
    public float Radius { get; set; } = 0.32f;

    protected override Expression Define(ShapeBuilder<Cutter> s)
    {
        var body = s.Intersect(s.Sphere(0.85f), s.Box(Vector3.one * 0.65f));
        var hole = s.Translate(s.Cylinder(s.Parameter(c => c.Radius), 1.2f),
                               s.Parameter(c => c.Offset), 0, 0);
        return s.Subtract(body, hole);
    }
}
```

Attach `Cutter` to a GameObject. Other scripts update it directly:

```csharp
cutter.Offset = Mathf.Sin(Time.time) * 0.4f;
cutter.Radius = 0.3f;
```

The component calls `Define` once on first enable, prepares the expression, and
owns the native resources and Unity mesh. `Detail` defaults to 6; `Bounds` and
`Normals` are Inspector settings. The default normal mode is `Surface`. Add
`[field: SerializeField]` to a property to expose its backing field in the Inspector,
as shown in the example components.

`Detail` ranges from 1 to 11. Each additional level halves the finest
cell edge on each axis. **Regular Bounds** defaults on. It clips the shape to
`Bounds` and samples in a centered cube with a side 1% longer than the longest
dimension of `Bounds`, following Halfspace's exporter. Turn it off to sample
directly inside the rectangular bounds.

Set `FeatureSpacing` to pick a depth where the longest cell edge is strictly
smaller than the requested spacing in shape-local units, up to depth 11.
For example, spacing 0.004 selects depth 9 for a two-unit cube and depth 11
for an eight-unit cube. Zero selects the explicit Detail setting. Small features
can still fall between samples. At the depth ceiling the actual spacing may be
larger than requested. Read `Stream.AppliedCellSpacing` and `Stream.AppliedDepth`
after a successful update.

`CellBudget` limits visited octree cells per request. A value of zero uses
one million cells for depths above 8, spacing-based requests, or either adaptive mode. Existing
explicit depths through 8 run without a budget by default. If a request
exhausts its budget, the previous complete mesh stays visible.
`TryApply()` returns false, `IsPending` becomes false, and
`CellBudgetExceeded` and `LastVisitedCells` report the outcome. Raise the
budget or select coarser sampling to retry. The budget counts cells, so time
and memory also depend on the expression and the surface inside the bounds.

Enable **Adaptive Planes** to finish eligible flat patches early. It recognizes
single-axis crossings, including flat regions of a rounded box. Unsupported
expressions continue to the requested depth.

**Surface Error** is an experimental, shape-local tolerance for accepting gently
curved patches early. A positive value enables both flat and curved candidates.
Zero uses the existing sampling settings. **Feature Spacing** still sets the
finest search resolution. A surface missed at that resolution cannot be
recovered by lowering Surface Error. The tolerance applies to early patches, and
the whole mesh can have greater error at the finest cells and their transitions.

Open `Scenes/Sampling/RoundedBlockComparison` in the examples and enter Play.
Try Feature Spacing 0.008 and Surface Error 0.008, then compare with Surface
Error zero. The left model samples at fixed depth. The right uses adaptive
sampling. Both receive the same bore diameter, bridge thickness and grid offset.
The feature-spacing slider reaches depth 9 at 0.004, depth 10 at 0.002 and
depth 11 at 0.001. Each side has a two-million-cell budget. If a build reaches
that limit, its readout reports the requested depth and the last complete mesh stays visible.
`MeshStream.LastCurvedLeaves` counts accepted curved cells, and
`LastWorkerMilliseconds` includes native sampling, normals and buffer writes.
The scene also shows **ms apply**, the main-thread time for the successful
`TryApply()` call. Select **Fixed** or **Adaptive** to draw one mesh at the same
position with its text hidden. Once the build finishes, compare steady-state
GPU frame times in the device profiler with the same camera, render settings
and scene controls. **Both** restores the side-by-side view and timings.

Components update in `LateUpdate` when bound properties, explicit parameter
values, or sampling settings change. Call `RequestUpdate()` to rebuild with the
same inputs. Values are snapshotted before the worker runs. Disabling completes
outstanding work and releases mesh buffers. Reenabling reuses the prepared expression. Destruction
releases it. Call `Rebuild()` after changing expression structure, bounds, or normal
mode; ordinary property changes require no rebuild.

Property accessors are ordinary C# delegates, compatible with IL2CPP: no reflection,
runtime code generation, or string lookup. Keep them inexpensive and free of side
effects. Binding storage is reused across frames. If you override `OnEnable`,
`OnDisable`, `LateUpdate`, `OnDestroy`, or `Reset`, call the base implementation.

## Shared component definitions

Create another component using an existing component's prepared expression:

```csharp
var instance = source.CreateSharedInstance(parent);
instance.Radius = 0.7f;
```

This creates a plain shape GameObject, copying the source's meshing settings and
materials. Shape properties start at their class defaults and remain independent.
Each instance owns its own mesh and worker state. The definition is prepared only
once and retained independently, so destroying or rebuilding the source does not
invalidate its existing instances. Instances can create further shared instances.

To share with an existing component of the same type, call
`target.ShareDefinition(source)`. Its property values and settings are preserved.
Sharing selects the source's current expression; subsequent `Rebuild()` calls
change only the rebuilt component. Bind changing inputs through the accessor's
argument (`mesh => mesh.Radius`), so each instance reads its own values.

## Direct mesh-stream workflow

Compile one typed definition and bind independent model instances to its streams:

```csharp
// A plain C# model for this advanced sharing workflow:
// public sealed class SphereValues { public float Radius { get; set; } = 0.6f; }
var builder = new ShapeBuilder<SphereValues>();
var shape = builder.Compile(builder.Sphere(builder.Parameter(s => s.Radius)));
var mesh = new SphereValues();
var parameters = shape.CreateParameters(mesh);
var stream = new MeshStream(shape.Shape, settings);
meshFilter.sharedMesh = stream.Mesh;

// Each frame:
mesh.Radius = radius;
stream.TryApply();
stream.TrySchedule(parameters);

// During teardown, on the main thread:
stream.Dispose();
shape.Dispose();
```

Each call to `CreateParameters(model)` binds that model independently, so another
stream can use a different `SphereValues` without recompiling the expression. The
low-level non-generic builder and explicit parameter handles remain available for
dynamically constructed graphs; named parameters are optional there.

Keep the compiled shape until all desired streams have been created. Existing
streams retain the native expression and remain usable after `shape.Dispose()`.
Do not destroy `stream.Mesh` separately. All public controller and parameter APIs
are main-thread APIs; do not call them concurrently.

`TrySchedule` returns false while busy, without queuing the request. On success it
copies parameter values into a persistent native snapshot, so subsequent parameter
edits cannot change work already running. The previous completed mesh remains
visible. `TryApply` never waits for unfinished work; disposal does wait, to avoid
freeing resources a job still uses. An overload accepts a per-request depth.

## Shapes and settings

1. `Sphere`, `Box` (half extents), `Cylinder` (Y axis), and `Torus` produce implicit
   expressions. `Union`, `Intersect`, and `Subtract` combine them.
2. Arithmetic, `Min`, `Max`, `Abs`, `Sqrt`, `Square`, `Sin`, and `Cos` support custom
   expressions using the builder's `X`, `Y`, and `Z` coordinates.
3. `Translate`, `RotateY` (radians), affine `Transform`, and general `Remap` change
   coordinates. Expressions and low-level parameter keys must come from the same builder.
4. `MeshSettings.Bounds` is a local-space clipping box with the default
   `RegularBounds` setting. When regular bounds are disabled it is the sampling
   domain. Depth ranges from 1 to 11. Thin details below the sampling resolution
   can be missed.
5. `MeshNormals.None` writes positions and indices only. `MeshNormals.Smooth`
   additionally writes area-weighted smooth normals for ordinary lit materials.
   This costs a worker-side triangle pass; it does not split hard edges or add UVs.
   Use solid-color URP Lit or triplanar materials when UVs are unnecessary.
6. `MeshNormals.Surface` evaluates Fidget's expression gradients using the branch
   trace selected at each triangle's centroid. Different corner normals get
   separate render vertices; geometric positions and triangles are unchanged.
   Singular corner gradients (for example cone tips) use the selected face's
   interior gradient; if that is singular too, it uses finite differences of
   the selected branch. If that branch is locally constant at a zero-sign
   boundary, finite differences of the original field recover the face-interior
   limit. Corner gradients are oriented into the face-interior hemisphere so
   signed-distance branches do not flip normals across floating-point surface
   offsets. This requires an additional gradient evaluation per face. There is no crease-angle threshold. This is recovered face classification,
   not provenance exported by the mesher: a triangle spanning a branch boundary
   cannot represent that transition exactly. It adds expression evaluation,
   normal storage, and potentially more render vertices. The rounded-box Boolean
   example has been visually reviewed; this is not a universal hard-edge guarantee.

### Shape modelling

[ShapeBuilder modelling](SdfModelling.md) covers solids, XY profiles, exact-distance
alternatives, surface features, joins, repetition and deformations in the same
expression-first API. The formulas from Mercury hg_sdf and Inigo Quilez are
available through `ShapeBuilder` and `ShapeBuilder<T>`; package 0.7.0 removes the
separate public `HgSdf` and `IqSdf` APIs.

```csharp
var box = shape.RoundedBox(new Expression3(0.6f, 0.8f, 0.4f), radius);
return shape.TwistY(box, twist);
```

Existing methods retain their behavior. Use `BoxExact`, `RectangleExact`,
`CylinderExact`, `ExtrudeZExact` and `ScaleUniformExact` when subsequent operations
need Euclidean distance values. The Mercury-named sample scene now uses the
unified API, including the parameterized twisted dodecahedron experiment.
See the [IQ migration guide](IqSdf.md) and [Mercury migration guide](HgSdf.md)
for source-function mappings. Attribution and Mercury's MIT notice remain in
[ThirdPartyNotices.md](ThirdPartyNotices.md).

### Standard shape library

The builder also exposes `Circle`, `Rectangle`, centered `Sphere`, corner-based
`Box(lower, upper)`, `Blend`, `Inverse`, `Difference`, multi-input `Union` and
`Intersection`, `Move`, `Scale`, `ScaleUniform`, `Reflect` / `ReflectX` / `ReflectY`
/ `ReflectZ` / `ReflectXY`, arbitrary-axis `Rotate`, `RotateX`, `RotateZ`,
`RevolveY`, `ExtrudeZ`, `LoftZ`, and `RepeatX`. These methods build expressions in
C#; no Rust scripting or separate `fidget-shapes` installation is required.
They work on both `ShapeBuilder` and `ShapeBuilder<T>`.

```csharp
protected override Expression Define(ShapeBuilder<MyShape> s)
{
    var radius = s.Parameter(mesh => mesh.Radius);
    var profile = s.Circle(radius);
    var solid = s.ExtrudeZ(profile, -0.3f, 0.3f);
    return s.Blend(solid, s.Translate(s.Sphere(0.4f), 0.4f, 0, 0), 0.15f);
}
```

Conventions and differences from the Rust structs:

- All rotation methods use **radians**, including the existing `RotateY`.
  Multiply degrees by `Mathf.Deg2Rad`. Rotations accept a fixed axis/center and
  expression-valued angle; scaling, reflection offsets, extrusion/loft limits,
  blend radius, and repetition spacing can also use bound parameters.
- `Box(halfExtents)` remains available; `Box(lower, upper)` uses corners.
  `Circle(center, radius)` uses XY, and `Sphere(center, radius)` uses XYZ.
- `RevolveY` maps an XY profile to `(sqrt(X² + Z²) - offset, Y, 0)`.
  A circle centered at the origin with a positive radial offset creates a torus.
  This uses the geometric Y axis; the current Rust helper's coordinate mapping
  differs. `ExtrudeZ` and `LoftZ` sample their profiles at Z = 0.
- `Reflect` normalizes its supplied normal; offset is measured along that unit
  normal. `ReflectXY` reflects across X = Y at offset zero.
- Multi-input `Union` and `Intersection` require at least one input. Unlike the
  Rust empty-list convention, they do not emit infinite constants.
- Keep scale factors nonzero, blend/repetition radii positive, and loft upper
  greater than lower. Constant non-positive blend radius falls back to union.
  Scale remaps coordinates without correcting field magnitudes, as in Rust.
- `RepeatX` repeats every `2 * radius`, using Euclidean modulo, so negative X
  wraps correctly. Its offset follows the Rust cell-mapping convention. Match
  field values across cell boundaries to avoid discontinuities and use explicit
  meshing bounds to select a finite region.

The current package requires **ABI 10** native libraries. Rebuild/package matching native
libraries before using updated C# sources with an older published package.
The **Shape Library** sample scene uses four small `FidgetMesh<T>` components to show
extrusion, blending, lofting, revolution,
reflection, scaling, rotation, and repetition with editable Inspector properties.

Parameter values must be finite; applications must also keep expressions valid
(e.g. avoid division by zero and negative square roots). Bounds, depth, graph
references, and parameter ownership are checked before native work where possible.
Invalid arguments and native failures produce descriptive managed exceptions.

## Examples

Import **Examples** from Package Manager. Scenes and recipe scripts are grouped
by capability: Basics, Parameters, Sharing, Solids, Profiles, Construction,
Combinations, Transforms and Repetition. Start with `Scenes/Basics/Primitives`
or `Scenes/Combinations/AnimatedSubtraction`.

Feature scenes compare related operations, with a separate `FidgetMesh<T>` and
fitted sampling bounds for each displayed recipe. Layout uses GameObject
transforms. Change a shape's Inspector property in Play mode to update its mesh
without rebuilding the expression. Profiles are shown as thin extrusions.

`Parameters/InteractiveParameters` adds torus sliders, `Sharing/SharedDefinitions`
shares one definition between independent components, and `Basics/AnimatedSphere`
shows a minimal animated property. See the sample README and `SdfModelling.md`
for the full scene guide and modelling conventions.

## Data path

The worker calls Fidget, sizes Unity writable MeshData buffers to the actual output,
and writes positions/indices directly into those buffers. Bounds are computed in
the position-copy pass. Optional normals use a separate vertex stream. The worker
then frees Fidget's original mesh. The main thread applies the result to one
persistent Unity Mesh without rescanning bounds or indices.

There are no managed vertex/index arrays, managed callbacks from Rust, per-frame
Tasks, or an additional native thread pool. The compiled expression and parameter
storage are reused. Fidget still allocates meshing scratch/output, and Unity
allocates writable buffers and performs the GPU upload. This is not a zero-copy
GPU implementation. Direct graphics-buffer handles are not CPU-writable pointers.

## Validation and platforms

The native C smoke test covers parameter updates, shared-shape lifetime, custom
bounds, normals, output indices, and invalid arguments. Native CI builds every
packaged target and checks Android 16 KB alignment and iOS static linking.

Native build results do not establish Unity player or device compatibility.
Record Windows Editor, IL2CPP player, and mobile-device checks separately when
releasing a new package. The iOS post-build hook links iconv into UnityFramework.
The example project's README records its current live validation results.
