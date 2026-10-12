//! The air: a D2Q9 lattice-Boltzmann solver.
//!
//! Ported from the one in William's Cleanup-crew (`src/fluid_simulation.rs`):
//! BGK collision, pull streaming, half-way bounce-back off walls, and a
//! first-order body force `w_i·3·(c_i·F)` for pushes and pulls. What changed in
//! the port:
//! - it steps at a fixed rate instead of once per rendered frame;
//! - walls are real (the caller rasterizes them);
//! - it only runs inside an active rectangle. Open cells outside it are held at
//!   rest (ρ = 1, u = 0) and act as a reservoir of still air, so a disturbance
//!   that leaves the rectangle is absorbed rather than bounced back.

use crate::Rect;

pub(crate) const CX: [i32; 9] = [0, 1, 0, -1, 0, 1, -1, -1, 1];
pub(crate) const CY: [i32; 9] = [0, 0, 1, 0, -1, 1, 1, -1, -1];
const OPPOSITE: [usize; 9] = [0, 3, 4, 1, 2, 7, 8, 5, 6];
pub(crate) const W: [f32; 9] = [
    4.0 / 9.0,
    1.0 / 9.0,
    1.0 / 9.0,
    1.0 / 9.0,
    1.0 / 9.0,
    1.0 / 36.0,
    1.0 / 36.0,
    1.0 / 36.0,
    1.0 / 36.0,
];

/// Below this, in cells per step, the air counts as still and stops stepping.
const STILL: f32 = 1e-5;

pub(crate) struct Lattice {
    f: Vec<[f32; 9]>,
    scratch: Vec<[f32; 9]>,
    /// Velocity per cell, in cells per step, as of the last step.
    pub(crate) u: Vec<[f32; 2]>,
    pub(crate) rect: Option<Rect>,
    /// Whether the last step left anything moving.
    pub(crate) moving: bool,
}

impl Lattice {
    pub(crate) fn new(cells: usize) -> Self {
        Self {
            f: vec![W; cells],
            scratch: vec![W; cells],
            u: vec![[0.0; 2]; cells],
            rect: None,
            moving: false,
        }
    }

    pub(crate) fn reset(&mut self, i: usize) {
        self.f[i] = W;
        self.u[i] = [0.0; 2];
    }

    /// Moves the active rectangle. Cells it leaves go back to rest, so a later
    /// rectangle never inherits stale air.
    pub(crate) fn set_rect(&mut self, rect: Option<Rect>, width: usize) {
        if self.rect == rect {
            return;
        }
        if let Some(old) = self.rect {
            for y in old.y0..old.y1 {
                for x in old.x0..old.x1 {
                    if !rect.is_some_and(|r| r.contains(x, y)) {
                        self.reset(y * width + x);
                    }
                }
            }
        }
        self.rect = rect;
        if rect.is_none() {
            self.moving = false;
        }
    }

    /// Collide, then stream.
    pub(crate) fn step(&mut self, open: &[bool], width: usize, omega: f32) {
        let Some(r) = self.rect else {
            return;
        };
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = y * width + x;
                if !open[i] {
                    continue;
                }
                let f = &mut self.f[i];
                let (rho, ux, uy) = moments(f);
                let eq = equilibrium(rho, ux, uy);
                for k in 0..9 {
                    f[k] -= omega * (f[k] - eq[k]);
                }
            }
        }
        // `r` never touches the grid's solid border, so every neighbour index
        // below is in bounds.
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = y * width + x;
                if !open[i] {
                    continue;
                }
                for k in 0..9 {
                    let sx = (x as i32 - CX[k]) as usize;
                    let sy = (y as i32 - CY[k]) as usize;
                    let s = sy * width + sx;
                    self.scratch[i][k] = if !open[s] {
                        self.f[i][OPPOSITE[k]]
                    } else if !r.contains(sx, sy) {
                        W[k]
                    } else {
                        self.f[s][k]
                    };
                }
            }
        }
        // Copied back rather than swapped: cells outside `r` must keep their
        // rest values, and `scratch` only holds the rectangle.
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = y * width + x;
                if open[i] {
                    self.f[i] = self.scratch[i];
                }
            }
        }
    }

    pub(crate) fn push(&mut self, i: usize, fx: f32, fy: f32) {
        let f = &mut self.f[i];
        for k in 0..9 {
            f[k] = (f[k] + W[k] * 3.0 * (CX[k] as f32 * fx + CY[k] as f32 * fy)).max(0.0);
        }
    }

    pub(crate) fn scale_mass(&mut self, i: usize, factor: f32) {
        for value in &mut self.f[i] {
            *value *= factor;
        }
    }

    pub(crate) fn density(&self, i: usize) -> f32 {
        self.f[i].iter().sum()
    }

    /// Recomputes velocities, clamping anything faster than `max_speed` back
    /// to equilibrium at that speed. Returns the fastest cell.
    pub(crate) fn finish(&mut self, open: &[bool], width: usize, max_speed: f32) -> f32 {
        let Some(r) = self.rect else {
            return 0.0;
        };
        let mut fastest: f32 = 0.0;
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let i = y * width + x;
                if !open[i] {
                    continue;
                }
                let (rho, mut ux, mut uy) = moments(&self.f[i]);
                if !rho.is_finite() || rho < 0.05 {
                    self.reset(i);
                    continue;
                }
                let speed = (ux * ux + uy * uy).sqrt();
                if speed > max_speed {
                    let s = max_speed / speed;
                    ux *= s;
                    uy *= s;
                    self.f[i] = equilibrium(rho, ux, uy);
                }
                self.u[i] = [ux, uy];
                fastest = fastest.max(speed.min(max_speed));
            }
        }
        self.moving = fastest > STILL;
        fastest
    }

    /// Total mass inside the rectangle, for tests.
    pub(crate) fn mass(&self, open: &[bool]) -> f32 {
        self.f
            .iter()
            .zip(open)
            .filter(|(_, open)| **open)
            .map(|(f, _)| f.iter().sum::<f32>())
            .sum()
    }
}

fn moments(f: &[f32; 9]) -> (f32, f32, f32) {
    let mut rho = 0.0;
    let mut mx = 0.0;
    let mut my = 0.0;
    for k in 0..9 {
        rho += f[k];
        mx += CX[k] as f32 * f[k];
        my += CY[k] as f32 * f[k];
    }
    if rho > 1e-6 {
        (rho, mx / rho, my / rho)
    } else {
        (rho, 0.0, 0.0)
    }
}

fn equilibrium(rho: f32, ux: f32, uy: f32) -> [f32; 9] {
    let u2 = ux * ux + uy * uy;
    let mut eq = [0.0; 9];
    for k in 0..9 {
        let cu = CX[k] as f32 * ux + CY[k] as f32 * uy;
        eq[k] = W[k] * rho * (1.0 + 3.0 * cu + 4.5 * cu * cu - 1.5 * u2);
    }
    eq
}
