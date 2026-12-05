//! Compiled expression graphs and independent parameterized meshers.
use crate::{
    FidgetBounds, FidgetMesh, INVALID_ARGUMENT, MESH_FAILED, OK, PANIC,
};
use fidget_core::{
    context::Tree, render::ThreadPool, shape::ShapeVars, var::Var, vm::VmShape,
};
use fidget_mesh::{BuildInterrupted, BuildStats, Octree, Settings};
use fidget_shapes::types::Vec3;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::Arc,
};

/// A topologically ordered expression instruction (see the C header).
#[repr(C)]
pub struct FidgetNode {
    opcode: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    value: f32,
}

struct Compiled {
    tree: Tree,
    shape: VmShape,
    parameters: Vec<Var>,
}

/// Immutable compiled expression; meshers retain their own reference.
pub struct FidgetShape(Arc<Compiled>);

/// Single-caller mesher with reusable parameter storage.
pub struct FidgetMesher {
    compiled: Arc<Compiled>,
    clipped: Option<(FidgetBounds, VmShape)>,
    values: ShapeVars<f32>,
    surface: crate::surface::SurfaceWorkspace,
}

#[repr(C)]
#[derive(Default)]
pub struct FidgetSamplingStats {
    visited: u32,
    interval_rejections: u32,
    finest_leaves: u32,
}

#[repr(C)]
pub struct FidgetSampling {
    depth: u32,
    max_cells: u32,
    planar: u32,
}

impl From<BuildStats> for FidgetSamplingStats {
    fn from(s: BuildStats) -> Self {
        Self {
            visited: s.visited,
            interval_rejections: s.interval_rejections,
            finest_leaves: s.finest_leaves,
        }
    }
}

#[repr(C)]
pub struct FidgetSamplingV2 {
    sampling: FidgetSampling,
    surface_error: f32,
}

#[repr(C)]
pub struct FidgetSamplingV3 {
    sampling: FidgetSamplingV2,
    regular_bounds: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct FidgetSamplingReport {
    work: FidgetSamplingStats,
    planar_leaves: u32,
    curved_leaves: u32,
}
impl From<BuildStats> for FidgetSamplingReport {
    fn from(s: BuildStats) -> Self {
        Self {
            work: s.into(),
            planar_leaves: s.planar_leaves,
            curved_leaves: s.curved_leaves,
        }
    }
}

fn compile(nodes: &[FidgetNode], parameter_count: u32) -> Option<FidgetShape> {
    let parameters: Vec<_> = (0..parameter_count).map(|_| Var::new()).collect();
    let mut trees: Vec<Tree> = Vec::with_capacity(nodes.len());
    for n in nodes {
        let at = |i: u32| trees.get(i as usize).cloned();
        let t = match n.opcode {
            0 if n.value.is_finite() => Tree::from(n.value),
            1 => Tree::x(),
            2 => Tree::y(),
            3 => Tree::z(),
            4 => Tree::from(*parameters.get(n.a as usize)?),
            5 => at(n.a)?.neg(),
            6 => at(n.a)?.abs(),
            7 => at(n.a)?.sqrt(),
            8 => at(n.a)?.square(),
            9 => at(n.a)?.sin(),
            10 => at(n.a)?.cos(),
            11 => at(n.a)? + at(n.b)?,
            12 => at(n.a)? - at(n.b)?,
            13 => at(n.a)? * at(n.b)?,
            14 => at(n.a)? / at(n.b)?,
            15 => at(n.a)?.min(at(n.b)?),
            16 => at(n.a)?.max(at(n.b)?),
            17 => at(n.a)?.remap_xyz(at(n.b)?, at(n.c)?, at(n.d)?),
            18 => at(n.a)?.modulo(at(n.b)?),
            19 => at(n.a)?.floor(),
            20 => at(n.a)?.atan2(at(n.b)?),
            21 => at(n.a)?.compare(at(n.b)?),
            22 => at(n.a)?.and(at(n.b)?),
            23 => at(n.a)?.or(at(n.b)?),
            24 => at(n.a)?.not(),
            25 => at(n.a)?.exp(),
            26 => at(n.a)?.ln(),
            _ => return None,
        };
        trees.push(t);
    }
    let tree = trees.pop()?;
    Some(FidgetShape(Arc::new(Compiled {
        shape: VmShape::from(tree.clone()),
        tree,
        parameters,
    })))
}

/// Compiles the final node as the root. References must point backwards.
/// # Safety
/// `nodes` must address `count` initialized instructions, and `out` must be
/// writable pointer storage. Neither pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_shape_compile(
    nodes: *const FidgetNode,
    count: u32,
    parameter_count: u32,
    out: *mut *mut FidgetShape,
) -> i32 {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    unsafe { out.write(ptr::null_mut()) };
    if nodes.is_null()
        || count == 0
        || count > 1_000_000
        || parameter_count > 4096
    {
        return INVALID_ARGUMENT;
    }
    match catch_unwind(|| {
        compile(
            unsafe { std::slice::from_raw_parts(nodes, count as usize) },
            parameter_count,
        )
    }) {
        Ok(Some(shape)) => {
            unsafe { out.write(Box::into_raw(Box::new(shape))) };
            OK
        }
        Ok(None) => INVALID_ARGUMENT,
        Err(_) => PANIC,
    }
}

/// Releases a compiled-shape reference; existing meshers remain usable.
/// # Safety
/// Non-null `shape` must be a live handle owned by the caller, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_shape_free(shape: *mut FidgetShape) {
    if !shape.is_null() {
        unsafe { drop(Box::from_raw(shape)) };
    }
}

/// Creates independent meshing state sharing the compiled expression.
/// # Safety
/// `shape` must be live and `out` writable. No concurrent freeing of `shape`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_create(
    shape: *const FidgetShape,
    out: *mut *mut FidgetMesher,
) -> i32 {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    unsafe { out.write(ptr::null_mut()) };
    let Some(shape) = (unsafe { shape.as_ref() }) else {
        return INVALID_ARGUMENT;
    };
    match catch_unwind(AssertUnwindSafe(|| {
        let mut values = ShapeVars::new();
        for var in &shape.0.parameters {
            values.insert(var.index().unwrap(), 0.0);
        }
        Box::new(FidgetMesher {
            compiled: shape.0.clone(),
            clipped: None,
            values,
            surface: Default::default(),
        })
    })) {
        Ok(mesher) => {
            unsafe { out.write(Box::into_raw(mesher)) };
            OK
        }
        Err(_) => PANIC,
    }
}

/// Meshes inside explicit model-space bounds. Parameter values are copied into
/// reusable native storage, without rebuilding the compiled expression.
/// # Safety
/// `mesher` must be live and exclusively accessed for this call. `values` must
/// address `count` floats (null permitted for zero). Bounds/out must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_generate(
    mesher: *mut FidgetMesher,
    values: *const f32,
    count: u32,
    bounds: *const FidgetBounds,
    depth: u32,
    out: *mut *mut FidgetMesh,
) -> i32 {
    unsafe {
        fidget_mesher_generate_with_budget(
            mesher,
            values,
            count,
            bounds,
            depth,
            0,
            ptr::null_mut(),
            out,
        )
    }
}

/// Samples at depth 1–11. A nonzero work budget is mandatory above depth 8.
/// # Safety
/// Same pointer contract as `fidget_mesher_generate`. Non-null `stats` must
/// point to independent writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_generate_with_budget(
    mesher: *mut FidgetMesher,
    values: *const f32,
    count: u32,
    bounds: *const FidgetBounds,
    depth: u32,
    max_cells: u32,
    stats: *mut FidgetSamplingStats,
    out: *mut *mut FidgetMesh,
) -> i32 {
    unsafe {
        fidget_mesher_sample(
            mesher,
            values,
            count,
            bounds,
            FidgetSampling {
                depth,
                max_cells,
                planar: 0,
            },
            stats,
            out,
        )
    }
}

/// Samples using fixed depth or adaptive planar leaves.
/// # Safety
/// Same pointer contract as `fidget_mesher_generate_with_budget`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_sample(
    mesher: *mut FidgetMesher,
    values: *const f32,
    count: u32,
    bounds: *const FidgetBounds,
    sampling: FidgetSampling,
    stats: *mut FidgetSamplingStats,
    out: *mut *mut FidgetMesh,
) -> i32 {
    let mut report = FidgetSamplingReport::default();
    let status = unsafe {
        fidget_mesher_sample_v2(
            mesher,
            values,
            count,
            bounds,
            FidgetSamplingV2 {
                sampling,
                surface_error: 0.0,
            },
            &mut report,
            out,
        )
    };
    if !stats.is_null() {
        unsafe { stats.write(report.work) };
    }
    status
}

/// Samples with an optional shape-local target for early curved patches.
/// # Safety
/// As for `fidget_mesher_sample`; non-null `stats` must address a writable
/// sampling report with no overlap with the other arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_sample_v2(
    mesher: *mut FidgetMesher,
    values: *const f32,
    count: u32,
    bounds: *const FidgetBounds,
    options: FidgetSamplingV2,
    stats: *mut FidgetSamplingReport,
    out: *mut *mut FidgetMesh,
) -> i32 {
    unsafe {
        fidget_mesher_sample_v3(
            mesher,
            values,
            count,
            bounds,
            FidgetSamplingV3 {
                sampling: options,
                regular_bounds: 0,
            },
            stats,
            out,
        )
    }
}

/// Optional Halfspace-style clipping and cubic sampling around the given bounds.
/// # Safety
/// The pointer requirements are the same as [`fidget_mesher_sample_v2`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_sample_v3(
    mesher: *mut FidgetMesher,
    values: *const f32,
    count: u32,
    bounds: *const FidgetBounds,
    options: FidgetSamplingV3,
    stats: *mut FidgetSamplingReport,
    out: *mut *mut FidgetMesh,
) -> i32 {
    let FidgetSamplingV3 {
        sampling: options,
        regular_bounds,
    } = options;
    let FidgetSamplingV2 {
        sampling,
        surface_error,
    } = options;
    let FidgetSampling {
        depth,
        max_cells,
        planar,
    } = sampling;
    let mut local_stats = FidgetSamplingReport::default();
    let stats = if stats.is_null() {
        &mut local_stats
    } else {
        // C callers can supply uninitialized output storage.
        unsafe {
            stats.write(FidgetSamplingReport::default());
            &mut *stats
        }
    };
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    unsafe { out.write(ptr::null_mut()) };
    let Some(mesher) = (unsafe { mesher.as_mut() }) else {
        return INVALID_ARGUMENT;
    };
    let Some(bounds) = (unsafe { bounds.as_ref() }) else {
        return INVALID_ARGUMENT;
    };
    if count as usize != mesher.compiled.parameters.len()
        || (count != 0 && values.is_null())
        || !(1..=11).contains(&depth)
        || planar > 1
        || regular_bounds > 1
        || !surface_error.is_finite()
        || surface_error < 0.0
        || ((depth > 8 || planar == 1 || surface_error > 0.0) && max_cells == 0)
    {
        return INVALID_ARGUMENT;
    }
    let values = if count == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(values, count as usize) }
    };
    if values.iter().any(|v| !v.is_finite()) {
        return INVALID_ARGUMENT;
    }
    let mut transform = nalgebra::Matrix4::identity();
    for axis in 0..3 {
        let lo = bounds.min[axis];
        let hi = bounds.max[axis];
        let extent = (hi - lo) * 0.5;
        let center = lo * 0.5 + hi * 0.5;
        if !extent.is_finite() || extent <= 0.0 || !center.is_finite() {
            return INVALID_ARGUMENT;
        }
        transform[(axis, axis)] = extent;
        transform[(axis, 3)] = center;
    }
    let regular = regular_bounds == 1;
    if regular {
        let extent = (0..3)
            .map(|axis| transform[(axis, axis)])
            .fold(0.0f32, f32::max)
            * 1.01;
        if !extent.is_finite()
            || (0..3).any(|axis| {
                let center = transform[(axis, 3)];
                !(center - extent).is_finite() || !(center + extent).is_finite()
            })
        {
            return INVALID_ARGUMENT;
        }
        for axis in 0..3 {
            transform[(axis, axis)] = extent;
        }
    }
    match catch_unwind(AssertUnwindSafe(|| {
        for (var, value) in mesher.compiled.parameters.iter().zip(values) {
            mesher.values.insert(var.index().unwrap(), *value);
        }
        let shape = if regular {
            if mesher
                .clipped
                .as_ref()
                .is_none_or(|(cached, _)| cached != bounds)
            {
                let [lx, ly, lz] = bounds.min;
                let [ux, uy, uz] = bounds.max;
                let clip = Tree::from(fidget_shapes::Box {
                    lower: Vec3::new(lx, ly, lz),
                    upper: Vec3::new(ux, uy, uz),
                });
                let clipped =
                    VmShape::from(mesher.compiled.tree.clone().max(clip));
                mesher.clipped = Some((*bounds, clipped));
            }
            &mesher.clipped.as_ref().unwrap().1
        } else {
            &mesher.compiled.shape
        };
        let bound = shape.bind(&mesher.values).map_err(|_| MESH_FAILED)?;
        let settings = Settings {
            depth: depth as u8,
            world_to_model: transform,
            threads: Some(&ThreadPool::Global),
            ..Default::default()
        };
        let octree = if max_cells == 0 {
            Octree::build(&bound, &settings).ok_or(MESH_FAILED)?
        } else {
            let build = if surface_error > 0.0 {
                Octree::build_with_surface_error(
                    &bound,
                    &settings,
                    max_cells,
                    surface_error,
                )
            } else if planar == 1 {
                Octree::build_adaptive_planes(&bound, &settings, max_cells)
            } else {
                Octree::build_with_budget(&bound, &settings, max_cells)
            };
            match build {
                Ok((tree, work)) => {
                    *stats = work.into();
                    tree
                }
                Err(BuildInterrupted::CellBudget(work)) => {
                    *stats = work.into();
                    return Err(crate::CELL_BUDGET);
                }
                Err(BuildInterrupted::Cancelled(work)) => {
                    *stats = work.into();
                    return Err(MESH_FAILED);
                }
            }
        };
        let mesh = octree.walk_dual();
        u32::try_from(mesh.vertices.len()).map_err(|_| MESH_FAILED)?;
        u32::try_from(mesh.triangles.len().checked_mul(3).ok_or(MESH_FAILED)?)
            .map_err(|_| MESH_FAILED)?;
        Ok(Box::new(FidgetMesh {
            mesh,
            normals: None,
            clipped: regular,
        }))
    })) {
        Ok(Ok(mesh)) => {
            unsafe { out.write(Box::into_raw(mesh)) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// # Safety
/// Non-null `mesher` must be live, idle, and freed exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesher_free(mesher: *mut FidgetMesher) {
    if !mesher.is_null() {
        unsafe { drop(Box::from_raw(mesher)) };
    }
}

/// Prepares expression-derived normals using each face's interior branch trace.
/// Can duplicate render vertices, but does not change positions or triangles.
/// Call before querying mesh counts. Returns MESH_FAILED for undefined gradients.
/// # Safety
/// Both handles must be live and exclusively accessed. `mesh` must come from the
/// most recent generation on `mesher`, whose parameters must not have changed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesh_prepare_surface_normals(
    mesher: *mut FidgetMesher,
    mesh: *mut FidgetMesh,
) -> i32 {
    let Some(mesher) = (unsafe { mesher.as_mut() }) else {
        return INVALID_ARGUMENT;
    };
    let Some(mesh) = (unsafe { mesh.as_mut() }) else {
        return INVALID_ARGUMENT;
    };
    let shape = if mesh.clipped {
        let Some((_, shape)) = &mesher.clipped else {
            return MESH_FAILED;
        };
        shape
    } else {
        &mesher.compiled.shape
    };
    match catch_unwind(AssertUnwindSafe(|| {
        let input = std::mem::take(&mut mesh.mesh);
        mesher.surface.prepare(shape, &mesher.values, input)
    })) {
        Ok(Some((prepared, normals))) => {
            mesh.mesh = prepared;
            mesh.normals = Some(normals);
            OK
        }
        Ok(None) => MESH_FAILED,
        Err(_) => PANIC,
    }
}

/// Writes area-weighted smooth vertex normals to an optional separate stream.
/// # Safety
/// `mesh` must be live; `normals` must address `capacity * 3` writable floats.
/// The destination must not overlap the mesh. Null is permitted for empty output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fidget_mesh_write_normals(
    mesh: *const FidgetMesh,
    normals: *mut f32,
    capacity: u32,
) -> i32 {
    let Some(mesh) = (unsafe { mesh.as_ref() }) else {
        return INVALID_ARGUMENT;
    };
    if (capacity as usize) < mesh.mesh.vertices.len()
        || (!mesh.mesh.vertices.is_empty() && normals.is_null())
    {
        return INVALID_ARGUMENT;
    }
    if mesh.mesh.vertices.is_empty() {
        return OK;
    }
    let out = unsafe {
        std::slice::from_raw_parts_mut(normals, mesh.mesh.vertices.len() * 3)
    };
    if let Some(prepared) = &mesh.normals {
        for (out, normal) in out.as_chunks_mut::<3>().0.iter_mut().zip(prepared)
        {
            out.copy_from_slice(normal.as_slice());
        }
        return OK;
    }
    let mesh = &mesh.mesh;
    out.fill(0.0);
    for tri in &mesh.triangles {
        let n = (mesh.vertices[tri[1]] - mesh.vertices[tri[0]])
            .cross(&(mesh.vertices[tri[2]] - mesh.vertices[tri[0]]));
        for &i in tri.iter() {
            for axis in 0..3 {
                out[i * 3 + axis] += n[axis];
            }
        }
    }
    for n in out.as_chunks_mut::<3>().0 {
        let v = nalgebra::Vector3::new(n[0], n[1], n[2]);
        let normal = v.try_normalize(1.0e-20).unwrap_or(nalgebra::Vector3::y());
        n.copy_from_slice(normal.as_slice());
    }
    OK
}

#[cfg(test)]
mod mercury_tests {
    use super::*;
    use fidget_core::shape::EzShape;

    fn node(opcode: u32, a: u32, b: u32) -> FidgetNode {
        FidgetNode {
            opcode,
            a,
            b,
            c: 0,
            d: 0,
            value: 0.0,
        }
    }

    #[test]
    fn mercury_opcodes_evaluate_in_the_vm() {
        for (op, x, y, expected) in [
            (19, -1.25_f32, 0.0_f32, -2.0_f32),
            (20, 1.0, 0.0, std::f32::consts::FRAC_PI_2),
            (21, -1.0, 0.0, -1.0),
            (22, 0.0, 2.0, 0.0),
            (22, -1.0, 2.0, 2.0),
            (23, 0.0, 2.0, 2.0),
            (23, -1.0, 2.0, -1.0),
            (24, 0.0, 0.0, 1.0),
            (24, -1.0, 0.0, 0.0),
            (25, 0.0, 0.0, 1.0),
            (26, 1.0, 0.0, 0.0),
        ] {
            let shape =
                compile(&[node(1, 0, 0), node(2, 0, 0), node(op, 0, 1)], 0)
                    .unwrap();
            let tape = shape.0.shape.ez_point_tape();
            let (value, _) = VmShape::new_point_eval()
                .eval_with_vars(&tape, x, y, 0.0, &ShapeVars::<f32>::new())
                .unwrap();
            assert!(
                (value - expected).abs() < 1e-6,
                "opcode {op}: {value} != {expected}"
            );
        }
    }

    #[test]
    fn conditional_ignores_nan_in_an_unselected_branch() {
        // x AND ln(y): at x=0, y=-1 the result must be zero, not NaN.
        let shape = compile(
            &[node(1, 0, 0), node(2, 0, 0), node(26, 1, 0), node(22, 0, 2)],
            0,
        )
        .unwrap();
        let tape = shape.0.shape.ez_point_tape();
        let (value, _) = VmShape::new_point_eval()
            .eval_with_vars(
                &tape,
                0.0_f32,
                -1.0_f32,
                0.0_f32,
                &ShapeVars::<f32>::new(),
            )
            .unwrap();
        assert_eq!(value, 0.0);
    }
    #[test]
    fn conditional_zero_preserves_the_selected_surface_gradient() {
        use fidget_core::types::Grad;
        // Select(x < y, x, 7): at (0, 1, 0), value=0 and dx=1.
        let mut seven = node(0, 0, 0);
        seven.value = 7.0;
        let shape = compile(
            &[
                node(1, 0, 0),
                node(2, 0, 0),
                node(0, 0, 0),
                node(21, 1, 0),
                node(16, 3, 2),
                node(22, 4, 0),
                node(24, 4, 0),
                seven,
                node(22, 6, 7),
                node(11, 5, 8),
            ],
            0,
        )
        .unwrap();
        let values = ShapeVars::<f32>::new();
        let tape = shape.0.shape.ez_point_tape();
        let mut point = VmShape::new_point_eval();
        let (_, trace) = point
            .eval_with_vars(&tape, 0.0_f32, 1.0_f32, 0.0_f32, &values)
            .unwrap();
        let branch = shape.0.shape.ez_simplify(trace.unwrap()).unwrap();
        let mut grad = VmShape::new_grad_slice_eval();
        let result = grad
            .eval_with_vars(
                &branch.ez_grad_slice_tape(),
                &[Grad::new(0.0, 1.0, 0.0, 0.0)],
                &[Grad::new(1.0, 0.0, 1.0, 0.0)],
                &[Grad::new(0.0, 0.0, 0.0, 1.0)],
                &values,
            )
            .unwrap()[0];
        assert_eq!(result.v, 0.0);
        assert_eq!(result.dx, 1.0);
        assert_eq!(result.dy, 0.0);
        assert_eq!(result.dz, 0.0);
    }
}
