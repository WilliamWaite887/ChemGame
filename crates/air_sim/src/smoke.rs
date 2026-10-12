//! The smoke: one concentration field per plume, per deck it reaches.
//!
//! Conservative finite volumes. Every unit moves across a face between two open
//! cells or is tallied as removed, so a plume's total only changes through
//! emission, dilution, scrubbing and breathing — never through numerics.

use crate::Rect;

/// Amounts below this are swept into the removed tally, which keeps a plume's
/// bounding box from growing forever on diffusion's vanishing tails.
pub(crate) const TRACE: f32 = 1e-5;

pub(crate) struct Field {
    /// Units of smoke in each cell.
    pub(crate) amount: Vec<f32>,
    /// Cells that hold any smoke, or `None` when it is empty.
    pub(crate) bbox: Option<Rect>,
    pub(crate) total: f32,
}

impl Field {
    pub(crate) fn new(cells: usize) -> Self {
        Self {
            amount: vec![0.0; cells],
            bbox: None,
            total: 0.0,
        }
    }

    pub(crate) fn add(&mut self, i: usize, width: usize, units: f32) {
        self.amount[i] += units;
        self.total += units;
        let cell = Rect::cell(i % width, i / width);
        self.bbox = Some(self.bbox.map_or(cell, |b| b.union(cell)));
    }

    /// Takes up to `units` out of cell `i`; returns what it took.
    pub(crate) fn remove(&mut self, i: usize, units: f32) -> f32 {
        let taken = units.clamp(0.0, self.amount[i]);
        self.amount[i] -= taken;
        self.total -= taken;
        taken
    }

    pub(crate) fn scale(&mut self, factor: f32) {
        for value in &mut self.amount {
            *value *= factor;
        }
        self.total *= factor;
    }

    /// One step of advection, diffusion and dilution. Returns what dilution and
    /// the trace sweep removed.
    ///
    /// `u` is in cells per step, so a face's Courant number is its velocity.
    /// With `4·(max |u| + d) ≤ 1` (checked by `Params::validate`) no cell can
    /// give away more than it holds, so the field never goes negative.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transport(
        &mut self,
        open: &[bool],
        u: &[[f32; 2]],
        width: usize,
        height: usize,
        d: f32,
        keep: f32,
        scratch: &mut [f32],
    ) -> f32 {
        let Some(bbox) = self.bbox else {
            return 0.0;
        };
        let r = bbox.grow(1, width, height);
        let c = &self.amount;
        for y in r.y0..r.y1 {
            let row = y * width;
            scratch[row + r.x0..row + r.x1].copy_from_slice(&c[row + r.x0..row + r.x1]);
        }
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 - 1 {
                let a = y * width + x;
                face(open, c, scratch, a, a + 1, 0.5 * (u[a][0] + u[a + 1][0]), d);
            }
        }
        for y in r.y0..r.y1 - 1 {
            for x in r.x0..r.x1 {
                let a = y * width + x;
                face(
                    open,
                    c,
                    scratch,
                    a,
                    a + width,
                    0.5 * (u[a][1] + u[a + width][1]),
                    d,
                );
            }
        }

        let mut removed = 0.0;
        let mut total = 0.0;
        let mut bbox: Option<Rect> = None;
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = y * width + x;
                let before = scratch[i];
                let mut after = before * keep;
                if after < TRACE {
                    after = 0.0;
                }
                removed += before - after;
                self.amount[i] = after;
                if after > 0.0 {
                    total += after;
                    let cell = Rect::cell(x, y);
                    bbox = Some(bbox.map_or(cell, |b| b.union(cell)));
                }
            }
        }
        self.total = total;
        self.bbox = bbox;
        removed
    }
}

/// Moves smoke across the face from cell `a` to cell `b`: upwind advection at
/// face velocity `v` (positive means a → b) plus diffusion `d`.
fn face(open: &[bool], c: &[f32], next: &mut [f32], a: usize, b: usize, v: f32, d: f32) {
    if !open[a] || !open[b] {
        return;
    }
    let advected = if v > 0.0 { v * c[a] } else { v * c[b] };
    let flux = advected + d * (c[a] - c[b]);
    next[a] -= flux;
    next[b] += flux;
}
