# Fidget Unity examples

Clone a published `unity-v<version>` release tag to get this sample project and
its matching package source. Open this directory with **Unity 6000.6.0f1**
(Unity 6.6), using **URP 17.6.0**. On first open, Unity downloads native libraries
built from the same Rust and managed runtime sources. Successful branch builds
also supply matching libraries for untagged checkouts. Open an example under
**Assets/FidgetExamples/Scenes** and press Play.

## Finding an example

Scenes and recipe scripts are organized by capability:

| Folder | Examples |
| --- | --- |
| Basics | Primitives and an animated sphere |
| Parameters | On-screen controls that update bound properties |
| Sharing | Independent instances sharing a compiled definition |
| Solids | Capsules, cones, rings, prisms, polyhedra, rounded solids and surfaces |
| Profiles | Rectangles, triangles, polygons, stars, lenses, curves and decorative profiles |
| Construction | Extrusion, revolution, lofting and blended extrusion |
| Combinations | Animated subtraction, smooth/rounded/chamfered joins, columns, stairs and surface features |
| Transforms | Twist, bend, displacement, elongation, rounding and shells |
| Repetition | Axes, grids, finite intervals, mirrors, folds and polar copies |

Start with `Basics/Primitives` and `Combinations/AnimatedSubtraction`.
`Parameters/InteractiveParameters` has pointer/touch sliders for a torus.
`Sharing/SharedDefinitions` uses `CreateSharedInstance` and animates independent
radius properties.

In `Repetition/Polar`, compare the single vent slot with the two patterned rotors.
In Play mode, select either repeated rotor and change **Count** to set how many
slots are cut around its local axis, from 1 to 16. The bore, thickness, slot
length, width and radial position are editable on all three rotors.

Feature scenes show a small set of related recipes. **Each displayed recipe has
its own mesh and fitted local sampling bounds.** GameObject transforms arrange
the display; unrelated solids are never unioned merely to fit them into one
component. Repetition and CSG examples combine geometry only when that is the
operation being demonstrated. Thin extrusions make the XY profiles visible.

Each recipe derives from `FidgetMesh<T>` and overrides `Define`. Parameterized
recipes bind their Inspector properties with `shape.Parameter`. Changing a property
updates its mesh without rebuilding the expression. Detail is adjustable. Most recipes
start at 6, Joins and slotted rotors start at 7, and Tunnel starts at 8 to resolve its creases.
Bounds cover a sampled sweep of the demonstrated parameter range,
including individual endpoints and combined settings. For example, the box exposes
three half extents, the rounded box adds corner radius, and the regular star
exposes point count, indentation, radius and extrusion depth. When extending a
recipe beyond its tested range, adjust its Bounds and rebuild.

The public modelling API is `ShapeBuilder`, documented in the package's
`SdfModelling.md`. Mercury and IQ are implementation sources and attributions,
not separate public APIs or example categories. Their notices ship in
`ThirdPartyNotices.md`.

## Source and packaging

`Assets/FidgetExamples` is the single source for sample scripts, scenes, rendering
assets and scene tools. `unity/package_unity.py` copies it into the published
package's `Samples~/Examples`. Import **Examples** from Package Manager in any
other Unity project. Runtime code lives in `unity/com.icosa.fidget`.

The manifest and lockfile use `file:../../../unity/com.icosa.fidget`. Managed
code changes are picked up by Unity from this checkout. The initial download
requires internet access. When a matching CI build is unavailable, build and
install the native plugin manually. The sample checks the recorded build inputs
before Play or a player build. Restart Unity after changing the native build
inputs so it can load the matching plugin.

On Apple Silicon, run these commands from the repository root:

```sh
python3 fidget-native/build.py --target aarch64-apple-darwin --smoke
python3 unity/package_unity.py --artifacts target/native-artifacts --targets aarch64-apple-darwin --install-local
```

For other platforms, substitute the [target for your Editor](../../fidget-native/README.md#builds).
You can also download that platform's artifact from the **Native meshing libraries**
run for this source revision and pass its containing directory as `--artifacts`.

For a different Unity project, add the published package through Package Manager
using `https://github.com/icosa-mirror/fidget.git#upm` or install the
`fidget-unity.tgz` release download. Both install methods include all supported
native libraries. Import **Examples** from the package to get the sample scenes.

## Validation and scene tools

`FidgetExamples.Editor.ExampleScenes.Create("Solids/Cones")` recreates a feature
scene using Unity's scene API and fits each recipe's bounds across its parameter
range. **Fidget > Create Feature Examples** recreates all feature scenes; close
any feature scene you intend to recreate first. The four introductory scenes are
maintained separately so their UI and animation remain focused.

`FidgetExamples.Editor.ExampleValidation.Run("Solids/Cones")` checks nonempty
meshes, finite vertices and surface normals, parameter updates without graph
rebuilds, and margins inside the saved bounds. It also saves a rendered preview
under `target/example-checks` when run in this repository. The checks exercise
each slider at both endpoints with the others at their defaults. They also test
all sliders together at their minima, midpoints and maxima.

`Icosa.Fidget.Editor.IntegrationCheck.RunModelling()` additionally checks Unity
matrix transforms and worker output. The .NET checks cover the unified builder
API and comparisons with the original formulas. Native CI builds all eight
architectures. Local Unity checks use macOS ARM64; they do not establish player,
IL2CPP or device performance for every target.
