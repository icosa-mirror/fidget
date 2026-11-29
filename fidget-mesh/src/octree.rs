//! An octree data structure and implementation of Manifold Dual Contouring

use super::{
    Mesh, Settings,
    builder::MeshBuilder,
    cell::{Cell, CellIndex, CellVertex, Leaf},
    codegen::CELL_TO_VERT_TO_EDGES,
    frame::Frame,
    qef::QuadraticErrorSolver,
    types::{Axis, CellMask, Corner, Edge},
};
use crate::{
    adaptive::{GradientWorkspace, Patch},
    cell::CellBounds,
};
use fidget_core::vm::VmFunction;
use fidget_core::{
    eval::Function,
    render::{RenderHandle, RenderHints, ThreadPool},
    shape::{
        BoundShape, Shape, ShapeBulkEval, ShapeBulkEvalError, ShapeTracingEval,
        ShapeTracingEvalError, ShapeVars,
    },
    types::Grad,
};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU32, Ordering},
};

type PatchTest<F> = fn(
    &mut GradientWorkspace,
    &F,
    CellBounds<3>,
    Option<&nalgebra::Matrix4<f32>>,
    &ShapeVars<f32>,
    f32,
) -> Option<Patch>;

/// Sampling work performed by a budgeted octree build.
#[derive(Debug, Default, Copy, Clone)]
pub struct BuildStats {
    /// Cells that received an interval evaluation.
    pub visited: u32,
    /// Cells classified without sampling their corners.
    pub interval_rejections: u32,
    /// Cells sampled at the requested finest depth.
    pub finest_leaves: u32,
    /// Planar surface cells sampled above the finest depth.
    pub planar_leaves: u32,
    /// Curved sheets accepted above the finest depth.
    pub curved_leaves: u32,
    /// Parent merges that passed a surface check over curved descendants.
    pub curved_merges: u32,
}

impl std::ops::AddAssign for BuildStats {
    fn add_assign(&mut self, rhs: Self) {
        self.visited += rhs.visited;
        self.interval_rejections += rhs.interval_rejections;
        self.finest_leaves += rhs.finest_leaves;
        self.planar_leaves += rhs.planar_leaves;
        self.curved_leaves += rhs.curved_leaves;
        self.curved_merges += rhs.curved_merges;
    }
}

/// A build stopped before it had a complete tree.
#[derive(Debug)]
pub enum BuildInterrupted {
    /// The caller signalled cancellation.
    Cancelled(BuildStats),
    /// Visiting the next cell would exceed the work limit.
    CellBudget(BuildStats),
}

/// Octree storing occupancy and vertex positions for Manifold Dual Contouring
#[derive(Debug)]
pub struct Octree {
    pub(crate) root: Cell<3>,
    pub(crate) cells: Vec<[Cell<3>; 8]>,

    /// Cell vertices, given as positions within the cell
    ///
    /// This is indexed by cell leaf index; the exact shape depends heavily on
    /// the number of intersections and vertices within each leaf.
    pub(crate) verts: Vec<CellVertex<3>>,
}

impl Octree {
    /// Builds an octree with the root marked as invalid
    pub(crate) fn new() -> Self {
        Octree {
            root: Cell::Invalid,
            cells: vec![],
            verts: vec![],
        }
    }

    /// Builds an octree to the given depth
    ///
    /// The shape is evaluated on the region specified by `settings.bounds`.
    ///
    /// Returns `None` if processing is cancelled by the
    /// [`CancelToken`](fidget_core::render::CancelToken) in [`Settings`].
    pub fn build<F: Function + RenderHints + Clone>(
        b: &BoundShape<F, f32>,
        settings: &Settings,
    ) -> Option<Self> {
        let mut out = Self::build_inner(b, settings)?;

        out.transform_vertices(settings);
        Some(out)
    }

    /// Builds with the configured thread pool, visiting at most `max_cells` cells.
    /// Uses the depth, transform and cancellation token from `settings`.
    /// Interrupted builds discard partial geometry and return their counters.
    pub fn build_with_budget<F: Function + RenderHints + Clone>(
        b: &BoundShape<F, f32>,
        settings: &Settings,
        max_cells: u32,
    ) -> Result<(Self, BuildStats), BuildInterrupted> {
        Self::build_budgeted_inner(b, settings, max_cells, None, None)
    }

    /// Experimental VM sampler. A region can terminate early
    /// when its simplified tape describes a plane. Other regions use the
    /// same interval pruning and finest-depth search as the fixed-depth path.
    pub fn build_adaptive_planes(
        b: &BoundShape<fidget_core::vm::VmFunction, f32>,
        settings: &Settings,
        max_cells: u32,
    ) -> Result<(Self, BuildStats), BuildInterrupted> {
        Self::build_vm(b, settings, max_cells, None)
    }

    /// Experimental VM sampler with a shape-local curved-patch error target.
    /// Uses the fixed-depth search wherever a single sheet cannot be established.
    /// # Panics
    /// If the tolerance is non-finite or non-positive.
    pub fn build_with_surface_error(
        b: &BoundShape<VmFunction, f32>,
        settings: &Settings,
        max_cells: u32,
        tolerance: f32,
    ) -> Result<(Self, BuildStats), BuildInterrupted> {
        assert!(tolerance.is_finite() && tolerance > 0.0);
        Self::build_vm(b, settings, max_cells, Some(tolerance))
    }

    fn build_vm(
        b: &BoundShape<VmFunction, f32>,
        settings: &Settings,
        max_cells: u32,
        tolerance: Option<f32>,
    ) -> Result<(Self, BuildStats), BuildInterrupted> {
        use fidget_core::compiler::RegOp;
        fn plane(f: &VmFunction) -> bool {
            // A unary affine chain can include one absolute value (e.g.
            // abs(x) - width). With axis-aligned bounds, opposite signs
            // on the two end faces then guarantee one planar crossing.
            let mut folded = false;
            f.data().iter_asm().all(|op| match op {
                RegOp::AbsReg(..) if !folded => {
                    folded = true;
                    true
                }
                RegOp::Input(..)
                | RegOp::Output(..)
                | RegOp::CopyReg(..)
                | RegOp::NegReg(..) => true,
                RegOp::AddRegImm(_, _, k)
                | RegOp::SubImmReg(_, _, k)
                | RegOp::SubRegImm(_, _, k) => k.is_finite(),
                RegOp::MulRegImm(_, _, k) | RegOp::DivRegImm(_, _, k) => {
                    k.is_finite() && k != 0.0
                }
                _ => false,
            })
        }
        let m = &settings.world_to_model;
        let axis_aligned = (0..3)
            .all(|i| (0..3).all(|j| i == j || m[(i, j)] == 0.0))
            && m[(3, 0)] == 0.0
            && m[(3, 1)] == 0.0
            && m[(3, 2)] == 0.0
            && m[(3, 3)] == 1.0;
        Self::build_budgeted_inner(
            b,
            settings,
            max_cells,
            axis_aligned.then_some(plane),
            axis_aligned.then_some((
                tolerance.unwrap_or(0.0),
                GradientWorkspace::classify as PatchTest<VmFunction>,
            )),
        )
    }

    fn build_budgeted_inner<F: Function + RenderHints + Clone>(
        b: &BoundShape<F, f32>,
        settings: &Settings,
        max_cells: u32,
        plane: Option<fn(&F) -> bool>,
        surface: Option<(f32, PatchTest<F>)>,
    ) -> Result<(Self, BuildStats), BuildInterrupted> {
        let mut eval = RenderHandle::new(b.shape().clone());
        let mut builder = OctreeBuilder::new(settings, b.vars(), b.shape());
        builder.max_cells = max_cells;
        builder.plane = plane;
        builder.surface = surface;
        let remaining = AtomicU32::new(max_cells);
        let completed = if let Some(threads) =
            settings.threads.filter(|pool| pool.thread_count() > 1)
        {
            // Up to 64 subtrees for load balancing, without repeatedly copying
            // large subtrees on the way back up a deep octree.
            let split_depth = if threads.thread_count() <= 4 { 1 } else { 2 };
            builder.parallel = Some(ParallelBudget {
                remaining: &remaining,
                split_depth,
            });
            threads.run(|| {
                builder.recurse::<true>(
                    &mut eval,
                    CellIndex::default(),
                    &mut LeafHermiteData::default(),
                )
            })
        } else {
            builder.recurse::<true>(
                &mut eval,
                CellIndex::default(),
                &mut LeafHermiteData::default(),
            )
        };
        if !completed {
            return Err(if builder.cancel.is_cancelled() {
                BuildInterrupted::Cancelled(builder.stats)
            } else {
                BuildInterrupted::CellBudget(builder.stats)
            });
        }
        builder.octree.transform_vertices(settings);
        Ok((builder.octree, builder.stats))
    }

    fn transform_vertices(&mut self, settings: &Settings) {
        if settings.world_to_model != nalgebra::Matrix4::identity() {
            for v in &mut self.verts {
                let p: nalgebra::Point3<f32> = v.pos.into();
                let q = settings.world_to_model.transform_point(&p);
                v.pos = q.coords;
            }
        }
    }

    /// Performs the inner work of evaluation
    ///
    /// # Panics
    /// If `shape` and `vars` are not compatible
    fn build_inner<F: Function + RenderHints + Clone>(
        b: &BoundShape<F, f32>,
        settings: &Settings,
    ) -> Option<Self> {
        let shape = b.shape();
        let vars = b.vars();
        if let Some(threads) = settings.threads {
            Self::build_inner_mt(shape, settings, vars, threads)
        } else {
            let mut eval = RenderHandle::new(shape.clone());
            let mut out = OctreeBuilder::new(settings, vars, shape);
            let mut hermite = LeafHermiteData::default();
            if out.recurse::<false>(
                &mut eval,
                CellIndex::default(),
                &mut hermite,
            ) {
                Some(out.octree)
            } else {
                None
            }
        }
    }

    /// Multithreaded constructor
    fn build_inner_mt<F: Function + RenderHints + Clone>(
        shape: &Shape<F>,
        settings: &Settings,
        vars: &ShapeVars<f32>,
        threads: &ThreadPool,
    ) -> Option<Self> {
        let mut root = Octree::new();
        let mut todo = VecDeque::new();
        todo.push_back(CellIndex::<3>::default());
        let mut fixup = vec![];
        let mut hermites = vec![];

        // We want a number of tasks that's significantly larger than our thread
        // count, so that we can fully saturate all cores even if tasks take
        // different amounts of time.
        let target_count = (8usize.pow(u32::from(settings.depth)))
            .min(threads.thread_count() * 10);
        while todo.len() < target_count {
            let next = todo.pop_front().unwrap();

            // Reserve new cells for the 8x children
            let index = root.cells.len();
            root.cells.push([Cell::Invalid; 8]);
            hermites.push([LeafHermiteData::default(); 8]);
            for i in Corner::<3>::iter() {
                let cell = next.child(index, i);
                todo.push_back(cell);
            }
            fixup.push((next, index));
        }

        use rayon::prelude::*;

        struct Output {
            cell: CellIndex<3>,
            octree: Octree,
            hermite: LeafHermiteData,
        }
        let mut rh = RenderHandle::new(shape.clone());
        let _ = rh.i_tape(&mut vec![]); // pre-populate interval tape
        let out = threads.run(|| {
            todo.par_iter()
                .map_init(
                    || (OctreeBuilder::new(settings, vars, shape), rh.clone()),
                    |(builder, eval), cell| {
                        let mut hermite = LeafHermiteData::default();
                        // Patch our cell so that it builds at index 0
                        let local_cell = CellIndex {
                            index: None,
                            ..*cell
                        };
                        if !builder.recurse::<false>(
                            eval,
                            local_cell,
                            &mut hermite,
                        ) {
                            return None;
                        }
                        let octree = std::mem::replace(
                            &mut builder.octree,
                            Octree::new(),
                        );
                        Some(Output {
                            octree,
                            cell: *cell,
                            hermite,
                        })
                    },
                )
                .collect::<Option<Vec<_>>>()
        })?;

        root.cells
            .reserve(out.iter().map(|o| o.octree.cells.len()).sum());
        root.verts
            .reserve(out.iter().map(|o| o.octree.verts.len()).sum());
        for o in out {
            let (i, j) = o.cell.index.unwrap();
            hermites[i][j as usize] = o.hermite;
            root.append_subtree(o.cell, o.octree);
        }

        // Walk back up the tree, merging cells as we go
        for (cell, index) in fixup.into_iter().rev() {
            let h = hermites[index];
            root[cell] = root.check_done(
                cell,
                index,
                h,
                cell.index
                    .map(|(i, j)| &mut hermites[i][j as usize])
                    .unwrap_or(&mut LeafHermiteData::default()),
            );
        }
        Some(root)
    }

    fn append_subtree(&mut self, cell: CellIndex<3>, subtree: Self) {
        let cell_offset = self.cells.len();
        let vert_offset = self.verts.len();
        let remap = |c| match c {
            Cell::Leaf(Leaf { mask, index }) => Cell::Leaf(Leaf {
                mask,
                index: index + vert_offset,
            }),
            Cell::Branch { index } => Cell::Branch {
                index: index + cell_offset,
            },
            Cell::Full | Cell::Empty => c,
            Cell::Invalid => panic!("cannot append an incomplete subtree"),
        };
        self.cells
            .extend(subtree.cells.into_iter().map(|cs| cs.map(remap)));
        self.verts.extend(subtree.verts);
        self[cell] = remap(subtree.root);
    }

    /// Recursively walks the dual of the octree, building a mesh
    pub fn walk_dual(&self) -> Mesh {
        let mut mesh = MeshBuilder::default();

        mesh.cell(self, CellIndex::default());
        mesh.take()
    }

    pub(crate) fn is_leaf(&self, cell: CellIndex<3>) -> bool {
        match self[cell] {
            Cell::Leaf(..) | Cell::Full | Cell::Empty => true,
            Cell::Branch { .. } => false,
            Cell::Invalid => panic!(),
        }
    }

    /// Looks up the given child of a cell.
    ///
    /// If the cell is a leaf node, returns that cell instead.
    ///
    /// # Panics
    /// If the cell is [`Invalid`](Cell::Invalid)
    pub(crate) fn child<C: Into<Corner<3>>>(
        &self,
        cell: CellIndex<3>,
        child: C,
    ) -> CellIndex<3> {
        let child = child.into();

        match self[cell] {
            Cell::Leaf { .. } | Cell::Full | Cell::Empty => cell,
            Cell::Branch { index } => cell.child(index, child),
            Cell::Invalid => panic!(),
        }
    }

    /// Checks the set of 8 children starting at the given index for completion
    ///
    /// If all are empty or full, then pro-actively collapses the cells (freeing
    /// them if they're at the tail end of the array).
    fn check_done(
        &mut self,
        cell: CellIndex<3>,
        index: usize,
        hermite_data: [LeafHermiteData; 8],
        hermite: &mut LeafHermiteData, // output
    ) -> Cell<3> {
        // Check out the children
        let mut full_count = 0;
        let mut empty_count = 0;
        for child in &self.cells[index] {
            match child {
                Cell::Invalid => {
                    panic!("found invalid cell during meshing")
                }
                Cell::Full => {
                    full_count += 1;
                }
                Cell::Empty => {
                    empty_count += 1;
                }
                Cell::Branch { .. } => return Cell::Branch { index },
                Cell::Leaf(Leaf { .. }) => (),
            }
        }

        // If all of the branches are empty or full, then we're going to
        // record an Empty or Full cell in the parent and don't need the
        // 8x children.  Drop them by resizing the array
        let out = if full_count == 8 {
            Cell::Full
        } else if empty_count == 8 {
            Cell::Empty
        } else if let Some(leaf) =
            self.try_collapse(cell, index, hermite_data, hermite)
        {
            Cell::Leaf(leaf)
        } else {
            Cell::Branch { index }
        };

        // If we can collapse the cell, then we'll be recording an Empty / Full
        // / Leaf cell in the parent and don't need the 8x children.
        //
        // We can drop them if they happen to be at the tail end of the
        // octree; otherwise, we'll satisfy ourselves with setting them to
        // invalid.  We will always be at the tail end of the octree during
        // single-threaded evaluation, it's only during merging octrees from
        // multiple threads that we'd have cells midway through the array.
        if !matches!(out, Cell::Branch { .. }) {
            self.release_children(index);
        }
        out
    }

    fn release_children(&mut self, index: usize) {
        if index == self.cells.len() - 1 {
            self.cells.pop();
        } else {
            self.cells[index] = [Cell::Invalid; 8];
        }
    }

    /// Try to collapse the given cell
    ///
    /// Writes to `self.verts` and returns the leaf if successful; otherwise
    /// returns `None`.
    fn try_collapse(
        &mut self,
        cell: CellIndex<3>,
        index: usize,
        hermite_data: [LeafHermiteData; 8],
        hermite: &mut LeafHermiteData, // output
    ) -> Option<Leaf<3>> {
        let mask = self.collapsible(index)?;
        *hermite = LeafHermiteData::merge(hermite_data)?;

        // Empty / full cells should never be produced here.  The
        // only way to get an empty / full cell is for all eight
        // corners to be empty / full; if that was the case, then
        // either:
        //
        // - The interior vertices match, in which case this should
        //   have been collapsed into a single empty / full cell
        // - The interior vertices *do not* match, in which case the
        //   cell should not be marked as collapsible.
        let (pos, new_err) = hermite.solve();
        if new_err >= hermite.qef_err * 2.0 || !cell.bounds.contains(pos) {
            return None;
        }
        // Record the newly-collapsed leaf
        hermite.qef_err = new_err;

        let index = self.verts.len();
        self.verts.push(pos);

        // Install cell intersections, of which there must only
        // be one (since we only collapse manifold cells)
        let edges = &CELL_TO_VERT_TO_EDGES[mask.index()];
        debug_assert_eq!(edges.len(), 1);
        for e in edges[0] {
            let i = hermite.intersections[e.to_undirected().index()];
            self.verts.push(CellVertex { pos: i.pos.xyz() });
        }

        Some(Leaf { mask, index })
    }

    /// Checks whether the set of 8 cells beginning at `root` can be collapsed.
    ///
    /// Only topology is checked, based on the three predicates from "Dual
    /// Contouring of Hermite Data" (Ju et al, 2002), §4.1
    pub(crate) fn collapsible(&self, root: usize) -> Option<CellMask<3>> {
        // Copy cells to a local variable for simplicity
        let cells = self.cells[root];

        let mut mask = 0;
        for (i, &c) in cells.iter().enumerate() {
            let b = match c {
                Cell::Leaf(Leaf { mask, .. }) => {
                    if CELL_TO_VERT_TO_EDGES[mask.index()].len() > 1 {
                        return None;
                    }
                    (mask.index() & (1 << i) != 0) as u8
                }
                Cell::Empty => 0,
                Cell::Full => 1,
                Cell::Branch { .. } => return None,
                Cell::Invalid => panic!(),
            };
            mask |= b << i;
        }

        use super::frame::{XYZ, YZX, ZXY};
        for (t, u, v) in [XYZ::frame(), YZX::frame(), ZXY::frame()] {
            //  - The sign in the middle of a coarse edge must agree with the
            //    sign of at least one of the edge’s two endpoints.
            for i in 0..4 {
                let a = (u * ((i & 1) != 0)) | (v * ((i & 2) != 0));
                let b = a | t;
                let center = cells[a.index()].corner(b);

                if [a, b]
                    .iter()
                    .all(|v| ((mask & (1 << v.index())) != 0) != center)
                {
                    return None;
                }
            }

            //  - The sign in the middle of a coarse face must agree with the
            //    sign of at least one of the face’s four corners.
            for i in 0..2 {
                let a: Corner<3> = (t * (i & 1 == 0)).into();
                let b = a | u;
                let c = a | v;
                let d = a | u | v;

                let center = cells[a.index()].corner(d);

                if [a, b, c, d]
                    .iter()
                    .all(|v| ((mask & (1 << v.index())) != 0) != center)
                {
                    return None;
                }
            }
            //  - The sign in the middle of a coarse cube must agree with the
            //    sign of at least one of the cube’s eight corners.
            for _i in 0..1 {
                // Doing this in the t,u,v loop isn't strictly necessary, but it
                // preserves the structure nicely.
                let center = cells[0].corner(t | u | v);
                if (0..8).all(|v| ((mask & (1 << v)) != 0) != center) {
                    return None;
                }
            }
        }

        // The outer cell must not be empty or full at this point; if it was
        // empty or full and the other conditions had been met, then it should
        // have been collapsed already.
        debug_assert_ne!(mask, 255);
        debug_assert_ne!(mask, 0);

        // TODO: this check may not be necessary, because we're doing *manifold*
        // dual contouring; the collapsed cell can have multiple vertices.
        if CELL_TO_VERT_TO_EDGES[mask as usize].len() == 1 {
            Some(CellMask::new(mask))
        } else {
            None
        }
    }
}

impl std::ops::Index<CellIndex<3>> for Octree {
    type Output = Cell<3>;

    fn index(&self, i: CellIndex<3>) -> &Self::Output {
        match i.index {
            None => &self.root,
            Some((i, j)) => &self.cells[i][j as usize],
        }
    }
}

impl std::ops::IndexMut<CellIndex<3>> for Octree {
    fn index_mut(&mut self, i: CellIndex<3>) -> &mut Self::Output {
        match i.index {
            None => &mut self.root,
            Some((i, j)) => &mut self.cells[i][j as usize],
        }
    }
}

#[derive(Clone, Copy)]
struct ParallelBudget<'a> {
    remaining: &'a AtomicU32,
    split_depth: usize,
}

/// Data structure for an under-construction octree
pub(crate) struct OctreeBuilder<'a, F: Function + RenderHints> {
    /// In-construction octree
    pub(crate) octree: Octree,

    // Values stolen from settings
    settings: &'a Settings<'a>,
    cancel: fidget_core::render::CancelToken,
    world_to_model: Option<&'a nalgebra::Matrix4<f32>>,
    max_depth: u8,
    max_cells: u32,
    parallel: Option<ParallelBudget<'a>>,
    stats: BuildStats,
    plane: Option<fn(&F) -> bool>,
    surface: Option<(f32, PatchTest<F>)>,
    gradients: GradientWorkspace,
    vars: &'a ShapeVars<f32>,
    root_shape: &'a Shape<F>,
    root_eval: Option<RenderHandle<F>>,

    eval_float_slice: ShapeBulkEval<F::FloatSliceEval>,
    eval_interval: ShapeTracingEval<F::IntervalEval>,
    eval_grad_slice: ShapeBulkEval<F::GradSliceEval>,

    tape_storage: Vec<F::TapeStorage>,
    shape_storage: Vec<F::Storage>,
    workspace: F::Workspace,
}

impl<'a, F: Function + RenderHints> OctreeBuilder<'a, F> {
    /// Builds a new octree builder, which allocates data for 8 root cells
    pub(crate) fn new(
        settings: &'a Settings<'a>,
        vars: &'a ShapeVars<f32>,
        root_shape: &'a Shape<F>,
    ) -> Self {
        let world_to_model =
            if settings.world_to_model == nalgebra::Matrix4::identity() {
                None
            } else {
                Some(&settings.world_to_model)
            };
        Self {
            octree: Octree::new(),

            settings,
            cancel: settings.cancel.clone(),
            max_depth: settings.depth,
            max_cells: 0,
            parallel: None,
            stats: BuildStats::default(),
            plane: None,
            surface: None,
            gradients: GradientWorkspace::default(),
            world_to_model,
            vars,
            root_shape,
            root_eval: None,

            eval_float_slice: Shape::<F>::new_float_slice_eval(),
            eval_grad_slice: Shape::<F>::new_grad_slice_eval(),
            eval_interval: Shape::<F>::new_interval_eval(),
            tape_storage: vec![],
            shape_storage: vec![],
            workspace: Default::default(),
        }
    }

    /// Recurse down the octree, building the given cell
    ///
    /// Writes to `self.o.cells[cell]`, which must be reserved
    ///
    /// If a leaf is written, then `hermite` is populated
    ///
    /// Returns `true` if recursion completed normally, or `false` if it was
    /// cancelled.
    #[must_use]
    fn recurse<const BUDGETED: bool>(
        &mut self,
        eval: &mut RenderHandle<F>,
        cell: CellIndex<3>,
        hermite: &mut LeafHermiteData,
    ) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        if BUDGETED {
            let has_budget = if let Some(parallel) = self.parallel {
                parallel
                    .remaining
                    .try_update(
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                        |remaining| remaining.checked_sub(1),
                    )
                    .is_ok()
            } else {
                self.stats.visited < self.max_cells
            };
            if !has_budget {
                return false;
            }
            self.stats.visited += 1;
        }
        let (i, r) = match self.eval_interval.eval_raw(
            eval.i_tape(&mut self.tape_storage),
            cell.bounds[crate::types::X],
            cell.bounds[crate::types::Y],
            cell.bounds[crate::types::Z],
            self.world_to_model,
            self.vars,
        ) {
            Ok(v) => v,
            Err(ShapeTracingEvalError::MissingVar(..)) => unreachable!(),
        };
        if BUDGETED && (i.upper() < 0.0 || i.lower() > 0.0) {
            self.stats.interval_rejections += 1;
        }
        self.octree[cell] = if i.upper() < 0.0 {
            Cell::Full
        } else if i.lower() > 0.0 {
            Cell::Empty
        } else {
            let sub_tape = if F::simplify_tree_during_meshing(cell.depth) {
                if let Some(trace) = r.as_ref() {
                    eval.simplify(
                        trace,
                        &mut self.workspace,
                        &mut self.shape_storage,
                        &mut self.tape_storage,
                    )
                } else {
                    eval
                }
            } else {
                eval
            };
            // Bound the scale difference to preserve the accuracy of the
            // leaf's quantized edge intersections. Only a single in-cell
            // vertex may meet finer neighbors in the dual traversal.
            let patch = if BUDGETED
                && cell.depth >= 2
                && cell.depth < usize::from(self.max_depth)
                && cell.depth + 4 >= usize::from(self.max_depth)
                && i.lower().is_finite()
                && i.upper().is_finite()
            {
                self.patch(sub_tape.function(), cell)
            } else {
                None
            };
            if let Some(patch) = &patch {
                let start = self.octree.verts.len();
                let mut candidate = LeafHermiteData::default();
                if let Cell::Leaf(leaf) =
                    self.leaf(sub_tape, cell, &mut candidate)
                    // These six masks are the two end faces of each axis.
                    && matches!(leaf.mask.index(), 0x0f | 0xf0 | 0x33 | 0xcc | 0x55 | 0xaa)
                    && cell.bounds.contains(self.octree.verts[leaf.index])
                    && self.check_patch(patch, cell, leaf, sub_tape)
                {
                    self.octree[cell] = Cell::Leaf(leaf);
                    *hermite = candidate;
                    match patch {
                        Patch::Plane => self.stats.planar_leaves += 1,
                        Patch::Sheet { .. } => self.stats.curved_leaves += 1,
                    }
                    return true;
                }
                self.octree.verts.truncate(start);
            }
            if cell.depth == self.max_depth as usize {
                if BUDGETED {
                    self.stats.finest_leaves += 1;
                }
                self.leaf(sub_tape, cell, hermite)
            } else {
                // Reserve new cells for the 8x children
                let index = self.octree.cells.len();
                self.octree.cells.push([Cell::Invalid; 8]);
                let mut hermite_child = [LeafHermiteData::default(); 8];
                let curved_before = self.stats.curved_leaves;
                if BUDGETED
                    && let Some(parallel) = self.parallel
                    && cell.depth < parallel.split_depth
                {
                    if !self.recurse_parallel(
                        sub_tape,
                        cell,
                        index,
                        &mut hermite_child,
                        parallel,
                    ) {
                        return false;
                    }
                } else {
                    for i in Corner::<3>::iter() {
                        let cell = cell.child(index, i);
                        if !self.recurse::<BUDGETED>(
                            sub_tape,
                            cell,
                            &mut hermite_child[i.index()],
                        ) {
                            return false;
                        }
                    }
                }

                // Figure out whether the children can be collapsed
                if BUDGETED && self.stats.curved_leaves != curved_before {
                    self.merge_curved_children(
                        sub_tape,
                        cell,
                        index,
                        hermite_child,
                        hermite,
                        patch,
                    )
                } else {
                    self.octree.check_done(cell, index, hermite_child, hermite)
                }
            }
        };
        true
    }

    fn recurse_parallel(
        &mut self,
        eval: &RenderHandle<F>,
        parent: CellIndex<3>,
        index: usize,
        hermites: &mut [LeafHermiteData; 8],
        parallel: ParallelBudget<'a>,
    ) -> bool {
        use rayon::prelude::*;
        let settings = self.settings;
        let vars = self.vars;
        let root_shape = self.root_shape;
        let plane = self.plane;
        let surface = self.surface;
        let children: Vec<_> = (0..8)
            .into_par_iter()
            .map(|corner| {
                let cell = parent.child(index, Corner::new(corner));
                let mut builder = Self::new(settings, vars, root_shape);
                builder.parallel = Some(parallel);
                builder.plane = plane;
                builder.surface = surface;
                let mut hermite = LeafHermiteData::default();
                let local = CellIndex {
                    index: None,
                    ..cell
                };
                let completed = builder.recurse::<true>(
                    &mut eval.clone(),
                    local,
                    &mut hermite,
                );
                (cell, hermite, builder.octree, builder.stats, completed)
            })
            .collect();

        // Count all completed work, including cells visited by jobs that ran
        // before another subtree exhausted the shared budget.
        for (_, _, _, stats, _) in &children {
            self.stats += *stats;
        }
        if children.iter().any(|(_, _, _, _, complete)| !complete) {
            return false;
        }
        for (i, (cell, hermite, subtree, _, _)) in
            children.into_iter().enumerate()
        {
            hermites[i] = hermite;
            self.octree.append_subtree(cell, subtree);
        }
        true
    }

    fn merge_curved_children(
        &mut self,
        eval: &mut RenderHandle<F>,
        cell: CellIndex<3>,
        index: usize,
        children: [LeafHermiteData; 8],
        hermite: &mut LeafHermiteData,
        patch: Option<Patch>,
    ) -> Cell<3> {
        let branch = Cell::Branch { index };
        let Some(Patch::Sheet {
            axis,
            max_field_residual,
        }) = patch
        else {
            return branch;
        };
        // Reuse the topology, relative QEF error and vertex bounds checks.
        // The children establish connectivity even for a side-exiting sheet.
        let Some(leaf) =
            self.octree.try_collapse(cell, index, children, hermite)
        else {
            return branch;
        };
        if !self.check_sheet_vertices(
            eval,
            leaf,
            max_field_residual,
            Some((cell, axis)),
        ) {
            self.octree.verts.truncate(leaf.index);
            return branch;
        }
        self.stats.curved_merges += 1;
        self.octree.release_children(index);
        Cell::Leaf(leaf)
    }

    fn patch(&mut self, function: &F, cell: CellIndex<3>) -> Option<Patch> {
        if self.plane.is_some_and(|test| test(function)) {
            return Some(Patch::Plane);
        }
        let (tolerance, test) = self.surface?;
        test(
            &mut self.gradients,
            function,
            cell.bounds,
            self.world_to_model,
            self.vars,
            tolerance,
        )
    }

    fn check_patch(
        &mut self,
        patch: &Patch,
        cell: CellIndex<3>,
        leaf: Leaf<3>,
        eval: &mut RenderHandle<F>,
    ) -> bool {
        let Patch::Sheet {
            axis,
            max_field_residual,
        } = *patch
        else {
            return true;
        };
        // The entire end faces must bracket zero. Combined with the strict
        // derivative sign, this gives one crossing on every axial line.
        let mut limits = [false; 2];
        for (side, sign) in limits.iter_mut().enumerate() {
            let mut b = cell.bounds.bounds;
            b[axis] = if side == 0 {
                b[axis].lower()
            } else {
                b[axis].upper()
            }
            .into();
            let Ok((i, _)) = self.eval_interval.eval_raw(
                eval.i_tape(&mut self.tape_storage),
                b[0],
                b[1],
                b[2],
                self.world_to_model,
                self.vars,
            ) else {
                return false;
            };
            if i.lower() > 0.0 {
                *sign = true;
            } else if i.upper() >= 0.0 || i.has_nan() {
                return false;
            }
        }
        if limits[0] == limits[1] {
            return false;
        }
        self.check_sheet_vertices(eval, leaf, max_field_residual, None)
    }

    fn check_sheet_vertices(
        &mut self,
        eval: &mut RenderHandle<F>,
        leaf: Leaf<3>,
        max_field_residual: f32,
        bracket: Option<(CellIndex<3>, usize)>,
    ) -> bool {
        // One newly appended dual vertex, up to 12 edge crossings and two
        // optional samples to bracket the merged vertex's closest axial root.
        let verts = &self.octree.verts[leaf.index..];
        let mut coords = [[0.0; 15]; 3];
        let n = verts.len();
        for (axis, values) in coords.iter_mut().enumerate() {
            for (slot, v) in values.iter_mut().zip(verts) {
                *slot = v.pos[axis];
            }
        }
        let count = if let Some((cell, axis)) = bracket {
            // The full end faces need not straddle zero after subdivision.
            // Check for a crossing inside the parent and within one quarter
            // of the shape-local tolerance along the certified monotone axis.
            let (tolerance, _) = self.surface.unwrap();
            let scale =
                self.world_to_model.map_or(1.0, |m| m[(axis, axis)].abs());
            if scale == 0.0 {
                return false;
            }
            let step = (tolerance * 0.25) / scale;
            for values in &mut coords {
                values[n] = values[0];
                values[n + 1] = values[0];
            }
            let bounds = cell.bounds.bounds[axis];
            let v = &mut coords[axis];
            v[n] = (v[0] - step).max(bounds.lower());
            v[n + 1] = (v[0] + step).min(bounds.upper());
            n + 2
        } else {
            n
        };
        self.eval_float_slice
            .eval_raw(
                eval.f_tape(&mut self.tape_storage),
                &coords[0][..count],
                &coords[1][..count],
                &coords[2][..count],
                self.world_to_model,
                ShapeBulkEval::<F::FloatSliceEval>::var_value(self.vars),
            )
            .is_ok_and(|values| {
                values[..n].iter().all(|v| v.abs() <= max_field_residual)
                    && match &values[n..] {
                        [] => true,
                        [a, b] => {
                            (*a <= 0.0 && *b >= 0.0) || (*b <= 0.0 && *a >= 0.0)
                        }
                        _ => unreachable!(),
                    }
            })
    }

    /// Evaluates the given leaf
    ///
    /// Writes the leaf vertex to `self.o.verts`, hermite data to
    /// `self.hermite`, and the leaf data to `self.leafs`.  Does **not** write
    /// anything to `self.o.cells`; the cell is returned instead.
    fn leaf(
        &mut self,
        eval: &mut RenderHandle<F>,
        cell: CellIndex<3>,
        hermite_cell: &mut LeafHermiteData,
    ) -> Cell<3> {
        let mut xs = [0.0; 8];
        let mut ys = [0.0; 8];
        let mut zs = [0.0; 8];
        for i in Corner::<3>::iter() {
            let [x, y, z] = cell.corner(i);
            xs[i.index()] = x;
            ys[i.index()] = y;
            zs[i.index()] = z;
        }

        let out = match self.eval_float_slice.eval_raw(
            eval.f_tape(&mut self.tape_storage),
            &xs,
            &ys,
            &zs,
            self.world_to_model,
            ShapeBulkEval::<F::FloatSliceEval>::var_value(self.vars),
        ) {
            Ok(v) => v,
            Err(
                ShapeBulkEvalError::MissingVar(..)
                | ShapeBulkEvalError::MismatchedVarSlices { .. },
            ) => unreachable!(),
        };
        debug_assert_eq!(out.len(), 8);

        // Build a mask of active corners, which determines cell
        // topology / vertex count / active edges / etc.
        let mask = out
            .iter()
            .enumerate()
            .filter(|(_i, v)| **v < 0.0)
            .fold(0, |acc, (i, _v)| acc | (1 << i));

        // Early exit if the cell is completely empty or full
        if mask == 0 {
            return Cell::Empty;
        } else if mask == 255 {
            return Cell::Full;
        }

        let mask = CellMask::new(mask);

        // Start and endpoints in 3D space for intersection searches
        let mut start = [nalgebra::Vector3::zeros(); 12];
        let mut end = [nalgebra::Vector3::zeros(); 12];
        let mut outward = [(0, 0.0); 12];
        let mut edge_count = 0;

        // Convert from the corner mask to start and end-points in 3D space,
        // relative to the cell bounds (i.e. as a `Matrix3<u16>`).
        for vs in CELL_TO_VERT_TO_EDGES[mask.index()].iter() {
            for e in *vs {
                // Find the axis that's being used by this edge
                let axis = e.start().index() ^ e.end().index();
                debug_assert_eq!(axis.count_ones(), 1);
                debug_assert!(axis < 8);

                // Pick a position closer to the filled side
                let (a, b) = if e.end().index() & axis != 0 {
                    (0, u16::MAX)
                } else {
                    (u16::MAX, 0)
                };

                // Convert the intersection to a 3D position
                let mut v = nalgebra::Vector3::zeros();
                let i = (axis.trailing_zeros() + 1) % 3;
                let j = (axis.trailing_zeros() + 2) % 3;
                v[i as usize] = if e.start() & Axis::new(1 << i) {
                    u16::MAX
                } else {
                    0
                };
                v[j as usize] = if e.start() & Axis::new(1 << j) {
                    u16::MAX
                } else {
                    0
                };

                let axis_index = axis.trailing_zeros() as usize;
                outward[edge_count] =
                    (axis_index, if a < b { 1.0 } else { -1.0 });
                v[axis_index] = a;
                start[edge_count] = v;
                v[axis_index] = b;
                end[edge_count] = v;
                edge_count += 1;
            }
        }
        // Slice off the unused sections of the arrays
        let start = &mut start[..edge_count]; // always inside
        let end = &mut end[..edge_count]; // always outside

        // Scratch arrays for edge search
        const EDGE_SEARCH_SIZE: usize = 16;
        const EDGE_SEARCH_DEPTH: usize = 4;
        let xs =
            &mut [0.0; 12 * EDGE_SEARCH_SIZE][..edge_count * EDGE_SEARCH_SIZE];
        let ys =
            &mut [0.0; 12 * EDGE_SEARCH_SIZE][..edge_count * EDGE_SEARCH_SIZE];
        let zs =
            &mut [0.0; 12 * EDGE_SEARCH_SIZE][..edge_count * EDGE_SEARCH_SIZE];

        // This part looks hairy, but it's just doing an N-ary search along each
        // edge to find the intersection point.
        for _ in 0..EDGE_SEARCH_DEPTH {
            // Populate edge search arrays
            let mut i = 0;
            for (start, end) in start.iter().zip(end.iter()) {
                for j in 0..EDGE_SEARCH_SIZE {
                    let pos = ((start.map(|i| i as u32)
                        * (EDGE_SEARCH_SIZE - j - 1) as u32)
                        + (end.map(|i| i as u32) * j as u32))
                        / ((EDGE_SEARCH_SIZE - 1) as u32);
                    debug_assert!(pos.max() <= u16::MAX.into());

                    let pos = cell.pos(pos.map(|p| p as u16));
                    xs[i] = pos.x;
                    ys[i] = pos.y;
                    zs[i] = pos.z;
                    i += 1;
                }
            }
            debug_assert_eq!(i, EDGE_SEARCH_SIZE * edge_count);

            // Do the actual evaluation
            let out = match self.eval_float_slice.eval_raw(
                eval.f_tape(&mut self.tape_storage),
                xs,
                ys,
                zs,
                self.world_to_model,
                ShapeBulkEval::<F::FloatSliceEval>::var_value(self.vars),
            ) {
                Ok(v) => v,
                Err(
                    ShapeBulkEvalError::MissingVar(..)
                    | ShapeBulkEvalError::MismatchedVarSlices { .. },
                ) => unreachable!(),
            };

            // Update start and end positions based on evaluation
            for ((start, end), search) in start
                .iter_mut()
                .zip(end.iter_mut())
                .zip(out.chunks(EDGE_SEARCH_SIZE))
            {
                // The search must be inside-to-outside
                debug_assert!(search[0] < 0.0);
                debug_assert!(search[EDGE_SEARCH_SIZE - 1] >= 0.0);
                let frac = search
                    .iter()
                    .enumerate()
                    .find(|(_i, v)| **v >= 0.0)
                    .unwrap()
                    .0;
                debug_assert!(frac > 0);
                debug_assert!(frac < EDGE_SEARCH_SIZE);

                let f = |frac| {
                    ((start.map(|i| i as u32)
                        * (EDGE_SEARCH_SIZE - frac - 1) as u32)
                        + (end.map(|i| i as u32) * frac as u32))
                        / ((EDGE_SEARCH_SIZE - 1) as u32)
                };

                let a = f(frac - 1);
                let b = f(frac);

                debug_assert!(a.max() <= u16::MAX.into());
                debug_assert!(b.max() <= u16::MAX.into());
                *start = a.map(|v| v as u16);
                *end = b.map(|v| v as u16);
            }
        }

        // Populate intersections to the average of start and end
        let intersections: arrayvec::ArrayVec<nalgebra::Vector3<u16>, 12> =
            start
                .iter()
                .zip(end.iter())
                .map(|(a, b)| {
                    ((a.map(|v| v as u32) + b.map(|v| v as u32)) / 2)
                        .map(|v| v as u16)
                })
                .collect();

        let xs = &mut [Grad::from(0.0); 12 * EDGE_SEARCH_SIZE]
            [..intersections.len()];
        let ys = &mut [Grad::from(0.0); 12 * EDGE_SEARCH_SIZE]
            [..intersections.len()];
        let zs = &mut [Grad::from(0.0); 12 * EDGE_SEARCH_SIZE]
            [..intersections.len()];

        for (i, xyz) in intersections.iter().enumerate() {
            let pos = cell.pos(*xyz);
            xs[i] = Grad::new(pos.x, 1.0, 0.0, 0.0);
            ys[i] = Grad::new(pos.y, 0.0, 1.0, 0.0);
            zs[i] = Grad::new(pos.z, 0.0, 0.0, 1.0);
        }

        let grads = self
            .eval_grad_slice
            .eval_raw(
                eval.g_tape(&mut self.tape_storage),
                xs,
                ys,
                zs,
                self.world_to_model,
                ShapeBulkEval::<F::GradSliceEval>::var_value(self.vars),
            )
            .expect("valid gradient samples");
        let mut grads: arrayvec::ArrayVec<Grad, 12> =
            grads.iter().copied().collect();
        self.recover_gradients(cell, &intersections, &outward, &mut grads);

        let mut verts: arrayvec::ArrayVec<_, 4> = arrayvec::ArrayVec::new();
        let mut i = 0;
        for vs in CELL_TO_VERT_TO_EDGES[mask.index()].iter() {
            let mut qef = QuadraticErrorSolver::new();
            let mut valid = 0;
            let first = i;
            for e in vs.iter() {
                let pos = nalgebra::Vector3::new(xs[i].v, ys[i].v, zs[i].v);
                let sample = grads[i];
                i += 1;
                if !Self::usable_gradient(sample) {
                    continue;
                }
                let grad: nalgebra::Vector4<f32> = sample.into();
                qef.add_intersection(pos, grad);
                valid += 1;

                // Record this intersection in the Hermite data for the leaf
                let edge_index = e.to_undirected().index();
                hermite_cell.intersections[edge_index] = LeafIntersection {
                    pos: nalgebra::Vector4::new(pos.x, pos.y, pos.z, 1.0),
                    grad,
                };
            }

            let (pos, err) = if valid == 0 {
                // Every crossing has a singular derivative. Keep the vertex
                // in the cell even though there are no planes to fit.
                let center: nalgebra::Vector3<f32> = (first..i)
                    .map(|j| nalgebra::Vector3::new(xs[j].v, ys[j].v, zs[j].v))
                    .sum();
                (
                    CellVertex {
                        pos: center / vs.len() as f32,
                    },
                    QEF_ERR_INVALID,
                )
            } else {
                qef.solve()
            };
            verts.push(pos);
            // Incomplete Hermite data must not be used to collapse this leaf.
            hermite_cell.qef_err = if valid == vs.len() {
                err
            } else {
                QEF_ERR_INVALID
            };
        }

        let index = self.octree.verts.len();
        self.octree.verts.extend(verts);
        self.octree.verts.extend(
            intersections
                .into_iter()
                .map(|pos| CellVertex { pos: cell.pos(pos) }),
        );

        Cell::Leaf(Leaf { mask, index })
    }

    fn usable_gradient(g: Grad) -> bool {
        let norm_squared = g.dx * g.dx + g.dy * g.dy + g.dz * g.dz;
        g.v.is_finite() && norm_squared.is_finite() && norm_squared > 0.0
    }

    fn recover_gradients(
        &mut self,
        cell: CellIndex<3>,
        intersections: &[nalgebra::Vector3<u16>],
        outward: &[(usize, f32)],
        grads: &mut [Grad],
    ) {
        if grads.iter().copied().all(Self::usable_gradient) {
            return;
        }
        // A quantized bracket endpoint can still land exactly on the zero
        // set. Probe small cell-relative distances away from the crossing,
        // first outside, then inside. Use the unsimplified field because a
        // probe can step outside the cell that supplied the original tape.
        let root = self
            .root_eval
            .get_or_insert_with(|| RenderHandle::new(self.root_shape.clone()));
        let tape = root.g_tape(&mut self.tape_storage);
        for step in [
            1.0 / 1024.0,
            1.0 / 256.0,
            1.0 / 64.0,
            -1.0 / 1024.0,
            -1.0 / 256.0,
            -1.0 / 64.0,
        ] {
            let mut missing = arrayvec::ArrayVec::<usize, 12>::new();
            let mut xs = [Grad::from(0.0); 12];
            let mut ys = xs;
            let mut zs = xs;
            for (i, &grad) in grads.iter().enumerate() {
                if Self::usable_gradient(grad) {
                    continue;
                }
                let (axis, sign) = outward[i];
                let span = cell.bounds.bounds[axis];
                let mut p = cell.pos(intersections[i]);
                p[axis] += step * sign * (span.upper() - span.lower());
                let j = missing.len();
                missing.push(i);
                xs[j] = Grad::new(p.x, 1.0, 0.0, 0.0);
                ys[j] = Grad::new(p.y, 0.0, 1.0, 0.0);
                zs[j] = Grad::new(p.z, 0.0, 0.0, 1.0);
            }
            let n = missing.len();
            if n == 0 {
                break;
            }
            let probes = self
                .eval_grad_slice
                .eval_raw(
                    tape,
                    &xs[..n],
                    &ys[..n],
                    &zs[..n],
                    self.world_to_model,
                    ShapeBulkEval::<F::GradSliceEval>::var_value(self.vars),
                )
                .expect("valid gradient probes");
            for (i, &g) in missing.into_iter().zip(probes) {
                if Self::usable_gradient(g)
                    && g.v != 0.0
                    && g.v.is_sign_positive() == step.is_sign_positive()
                {
                    // The normal comes from the probe, but the Hermite sample
                    // still represents the original zero crossing.
                    grads[i] = Grad { v: 0.0, ..g };
                }
            }
        }
    }
}

////////////////////////////////////////////////////////////////////////////////

#[derive(Copy, Clone, Default, Debug)]
struct LeafIntersection {
    /// Intersection position is xyz; w is 1 if the intersection is present
    pos: nalgebra::Vector4<f32>,
    /// Gradient is xyz; w is the distance field value at this point
    grad: nalgebra::Vector4<f32>,
}

impl From<LeafIntersection> for QuadraticErrorSolver {
    fn from(i: LeafIntersection) -> Self {
        let mut qef = QuadraticErrorSolver::default();
        if i.pos.w != 0.0 {
            qef.add_intersection(i.pos.xyz(), i.grad);
        }
        qef
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct LeafHermiteData {
    intersections: [LeafIntersection; 12],
    face_qefs: [QuadraticErrorSolver; 6],
    center_qef: QuadraticErrorSolver,

    /// Error found when solving this QEF (if positive), or a special value
    qef_err: f32,
}

/// This QEF is not populated
const QEF_ERR_EMPTY: f32 = -1.0;

/// This QEF is known to be invalid and should be disregarded
const QEF_ERR_INVALID: f32 = -2.0;

impl Default for LeafHermiteData {
    fn default() -> Self {
        Self {
            intersections: Default::default(),
            face_qefs: Default::default(),
            center_qef: Default::default(),
            qef_err: QEF_ERR_EMPTY,
        }
    }
}

impl LeafHermiteData {
    /// Merges an octree subdivision of leaf hermite data
    ///
    /// Returns `None` if any of the leafs have invalid QEFs (typically due to
    /// NANs in normal computation).
    fn merge(leafs: [LeafHermiteData; 8]) -> Option<Self> {
        let mut out = Self::default();
        use super::types::{X, Y, Z};

        if leafs.iter().any(|v| v.qef_err == QEF_ERR_INVALID) {
            return None;
        }

        // Accumulate intersections along edges
        for t in [X, Y, Z] {
            let u = t.next();
            let v = u.next();
            for edge in 0..4 {
                let mut start = Corner::<3>::new(0);
                if edge & 1 != 0 {
                    start = start | u;
                }
                if edge & 2 != 0 {
                    start = start | v;
                }
                let end = start | t;

                // Canonical edge as a value in the 0-12 range
                let edge = Edge::new((t.index() * 4 + edge) as u8);

                // One or the other leaf has an intersection
                let a = leafs[start.index()].intersections[edge.index()];
                let b = leafs[end.index()].intersections[edge.index()];
                match (a.pos.w > 0.0, b.pos.w > 0.0) {
                    (true, false) => out.intersections[edge.index()] = a,
                    (false, true) => out.intersections[edge.index()] = b,
                    (false, false) => (),
                    (true, true) => panic!("duplicate intersection"),
                }
            }
        }

        // Accumulate face QEFs along edges
        for t in [X, Y, Z] {
            let u = t.next();
            let v = t.next();
            for face in 0..2 {
                let a = if face == 1 {
                    t.into()
                } else {
                    Corner::<3>::new(0)
                };
                let b = a | u;
                let c = a | v;
                let d = a | u | v;
                let f = t.index() * 2 + face;
                for q in [a, b, c, d] {
                    out.face_qefs[f] += leafs[q.index()].face_qefs[f];
                }
                // Edges oriented along the v axis on this face
                let edge_index_v = v.index() * 4 + face * 2 + 1;
                out.face_qefs[f] +=
                    leafs[a.index()].intersections[edge_index_v].into();
                out.face_qefs[f] +=
                    leafs[b.index()].intersections[edge_index_v].into();

                // Edges oriented along the u axis on this face
                let edge_index_u = v.index() * 4 + face * 2 + 1;
                out.face_qefs[f] +=
                    leafs[a.index()].intersections[edge_index_u].into();
                out.face_qefs[f] +=
                    leafs[c.index()].intersections[edge_index_u].into();
            }
        }

        // Accumulate center QEFs
        for t in [X, Y, Z] {
            let u = t.next();
            let v = t.next();

            // Accumulate the four inner face QEFs
            let a = Corner::<3>::new(0);
            let b = a | u;
            let c = a | v;
            let d = a | u | v;
            for q in [a, b, c, d] {
                out.center_qef += leafs[q.index()].face_qefs[t.index() * 2 + 1];
            }

            // Edges oriented along the u axis
            out.center_qef +=
                leafs[a.index()].intersections[u.index() * 4 + 3].into();
            out.center_qef +=
                leafs[b.index()].intersections[u.index() * 4 + 3].into();

            // We skip edges oriented on the v axis, because they'll be counted
            // by one of the other iterations through the loop
        }
        for leaf in leafs {
            out.center_qef += leaf.center_qef;
        }

        // Accumulate minimum QEF error among valid child QEFs
        out.qef_err = f32::INFINITY;
        for e in leafs.iter().map(|q| q.qef_err).filter(|&e| e >= 0.0) {
            out.qef_err = out.qef_err.min(e);
        }

        Some(out)
    }

    /// Solves the combined QEF
    pub fn solve(&self) -> (CellVertex<3>, f32) {
        let mut qef = self.center_qef;
        for &i in &self.intersections {
            qef += i.into();
        }
        for &f in &self.face_qefs {
            qef += f;
        }
        qef.solve()
    }
}

////////////////////////////////////////////////////////////////////////////////

#[cfg(test)]
mod test {
    use super::*;
    use crate::types::{Edge, X, Y, Z};
    use fidget_core::{
        context::{Context, Tree},
        render::ThreadPool,
        shape::EzShape,
        var::Var,
        vm::{VmFunction, VmShape},
    };
    use std::collections::BTreeMap;

    fn depth0_single_thread() -> Settings<'static> {
        Settings {
            depth: 0,
            threads: None,
            ..Default::default()
        }
    }

    fn depth1_single_thread() -> Settings<'static> {
        Settings {
            depth: 1,
            threads: None,
            ..Default::default()
        }
    }

    /// Converts a [`Tree`] with no extra variables to a [`BoundShape`]
    ///
    /// # Panics
    /// If the tree uses variables
    fn tree_to_shape(t: Tree) -> BoundShape<'static, VmFunction, f32> {
        VmShape::from(t).try_into().expect("no variables allowed")
    }

    fn sphere(center: [f32; 3], radius: f32) -> Tree {
        let (x, y, z) = Tree::axes();
        ((x - center[0]).square()
            + (y - center[1]).square()
            + (z - center[2]).square())
        .sqrt()
            - radius
    }

    fn cube(bx: [f32; 2], by: [f32; 2], bz: [f32; 2]) -> Tree {
        let (x, y, z) = Tree::axes();
        let x_bounds = (bx[0] - x.clone()).max(x - bx[1]);
        let y_bounds = (by[0] - y.clone()).max(y - by[1]);
        let z_bounds = (bz[0] - z.clone()).max(z - bz[1]);
        x_bounds.max(y_bounds).max(z_bounds)
    }

    #[test]
    fn test_cube_edge() {
        const EPSILON: f32 = 1e-3;
        let f = 2.0;
        let shape = tree_to_shape(cube([-f, f], [-f, 0.3], [-f, 0.6]));
        // This should be a cube with a single edge running through the root
        // node of the octree, with an edge vertex at [0, 0.3, 0.6]
        let octree = Octree::build(&shape, &depth0_single_thread()).unwrap();
        assert_eq!(octree.verts.len(), 5);
        let v = octree.verts[0].pos;
        let expected = nalgebra::Vector3::new(0.0, 0.3, 0.6);
        assert!(
            (v - expected).norm() < EPSILON,
            "bad edge vertex {v:?}; expected {expected:?}"
        );
    }

    fn cone(
        corner: nalgebra::Vector3<f32>,
        tip: nalgebra::Vector3<f32>,
        radius: f32,
    ) -> Tree {
        let dir = tip - corner;
        let length = dir.norm();
        let dir = dir.normalize();

        let corner = corner.map(Tree::constant);
        let dir = dir.map(Tree::constant);

        let (x, y, z) = Tree::axes();
        let point = nalgebra::Vector3::new(x, y, z);
        let offset = point.clone() - corner.clone();

        // a is the distance along the corner-tip direction
        let a = offset.x.clone() * dir.x.clone()
            + offset.y.clone() * dir.y.clone()
            + offset.z.clone() * dir.z.clone();

        // Position of the nearest point on the corner-tip axis
        let a_pos = corner + dir * a.clone();

        // b is the orthogonal distance
        let offset = point - a_pos;
        let b = (offset.x.clone().square()
            + offset.y.clone().square()
            + offset.z.clone().square())
        .sqrt();

        b - radius * (1.0 - a / length)
    }

    #[test]
    fn curved_sphere_sheets_preserve_topology_and_field_scaling() {
        let center = nalgebra::Vector3::new(0.023, -0.012, 0.039);
        let radius = 0.41;
        let field = sphere(center.into(), radius);
        let settings = Settings {
            depth: 8,
            threads: None,
            ..Default::default()
        };
        let mut first = None;
        for scale in [1.0f32, 8.0] {
            let shape = tree_to_shape(field.clone() * scale);
            let (tree, stats) = Octree::build_with_surface_error(
                &shape, &settings, 500_000, 0.006,
            )
            .unwrap();
            assert!(stats.curved_leaves > 0);
            assert!(stats.curved_merges > 0);
            let mesh = tree.walk_dual();
            let mut edges = BTreeMap::new();
            for f in &mesh.triangles {
                let [a, b, c] = [f.x, f.y, f.z].map(|i| mesh.vertices[i]);
                for point in [a, (a + b + c) / 3.0] {
                    assert!(((point - center).norm() - radius).abs() <= 0.006);
                }
                for (i, j) in [(f.x, f.y), (f.y, f.z), (f.z, f.x)] {
                    *edges.entry((i.min(j), i.max(j))).or_insert(0) += 1;
                }
            }
            assert!(edges.values().all(|n| *n == 2));
            assert_eq!(
                mesh.vertices.len() + mesh.triangles.len(),
                edges.len() + 2
            );
            let counts =
                (stats.visited, stats.curved_leaves, stats.curved_merges);
            if let Some(expected) = first {
                assert_eq!(counts, expected);
            }
            first = Some(counts);
        }
    }

    #[test]
    fn adaptive_planes_preserve_thin_bridge_and_both_faces_of_thin_slab() {
        fn components(mesh: &Mesh) -> usize {
            let mut links = vec![Vec::new(); mesh.vertices.len()];
            for f in &mesh.triangles {
                for (a, b) in [(f.x, f.y), (f.y, f.z), (f.z, f.x)] {
                    links[a].push(b);
                    links[b].push(a);
                }
            }
            let mut seen = vec![false; links.len()];
            let mut count = 0;
            for start in 0..links.len() {
                if seen[start] {
                    continue;
                }
                let mut stack = vec![start];
                seen[start] = true;
                while let Some(i) = stack.pop() {
                    for &next in &links[i] {
                        if !seen[next] {
                            seen[next] = true;
                            stack.push(next);
                        }
                    }
                }
                count += 1;
            }
            count
        }
        let ends =
            sphere([-0.5, 0.0, 0.0], 0.16).min(sphere([0.5, 0.0, 0.0], 0.16));
        let bridge = (Tree::x().abs() - 0.5)
            .max((Tree::y() - 0.017).abs() - 0.034)
            .max((Tree::z() + 0.013).abs() - 0.034);
        let settings = Settings {
            depth: 7,
            threads: None,
            ..Default::default()
        };
        for (field, expected) in [(ends.clone(), 2), (ends.min(bridge), 1)] {
            let shape = tree_to_shape(field);
            let (tree, stats) =
                Octree::build_adaptive_planes(&shape, &settings, 200_000)
                    .unwrap();
            let mesh = tree.walk_dual();
            assert_eq!(components(&mesh), expected);
            if expected == 1 {
                assert!(stats.planar_leaves > 0);
                for (axis, target) in
                    [(1, -0.017), (1, 0.051), (2, -0.047), (2, 0.021)]
                {
                    assert!(
                        mesh.vertices.iter().any(|p| p.x.abs() < 0.2
                            && (p[axis] - target).abs() < 0.001)
                    );
                }
            } else {
                assert_eq!(stats.planar_leaves, 0);
                let fixed =
                    Octree::build(&shape, &settings).unwrap().walk_dual();
                assert_eq!(mesh.triangles, fixed.triangles);
                assert_eq!(mesh.vertices, fixed.vertices);
            }
        }
    }

    #[test]
    fn adaptive_planes_preserve_drilled_block() {
        for offset in [0.0f32, 0.007, 0.019] {
            let x0 = 0.13 + offset;
            let y0 = -0.11 + offset;
            let block = cube(
                [-0.63 + offset, 0.71 + offset],
                [-0.6, 0.58],
                [-0.27, 0.29],
            );
            let bore = ((Tree::x() - x0).square() + (Tree::y() - y0).square())
                .sqrt()
                - 0.09;
            let shape = tree_to_shape(block.max(-bore));
            let settings = Settings {
                depth: 6,
                threads: None,
                ..Default::default()
            };
            let (fixed, baseline) =
                Octree::build_with_budget(&shape, &settings, 200_000).unwrap();
            let (adaptive, work) =
                Octree::build_adaptive_planes(&shape, &settings, 200_000)
                    .unwrap();
            assert!(work.planar_leaves > 0 && work.visited < baseline.visited);
            for mesh in [fixed.walk_dual(), adaptive.walk_dual()] {
                let mut edges = BTreeMap::new();
                for f in &mesh.triangles {
                    for (a, b) in [(f.x, f.y), (f.y, f.z), (f.z, f.x)] {
                        assert_ne!(a, b);
                        *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
                    }
                }
                // A closed drilled block has Euler characteristic zero.
                assert!(edges.values().all(|n| *n == 2));
                assert_eq!(
                    mesh.vertices.len() + mesh.triangles.len(),
                    edges.len()
                );
                let mut wall_vertices = 0;
                for p in &mesh.vertices {
                    let r = (p.x - x0).hypot(p.y - y0);
                    assert!(r > 0.08);
                    if p.z.abs() < 0.20 && r < 0.2 {
                        assert!((r - 0.09).abs() < 0.01);
                        wall_vertices += 1;
                    }
                }
                assert!(wall_vertices > 0);
            }
        }
    }

    #[test]
    fn budgeted_build_preserves_mesh_at_exact_limit() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.2));
        let settings = depth1_single_thread();
        let expected = Octree::build(&shape, &settings).unwrap().walk_dual();
        let (octree, stats) =
            Octree::build_with_budget(&shape, &settings, 9).unwrap();
        let mesh = octree.walk_dual();
        assert_eq!(stats.visited, 9);
        assert_eq!(stats.finest_leaves, 8);
        assert_eq!(mesh.vertices, expected.vertices);
        assert_eq!(mesh.triangles, expected.triangles);
        assert!(matches!(
            Octree::build_with_budget(&shape, &settings, 8),
            Err(BuildInterrupted::CellBudget(BuildStats { visited: 8, .. }))
        ));
        settings.cancel.clone().cancel();
        assert!(matches!(
            Octree::build_with_budget(&shape, &settings, 9),
            Err(BuildInterrupted::Cancelled(BuildStats { visited: 0, .. }))
        ));
    }

    #[test]
    fn parallel_sampling_matches_serial_and_shares_one_budget() {
        let pool = ThreadPool::Custom(
            rayon::ThreadPoolBuilder::new()
                .num_threads(5)
                .build()
                .unwrap(),
        );
        let settings = Settings {
            depth: 6,
            threads: None,
            ..Default::default()
        };
        let parallel = Settings {
            threads: Some(&pool),
            cancel: Default::default(),
            ..settings
        };
        let cylinder = ((Tree::x().square() + Tree::z().square()).sqrt()
            - 0.47)
            .max(Tree::y().abs() - 0.33);
        let shape = tree_to_shape(cylinder);

        for mode in 0..3 {
            let build = |settings, limit| match mode {
                0 => Octree::build_with_budget(&shape, settings, limit),
                1 => Octree::build_adaptive_planes(&shape, settings, limit),
                _ => Octree::build_with_surface_error(
                    &shape, settings, limit, 0.008,
                ),
            };
            let (serial, work) = build(&settings, 200_000).unwrap();
            let limit = work.visited;
            let (threaded, threaded_work) = build(&parallel, limit).unwrap();
            assert_eq!(threaded_work.visited, limit);
            assert_eq!(
                threaded_work.interval_rejections,
                work.interval_rejections
            );
            assert_eq!(threaded_work.finest_leaves, work.finest_leaves);
            assert_eq!(threaded_work.planar_leaves, work.planar_leaves);
            assert_eq!(threaded_work.curved_leaves, work.curved_leaves);
            assert_eq!(threaded_work.curved_merges, work.curved_merges);
            let serial = serial.walk_dual();
            let threaded = threaded.walk_dual();
            assert_eq!(threaded.vertices, serial.vertices);
            assert_eq!(threaded.triangles, serial.triangles);
            for limit in [0, 8, limit - 1] {
                match build(&parallel, limit) {
                    Err(BuildInterrupted::CellBudget(work)) => {
                        assert_eq!(work.visited, limit)
                    }
                    _ => panic!("expected budget exhaustion at {limit}"),
                }
            }
        }
        parallel.cancel.cancel();
        assert!(matches!(
            Octree::build_with_budget(&shape, &parallel, 1000),
            Err(BuildInterrupted::Cancelled(BuildStats { visited: 0, .. }))
        ));
    }

    #[test]
    fn exact_cylinder_with_inactive_square_root_keeps_a_compact_rim() {
        let side = (Tree::x().square() + Tree::z().square()).sqrt() - 0.5;
        let cap = Tree::y().abs() - 0.5;
        let overlap = side.clone().max(cap.clone());
        let exact = overlap.clone().min(0.0)
            + (side.max(0.0).square() + cap.max(0.0).square()).sqrt();
        let exact = tree_to_shape(exact);
        let overlap = tree_to_shape(overlap);

        // Include caps exactly on grid planes as well as a shifted grid.
        for (scale, phase) in [(1.0, 0.0), (1.313, 0.006)] {
            let mut world_to_model = nalgebra::Matrix4::new_scaling(scale);
            world_to_model[(0, 3)] = phase;
            world_to_model[(1, 3)] = phase * 0.37;
            let settings = Settings {
                depth: 7,
                world_to_model,
                threads: None,
                ..Default::default()
            };
            let mesh =
                |shape| Octree::build(shape, &settings).unwrap().walk_dual();
            let exact = mesh(&exact);
            let overlap = mesh(&overlap);
            assert!(!exact.triangles.is_empty());
            assert!(
                exact
                    .vertices
                    .iter()
                    .all(|p| p.iter().all(|v| v.is_finite()))
            );
            // Both fields have the same zero set. Undefined intermediates
            // should not keep most cells from collapsing in the exact field.
            assert!(exact.triangles.len() * 4 <= overlap.triangles.len() * 5);
        }
    }

    #[test]
    fn test_mesh_basic() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.2));

        // If we only build a depth-0 octree, then it's a leaf without any
        // vertices (since all the corners are empty)
        let octree = Octree::build(&shape, &depth0_single_thread()).unwrap();
        assert!(octree.cells.is_empty()); // root only
        assert_eq!(Cell::Empty, octree.root);
        assert!(octree.verts.is_empty());

        let empty_mesh = octree.walk_dual();
        assert!(empty_mesh.vertices.is_empty());
        assert!(empty_mesh.triangles.is_empty());

        // Now, at depth-1, each cell should be a Leaf with one vertex
        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        assert_eq!(octree.cells.len(), 1); // one fanout of 8 cells
        assert_eq!(Cell::Branch { index: 0 }, octree.root);

        // Each of the 6 edges is counted 4 times and each cell has 1 vertex
        assert_eq!(octree.verts.len(), 6 * 4 + 8, "incorrect vertex count");

        // Each cell is a leaf with 4 vertices (3 edges, 1 center)
        for o in octree.cells[0].iter() {
            let Cell::Leaf(Leaf { index, mask }) = *o else {
                panic!()
            };
            assert_eq!(mask.count_ones(), 1);
            assert_eq!(index % 4, 0);
        }

        let sphere_mesh = octree.walk_dual();
        assert!(sphere_mesh.vertices.len() > 1);
        assert!(!sphere_mesh.triangles.is_empty());
    }

    #[test]
    fn test_sphere_verts() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.2));

        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        let sphere_mesh = octree.walk_dual();

        let mut edge_count = 0;
        for v in &sphere_mesh.vertices {
            // Edge vertices should be found via binary search and therefore
            // should be close to the true crossing point
            let x_edge = v.x != 0.0;
            let y_edge = v.y != 0.0;
            let z_edge = v.z != 0.0;
            let edge_sum = x_edge as u8 + y_edge as u8 + z_edge as u8;
            assert!(edge_sum == 1 || edge_sum == 3);
            if edge_sum == 1 {
                assert!(
                    (v.norm() - 0.2).abs() < 2.0 / u16::MAX as f32,
                    "edge vertex {v:?} is not at radius 0.2"
                );
                edge_count += 1;
            } else {
                // The sphere looks like a box at this sampling depth, since the
                // edge intersections are all axis-aligned; we'll check that
                // corner vertices are all at [±0.2, ±0.2, ±0.2]
                assert!(
                    (v.abs() - nalgebra::Vector3::new(0.2, 0.2, 0.2)).norm()
                        < 2.0 / 65535.0,
                    "cell vertex {v:?} is not at expected position"
                );
            }
        }
        assert_eq!(edge_count, 6);
    }

    #[test]
    fn test_sphere_manifold() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.85));

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 5,
                threads,
                ..Default::default()
            };
            let octree = Octree::build(&shape, &settings).unwrap();
            let sphere_mesh = octree.walk_dual();

            check_for_vertex_dupes(&sphere_mesh).unwrap();
            check_for_edge_matching(&sphere_mesh).unwrap();
        }
    }

    #[test]
    fn test_cube_verts() {
        let shape = tree_to_shape(cube([-0.1, 0.6], [-0.2, 0.75], [-0.3, 0.4]));

        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        let mesh = octree.walk_dual();
        const EPSILON: f32 = 2.0 / u16::MAX as f32;
        assert!(!mesh.vertices.is_empty());
        for v in &mesh.vertices {
            // Edge vertices should be found via binary search and therefore
            // should be close to the true crossing point
            let x_edge = v.x != 0.0;
            let y_edge = v.y != 0.0;
            let z_edge = v.z != 0.0;
            let edge_sum = x_edge as u8 + y_edge as u8 + z_edge as u8;
            assert!(edge_sum == 1 || edge_sum == 3);

            if edge_sum == 1 {
                assert!(
                    (x_edge
                        && ((v.x - -0.1).abs() < EPSILON
                            || (v.x - 0.6).abs() < EPSILON))
                        || (y_edge
                            && ((v.y - -0.2).abs() < EPSILON
                                || (v.y - 0.75).abs() < EPSILON))
                        || (z_edge
                            && ((v.z - -0.3).abs() < EPSILON
                                || (v.z - 0.4).abs() < EPSILON)),
                    "bad edge position {v:?}"
                );
            } else {
                assert!(
                    ((v.x - -0.1).abs() < EPSILON
                        || (v.x - 0.6).abs() < EPSILON)
                        && ((v.y - -0.2).abs() < EPSILON
                            || (v.y - 0.75).abs() < EPSILON)
                        && ((v.z - -0.3).abs() < EPSILON
                            || (v.z - 0.4).abs() < EPSILON),
                    "bad vertex position {v:?}"
                );
            }
        }
    }

    #[test]
    fn test_plane_center() {
        const EPSILON: f32 = 1e-3;
        for dx in [0.0, 0.25, -0.25, 2.0, -2.0] {
            for dy in [0.0, 0.25, -0.25, 2.0, -2.0] {
                for offset in [0.0, -0.2, 0.2] {
                    let (x, y, z) = Tree::axes();
                    let f = x * dx + y * dy + z + offset;
                    let shape = tree_to_shape(f);
                    let octree =
                        Octree::build(&shape, &depth0_single_thread()).unwrap();

                    assert!(octree.cells.is_empty()); // root only
                    let pos = octree.verts[0].pos;
                    let mut mass_point = nalgebra::Vector3::zeros();
                    for v in &octree.verts[1..] {
                        mass_point += v.pos;
                    }
                    mass_point /= (octree.verts.len() - 1) as f32;
                    assert!(
                        (pos - mass_point).norm() < EPSILON,
                        "bad vertex position at dx: {dx}, dy: {dy}, \
                         offset: {offset} => {pos:?} != {mass_point:?}"
                    );
                    let mut eval = VmShape::new_point_eval();
                    let tape = shape.shape().ez_point_tape();
                    for v in &octree.verts {
                        let v = v.pos;
                        let (r, _) = eval.eval(&tape, v.x, v.y, v.z).unwrap();
                        assert!(r.abs() < EPSILON, "bad value at {v:?}: {r}");
                    }
                }
            }
        }
    }

    #[test]
    fn test_cone_vert() {
        // Test both in-cell and out-of-cell cone vertices
        for tip in [
            nalgebra::Vector3::new(0.2, 0.3, 0.4),
            nalgebra::Vector3::new(1.2, 1.3, 1.4),
        ] {
            let corner = nalgebra::Vector3::new(-1.0, -1.0, -1.0);
            let shape = tree_to_shape(cone(corner, tip, 0.1));

            let mut eval = VmShape::new_point_eval();
            let tape = shape.shape().ez_point_tape();
            let (v, _) = eval.eval(&tape, tip.x, tip.y, tip.z).unwrap();
            assert!(v.abs() < 1e-6, "bad tip value: {v}");
            let (v, _) =
                eval.eval(&tape, corner.x, corner.y, corner.z).unwrap();
            assert!(v < 0.0, "bad corner value: {v}");

            let octree =
                Octree::build(&shape, &depth0_single_thread()).unwrap();
            assert!(octree.cells.is_empty()); // root only
            assert_eq!(octree.verts.len(), 4);

            let pos = octree.verts[0].pos;
            assert!(
                (pos - tip).norm() < 1e-3,
                "bad vertex position: expected {tip:?}, got {pos:?}"
            );
        }
    }

    fn test_mesh_manifold_inner(threads: Option<&ThreadPool>, mask: u8) {
        let mut shape = vec![];
        for j in Corner::<3>::iter() {
            if mask & (1 << j.index()) != 0 {
                shape.push(sphere(
                    [
                        if j & X { 0.5 } else { 0.0 },
                        if j & Y { 0.5 } else { 0.0 },
                        if j & Z { 0.5 } else { 0.0 },
                    ],
                    0.1,
                ));
            }
        }
        let Some(start) = shape.pop() else { return };
        let shape = shape.into_iter().fold(start, |acc, s| acc.min(s));

        // Now, we have our shape, which is 0-8 spheres placed at the
        // corners of the cell spanning [0, 0.25]
        let shape = tree_to_shape(shape);
        let settings = Settings {
            depth: 2,
            threads,
            ..Default::default()
        };
        let octree = Octree::build(&shape, &settings).unwrap();

        let mesh = octree.walk_dual();
        if mask != 0 && mask != 255 {
            assert!(!mesh.vertices.is_empty());
            assert!(!mesh.triangles.is_empty());
        }

        if let Err(e) = check_for_vertex_dupes(&mesh) {
            panic!("mask {mask:08b} has {e}");
        }
        if let Err(e) = check_for_edge_matching(&mesh) {
            panic!("mask {mask:08b} has {e}");
        }
    }

    #[test]
    fn test_mesh_manifold_single_thread() {
        for mask in 0..=255 {
            test_mesh_manifold_inner(None, mask)
        }
    }

    #[test]
    fn test_mesh_manifold_multi_thread() {
        for mask in 0..=255 {
            test_mesh_manifold_inner(Some(&ThreadPool::Global), mask)
        }
    }

    #[test]
    fn test_collapsible() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.1));
        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        assert!(octree.collapsible(0).is_none());

        // If we have a single corner sphere, then the builder will collapse the
        // branch for us, leaving just a leaf.
        let shape = tree_to_shape(sphere([-1.0; 3], 0.1));
        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        assert!(matches!(octree.root, Cell::Leaf { .. }));

        // Test with a single thread and a deeper tree, which should still work
        let octree = Octree::build(
            &shape,
            &Settings {
                depth: 4,
                threads: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            matches!(octree.root, Cell::Leaf { .. }),
            "root should be a leaf, not {:?}",
            octree.root
        );

        // This should also work with multiple threads!
        let octree = Octree::build(
            &shape,
            &Settings {
                depth: 4,
                threads: Some(&ThreadPool::Global),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            matches!(octree.root, Cell::Leaf { .. }),
            "root should be a leaf, not {:?}",
            octree.root
        );

        let shape = tree_to_shape(sphere([-1.0, 0.0, 1.0], 0.1));
        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        assert!(octree.collapsible(0).is_none());

        let a = sphere([-1.0; 3], 0.1);
        let b = sphere([1.0; 3], 0.1);
        let shape = tree_to_shape(a.min(b));
        let octree = Octree::build(&shape, &depth1_single_thread()).unwrap();
        assert!(octree.collapsible(0).is_none());
    }

    #[test]
    fn test_empty_collapse() {
        // Make a very smol sphere that won't be sampled
        let shape = tree_to_shape(sphere([0.1; 3], 0.05));

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 1,
                threads,
                ..Default::default()
            };
            let octree = Octree::build(&shape, &settings).unwrap();
            assert_eq!(
                octree.root,
                Cell::Empty,
                "failed to collapse octree with threads: {:?}",
                threads.map(|t| t.thread_count())
            );
        }
    }

    #[test]
    fn test_colonnade_manifold() {
        const COLONNADE: &str = include_str!("../../models/colonnade.vm");
        let (ctx, root) = Context::from_text(COLONNADE.as_bytes()).unwrap();
        let tape = VmShape::new(&ctx, root).unwrap();
        let shape = tape.try_into().unwrap();

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 5,
                threads,
                ..Default::default()
            };
            let octree = Octree::build(&shape, &settings).unwrap();
            let mesh = octree.walk_dual();
            // Note: the model has duplicate vertices!
            if let Err(e) = check_for_edge_matching(&mesh) {
                panic!(
                    "colonnade model has {e} with threads: {:?}",
                    threads.map(|t| t.thread_count())
                );
            }
        }
    }

    #[test]
    fn colonnade_bounds() {
        const COLONNADE: &str = include_str!("../../models/colonnade.vm");
        let (ctx, root) = Context::from_text(COLONNADE.as_bytes()).unwrap();
        let tape = VmShape::new(&ctx, root).unwrap();
        let shape = tape.try_into().unwrap();

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 8,
                threads,
                ..Default::default()
            };
            let octree = Octree::build(&shape, &settings).unwrap();
            let mesh = octree.walk_dual();
            for v in mesh.vertices.iter() {
                assert!(
                    v.x < 1.0
                        && v.x > -1.0
                        && v.y < 1.0
                        && v.y > -1.0
                        && v.z < 1.0
                        && v.z > -0.5,
                    "invalid vertex {v:?} with threads {:?}",
                    threads.map(|t| t.thread_count())
                );
            }
        }
    }

    #[test]
    fn bear_bounds() {
        const COLONNADE: &str = include_str!("../../models/bear.vm");
        let (ctx, root) = Context::from_text(COLONNADE.as_bytes()).unwrap();
        let tape = VmShape::new(&ctx, root).unwrap();
        let shape = tape.try_into().unwrap();

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 5,
                threads,
                ..Default::default()
            };
            let octree = Octree::build(&shape, &settings).unwrap();
            let mesh = octree.walk_dual();
            for v in mesh.vertices.iter() {
                assert!(
                    v.x < 1.0
                        && v.x > -0.75
                        && v.y < 1.0
                        && v.y > -0.75
                        && v.z < 0.75
                        && v.z > -0.75,
                    "invalid vertex {v:?} with threads {:?}",
                    threads.map(|t| t.thread_count())
                );
            }
        }
    }

    fn check_for_vertex_dupes(mesh: &Mesh) -> Result<(), String> {
        let mut verts = mesh.vertices.clone();
        verts.sort_by_key(|k| (k.x.to_bits(), k.y.to_bits(), k.z.to_bits()));
        for i in 1..verts.len() {
            if verts[i - 1] == verts[i] {
                return Err(format!("duplicate vertices at {}", verts[i]));
            }
        }
        Ok(())
    }

    fn check_for_edge_matching(mesh: &Mesh) -> Result<(), String> {
        let mut edges: BTreeMap<_, usize> = BTreeMap::new();
        for t in &mesh.triangles {
            for edge in [(t.x, t.y), (t.y, t.z), (t.z, t.x)] {
                if t.x == t.y || t.y == t.z || t.x == t.z {
                    return Err("triangle with duplicate edges".to_string());
                }
                *edges.entry(edge).or_default() += 1;
            }
        }
        for (&(a, b), &i) in &edges {
            if i != 1 {
                return Err(format!(
                    "duplicate edge ({a}, {b}) between {:?} {:?}",
                    mesh.vertices[a], mesh.vertices[b]
                ));
            }
            if !edges.contains_key(&(b, a)) {
                return Err("unpaired edges".to_owned());
            }
        }
        Ok(())
    }

    #[test]
    fn test_qef_merging() {
        let mut hermite = LeafHermiteData::default();

        // Add a dummy intersection with a non-zero normal; we'll be counting
        // mass points to check that the merging went smoothly
        let grad = nalgebra::Vector4::new(1.0, 0.0, 0.0, 0.0);
        let pos = nalgebra::Vector4::new(0.0, 0.0, 0.0, 1.0);
        hermite.intersections.fill(LeafIntersection { pos, grad });

        // Ensure that only one of the two sub-edges per edge contains an
        // intersection, because that's checked for in `LeafHermiteData::merge`
        let mut hermites = [hermite; 8];
        for i in 0..12 {
            let e = Edge::new(i);
            let (_start, end) = e.corners();
            hermites[end.index()].intersections[i as usize] =
                LeafIntersection::default();
        }

        let merged = LeafHermiteData::merge(hermites).unwrap();
        for i in merged.intersections {
            assert_eq!(i.grad, grad);
            assert_eq!(i.pos, pos);
        }
        // Each face in the merged cell should include the accumulation of four
        // edges from lower cells (but nothing more, because lower cells didn't
        // have face QEFs populated)
        for (i, f) in merged.face_qefs.iter().enumerate() {
            assert_eq!(
                f.mass_point().w,
                4.0,
                "bad accumulated QEF on face {i}"
            );
        }
        assert_eq!(
            merged.center_qef.mass_point().w,
            6.0,
            "bad accumulated QEF in center"
        );
    }

    #[test]
    fn test_qef_near_planar() {
        let shape = tree_to_shape(sphere([0.0; 3], 0.75));

        let settings = Settings {
            depth: 4,
            ..Default::default()
        };

        let octree = Octree::build(&shape, &settings).unwrap().walk_dual();
        for v in octree.vertices.iter() {
            let n = v.norm();
            assert!(n > 0.7 && n < 0.8, "invalid vertex at {v:?}: {n}");
        }
    }

    #[test]
    fn test_mesh_vars() {
        let (x, y, z) = Tree::axes();
        let v = Var::new();
        let c = Tree::from(v);
        let sphere = (x.square() + y.square() + z.square()).sqrt() - c;
        let shape = VmShape::from(sphere);

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 4,
                threads,
                ..Default::default()
            };

            for r in [0.5, 0.75] {
                let mut vars = ShapeVars::new();
                vars.insert(v.index().unwrap(), r);
                let shape = shape.bind(&vars).unwrap();
                let octree =
                    Octree::build(&shape, &settings).unwrap().walk_dual();
                for v in octree.vertices.iter() {
                    let n = v.norm();
                    assert!(
                        n > r - 0.05 && n < r + 0.05,
                        "invalid vertex at {v:?}: {n} != {r} with threads {:?}",
                        threads.map(|t| t.thread_count())
                    );
                }
            }
        }
    }

    #[test]
    fn test_octree_cancel() {
        let (x, y, z) = Tree::axes();
        let sphere = (x.square() + y.square() + z.square()).sqrt() - 1.0;
        let shape = tree_to_shape(sphere);

        for threads in [None, Some(&ThreadPool::Global)] {
            let settings = Settings {
                depth: 4,
                threads,
                ..Default::default()
            };
            let c = settings.cancel.clone();
            c.cancel();

            assert!(Octree::build(&shape, &settings).is_none());
        }
    }
}
