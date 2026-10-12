//! Air and smoke for ChemGame.
//!
//! Two layers, one riding the other:
//! - **Air** ([`lattice`]) is a D2Q9 lattice-Boltzmann solver ported from
//!   William's Cleanup-crew. Supply vents push it, scrubbers pull it, blasts
//!   shove it.
//! - **Smoke** ([`smoke`]) is one concentration field per release (a *plume*).
//!   The air carries it, diffusion spreads it, dilution and scrubbers thin it.
//!   Everything that leaves the air is tallied, so the game can keep a plume's
//!   chemistry in step with what is still airborne.
//!
//! The station is 2.5D: one 2D grid per deck ([`Layer`]), joined at stairs by
//! portals. Positions are world metres `[x, y, z]`; `y` picks the deck.
//!
//! Engine-free like `chem_sim`, so it tests in milliseconds.

mod lattice;
mod smoke;

use std::collections::BTreeMap;

use serde::Deserialize;

use lattice::Lattice;
use smoke::Field;

/// Tuning, loaded from `assets/data/station.air.ron`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Params {
    /// Cell size in metres.
    pub cell: f32,
    /// Fixed steps per second.
    pub step_hz: f32,
    /// BGK relaxation time. Above 0.5; higher is more viscous and more stable.
    pub tau: f32,
    /// Air speed limit, in cells per step.
    pub max_speed: f32,
    /// How fast smoke spreads on its own, m²/s.
    pub diffusion: f32,
    /// Seconds for normal air to halve a plume.
    pub dilution_half_life: f32,
    /// How far around the smoke the air is simulated, metres.
    pub active_margin: f32,
    /// Outward force from a source while it emits.
    pub source_push: f32,
    pub vent_push: f32,
    /// Fraction of air mass a supply vent adds per step, near its grille.
    pub vent_flow: f32,
    pub vent_radius: f32,
    /// How fast a scrubber draws smoke toward its grille, m/s at the grille,
    /// falling to nothing at `scrubber_reach` metres of walking distance.
    pub scrubber_draw: f32,
    pub scrubber_reach: f32,
    /// Radius around the grille that filters, metres.
    pub scrubber_radius: f32,
    /// Fraction of the smoke at a scrubber's grille it filters per second.
    pub scrubber_filter: f32,
    /// Outward force on the air per unit of blast strength.
    pub blast_push: f32,
    /// Metres a blast of strength 1 shoves the smoke at its centre outward.
    pub blast_shove: f32,
    /// Fraction of the difference a stair portal evens out per step.
    pub stair_exchange: f32,
}

impl Params {
    fn dt(&self) -> f32 {
        1.0 / self.step_hz
    }

    /// Diffusion number `D·dt/dx²`.
    fn diffusion_number(&self) -> f32 {
        self.diffusion * self.dt() / (self.cell * self.cell)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(self.cell > 0.0 && self.step_hz > 0.0 && self.dilution_half_life > 0.0) {
            return Err("cell, step_hz and dilution_half_life must be positive".into());
        }
        if self.tau <= 0.5 {
            return Err(format!("tau {} must be above 0.5", self.tau));
        }
        let outflow = 4.0 * (self.max_speed + self.diffusion_number());
        if outflow > 1.0 {
            return Err(format!(
                "4·(max_speed + D·dt/dx²) = {outflow:.3}; above 1 smoke can go negative"
            ));
        }
        if !(0.0..=0.25).contains(&self.stair_exchange) {
            return Err("stair_exchange must be within 0..=0.25".into());
        }
        Ok(())
    }
}

/// A rectangle of cells, `x0..x1` × `y0..y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Rect {
    pub fn cell(x: usize, y: usize) -> Self {
        Self {
            x0: x,
            y0: y,
            x1: x + 1,
            y1: y + 1,
        }
    }

    pub fn union(self, other: Rect) -> Rect {
        Rect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn contains(&self, x: usize, y: usize) -> bool {
        (self.x0..self.x1).contains(&x) && (self.y0..self.y1).contains(&y)
    }

    /// Grown by `n` cells, kept off the grid's solid one-cell border.
    pub fn grow(self, n: usize, width: usize, height: usize) -> Rect {
        Rect {
            x0: self.x0.saturating_sub(n).max(1),
            y0: self.y0.saturating_sub(n).max(1),
            x1: (self.x1 + n).min(width - 1),
            y1: (self.y1 + n).min(height - 1),
        }
    }
}

fn union(a: Option<Rect>, b: Rect) -> Option<Rect> {
    Some(a.map_or(b, |a| a.union(b)))
}

/// One deck.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSpec {
    /// World `[x, z]` of the grid's minimum corner.
    pub origin: [f32; 2],
    pub width: usize,
    pub height: usize,
    pub floor: f32,
    pub ceiling: f32,
}

pub struct Layer {
    spec: LayerSpec,
    open: Vec<bool>,
    air: Lattice,
    /// The scrubbers' draw on the smoke, in cells per step. Lattice sinks only
    /// pull from a metre or so away, so the draw is laid on directly: down
    /// each scrubber's walking-distance field, around walls, never through a
    /// shut door.
    draw: Vec<[f32; 2]>,
    /// The air plus the draw, which is what carries the smoke.
    carry: Vec<[f32; 2]>,
}

impl Layer {
    pub fn spec(&self) -> &LayerSpec {
        &self.spec
    }

    pub fn is_open(&self, x: usize, y: usize) -> bool {
        x < self.spec.width && y < self.spec.height && self.open[y * self.spec.width + x]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VentKind {
    /// Blows station air into the room.
    Supply,
    /// Draws room air in and filters the smoke out of it.
    Scrubber,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vent {
    pub at: [f32; 3],
    pub kind: VentKind,
    pub on: bool,
}

/// A vent resolved to the nearest open cell, in cell-centre coordinates.
#[derive(Clone, Copy, Debug)]
struct PlacedVent {
    /// Its place in the list given to [`Air::set_vents`].
    index: usize,
    layer: usize,
    at: [f32; 2],
    kind: VentKind,
}

#[derive(Clone, Copy, Debug)]
struct Blast {
    layer: usize,
    at: [f32; 2],
    radius: f32,
    strength: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlumeId(pub u64);

/// A stair cell on one deck, linked to the one it leads to on another.
#[derive(Clone, Copy, Debug)]
struct Portal {
    a: (usize, usize),
    b: (usize, usize),
}

struct Plume {
    /// Deck and cell-centre position of the source; `None` if it was released
    /// outside every deck.
    source: Option<(usize, [f32; 2])>,
    pending: f32,
    rate: f32,
    /// Source footprint radius, in cells.
    footprint: f32,
    fields: Vec<Option<Field>>,
    removed: f32,
    /// Of `removed`, what each scrubber caught, by vent index.
    filtered: BTreeMap<usize, f32>,
}

impl Plume {
    fn airborne(&self) -> f32 {
        self.fields.iter().flatten().map(|f| f.total).sum()
    }
}

pub struct Air {
    params: Params,
    layers: Vec<Layer>,
    plumes: BTreeMap<PlumeId, Plume>,
    next_plume: u64,
    vents: Vec<PlacedVent>,
    blasts: Vec<Blast>,
    portals: Vec<Portal>,
    scratch: Vec<f32>,
    accumulator: f32,
    /// Vents or walls changed since the scrubbers' draw was laid.
    draw_stale: bool,
}

/// Most fixed steps one `advance` runs. A stalled frame drops the rest rather
/// than delivering a burst (the game's `body::MAX_CATCHUP_TICKS` convention).
pub const MAX_CATCHUP_STEPS: usize = 3;

impl Air {
    /// Every cell starts solid; open the air with [`Air::set_open`].
    pub fn new(params: Params, specs: Vec<LayerSpec>) -> Result<Self, String> {
        params.validate()?;
        let largest = specs.iter().map(|s| s.width * s.height).max().unwrap_or(0);
        let layers = specs
            .into_iter()
            .map(|spec| {
                let cells = spec.width * spec.height;
                Layer {
                    spec,
                    open: vec![false; cells],
                    air: Lattice::new(cells),
                    draw: vec![[0.0; 2]; cells],
                    carry: vec![[0.0; 2]; cells],
                }
            })
            .collect();
        Ok(Self {
            params,
            layers,
            plumes: BTreeMap::new(),
            next_plume: 0,
            vents: Vec::new(),
            blasts: Vec::new(),
            portals: Vec::new(),
            scratch: vec![0.0; largest],
            accumulator: 0.0,
            draw_stale: false,
        })
    }

    pub fn params(&self) -> &Params {
        &self.params
    }

    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// The deck a world height belongs to: the one whose floor-to-ceiling span
    /// it is nearest.
    pub fn layer_at(&self, y: f32) -> Option<usize> {
        self.layers
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let gap = if y < l.spec.floor {
                    l.spec.floor - y
                } else {
                    (y - l.spec.ceiling).max(0.0)
                };
                (i, gap)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Deck and cell coordinates (in cells, so a cell's centre is `n + 0.5`).
    fn locate(&self, at: [f32; 3]) -> Option<(usize, [f32; 2])> {
        let layer = self.layer_at(at[1])?;
        let spec = &self.layers[layer].spec;
        let x = (at[0] - spec.origin[0]) / self.params.cell;
        let y = (at[2] - spec.origin[1]) / self.params.cell;
        (x >= 0.0 && y >= 0.0 && x < spec.width as f32 && y < spec.height as f32)
            .then_some((layer, [x, y]))
    }

    /// The deck and cell containing `at`.
    pub fn cell_at(&self, at: [f32; 3]) -> Option<(usize, usize, usize)> {
        self.locate(at)
            .map(|(layer, [x, y])| (layer, x as usize, y as usize))
    }

    /// Opens or walls off one cell. Smoke in a cell being walled off moves to
    /// its open neighbours (or is tallied as removed if it has none). The
    /// grid's outer border stays solid.
    pub fn set_open(&mut self, layer: usize, x: usize, y: usize, open: bool) {
        let width = self.layers[layer].spec.width;
        let height = self.layers[layer].spec.height;
        if x == 0 || y == 0 || x + 1 >= width || y + 1 >= height {
            return;
        }
        let i = y * width + x;
        if self.layers[layer].open[i] == open {
            return;
        }
        self.layers[layer].open[i] = open;
        self.layers[layer].air.reset(i);
        self.draw_stale = true;
        if open {
            return;
        }
        let neighbours: Vec<usize> = [i - 1, i + 1, i - width, i + width]
            .into_iter()
            .filter(|&n| self.layers[layer].open[n])
            .collect();
        for plume in self.plumes.values_mut() {
            let Some(field) = plume.fields[layer].as_mut() else {
                continue;
            };
            let held = field.amount[i];
            if held <= 0.0 {
                continue;
            }
            field.remove(i, held);
            if neighbours.is_empty() {
                plume.removed += held;
            } else {
                let share = held / neighbours.len() as f32;
                for &n in &neighbours {
                    field.add(n, width, share);
                }
            }
        }
    }

    /// Links two stair cells on different decks so smoke can move between them.
    pub fn add_portal(&mut self, a: (usize, usize, usize), b: (usize, usize, usize)) {
        let index =
            |(layer, x, y): (usize, usize, usize)| (layer, y * self.layers[layer].spec.width + x);
        self.portals.push(Portal {
            a: index(a),
            b: index(b),
        });
    }

    /// The nearest open cell to `at` within a few cells, as a cell centre.
    fn nearest_open(&self, layer: usize, at: [f32; 2]) -> Option<[f32; 2]> {
        let l = &self.layers[layer];
        let (cx, cy) = (at[0] as i64, at[1] as i64);
        let mut best: Option<(f32, [f32; 2])> = None;
        for dy in -4..=4_i64 {
            for dx in -4..=4_i64 {
                let (x, y) = (cx + dx, cy + dy);
                if x < 0 || y < 0 || !l.is_open(x as usize, y as usize) {
                    continue;
                }
                let centre = [x as f32 + 0.5, y as f32 + 0.5];
                let d = (centre[0] - at[0]).powi(2) + (centre[1] - at[1]).powi(2);
                if best.is_none_or(|(b, _)| d < b) {
                    best = Some((d, centre));
                }
            }
        }
        best.map(|(_, centre)| centre)
    }

    /// Starts a release of `amount` units of smoke at `at`, emitted evenly over
    /// `emit_seconds` (all at once if zero) into a disc of radius `footprint`
    /// metres.
    pub fn plume(
        &mut self,
        at: [f32; 3],
        amount: f32,
        emit_seconds: f32,
        footprint: f32,
    ) -> PlumeId {
        let id = PlumeId(self.next_plume);
        self.next_plume += 1;
        let source = self
            .locate(at)
            .and_then(|(layer, cell)| Some((layer, self.nearest_open(layer, cell)?)));
        let amount = amount.max(0.0);
        let mut plume = Plume {
            source,
            pending: amount,
            rate: if emit_seconds > 0.0 {
                amount / emit_seconds
            } else {
                f32::INFINITY
            },
            footprint: (footprint / self.params.cell).max(0.5),
            fields: (0..self.layers.len()).map(|_| None).collect(),
            removed: 0.0,
            filtered: BTreeMap::new(),
        };
        if source.is_none() {
            plume.removed = amount;
            plume.pending = 0.0;
        }
        self.plumes.insert(id, plume);
        id
    }

    pub fn remove(&mut self, id: PlumeId) {
        self.plumes.remove(&id);
    }

    pub fn contains(&self, id: PlumeId) -> bool {
        self.plumes.contains_key(&id)
    }

    pub fn plume_ids(&self) -> impl Iterator<Item = PlumeId> + '_ {
        self.plumes.keys().copied()
    }

    pub fn is_idle(&self) -> bool {
        self.plumes.is_empty()
    }

    /// Replaces every vent. Each is anchored to the nearest open cell, since a
    /// grille sits in a wall.
    pub fn set_vents(&mut self, vents: &[Vent]) {
        self.vents = vents
            .iter()
            .enumerate()
            .filter(|(_, v)| v.on)
            .filter_map(|(index, v)| {
                let (layer, cell) = self.locate(v.at)?;
                Some(PlacedVent {
                    index,
                    layer,
                    at: self.nearest_open(layer, cell)?,
                    kind: v.kind,
                })
            })
            .collect();
        self.draw_stale = true;
    }

    /// Shoves the air outward from `at` on the next step.
    pub fn blast(&mut self, at: [f32; 3], radius: f32, strength: f32) {
        if let Some((layer, cell)) = self.locate(at) {
            self.blasts.push(Blast {
                layer,
                at: cell,
                radius: (radius / self.params.cell).max(1.0),
                strength,
            });
        }
    }

    /// Runs as many fixed steps as `dt` seconds cover. Returns how many ran.
    pub fn advance(&mut self, dt: f32) -> usize {
        let step = self.params.dt();
        self.accumulator += dt.max(0.0);
        let mut steps = 0;
        while self.accumulator >= step {
            if steps == MAX_CATCHUP_STEPS {
                self.accumulator = 0.0;
                break;
            }
            self.accumulator -= step;
            self.step();
            steps += 1;
        }
        steps
    }

    /// One fixed step.
    pub fn step(&mut self) {
        if self.plumes.is_empty() {
            for layer in &mut self.layers {
                let width = layer.spec.width;
                layer.air.set_rect(None, width);
            }
            self.blasts.clear();
            return;
        }
        self.step_air();
        self.step_smoke();
        self.blasts.clear();
    }

    fn step_air(&mut self) {
        let p = &self.params;
        let margin = (p.active_margin / p.cell).ceil() as usize;
        let omega = 1.0 / p.tau;
        for (index, layer) in self.layers.iter_mut().enumerate() {
            let (width, height) = (layer.spec.width, layer.spec.height);
            // ponytail: one rectangle per deck around all of its smoke; split
            // it into clusters if two far-apart releases running at once ever
            // shows up in a profile.
            let mut rect = None;
            for plume in self.plumes.values() {
                if let Some(bbox) = plume.fields[index].as_ref().and_then(|f| f.bbox) {
                    rect = union(rect, bbox.grow(margin, width, height));
                }
                if let Some((l, at)) = plume.source.filter(|_| plume.pending > 0.0) {
                    if l == index {
                        let cell = Rect::cell(at[0] as usize, at[1] as usize);
                        rect = union(rect, cell.grow(margin, width, height));
                    }
                }
            }
            layer.air.set_rect(rect, width);
            let Some(rect) = rect else {
                continue;
            };

            // Every push, pull and shove on this deck this step.
            let mut forces: Vec<([f32; 2], f32, f32, f32)> = Vec::new(); // (at, radius, strength, flow)
            for vent in self
                .vents
                .iter()
                .filter(|v| v.layer == index && v.kind == VentKind::Supply)
            {
                forces.push((vent.at, p.vent_radius / p.cell, p.vent_push, p.vent_flow));
            }
            for plume in self.plumes.values() {
                if let Some((l, at)) = plume.source.filter(|_| plume.pending > 0.0) {
                    if l == index {
                        forces.push((at, plume.footprint + 1.0, p.source_push, 0.0));
                    }
                }
            }
            for blast in self.blasts.iter().filter(|b| b.layer == index) {
                forces.push((blast.at, blast.radius, p.blast_push * blast.strength, 0.0));
            }
            forces.retain(|(at, radius, ..)| touches(rect, *at, *radius));
            if forces.is_empty() && !layer.air.moving {
                continue;
            }

            layer.air.step(&layer.open, width, omega);
            for (at, radius, strength, flow) in forces {
                apply_force(layer, rect, at, radius, strength, flow);
            }
            layer.air.finish(&layer.open, width, p.max_speed);
        }
    }

    fn step_smoke(&mut self) {
        let dt = self.params.dt();
        let d = self.params.diffusion_number();
        let keep = 0.5_f32.powf(dt / self.params.dilution_half_life);
        let filter = self.params.scrubber_filter;
        let scrubber_radius = self.params.scrubber_radius / self.params.cell;
        let exchange = self.params.stair_exchange;
        let shove_per_strength = self.params.blast_shove / self.params.cell;
        if self.draw_stale {
            self.draw_stale = false;
            lay_draw(&mut self.layers, &self.vents, &self.params);
        }
        let max_speed = self.params.max_speed;
        for layer in &mut self.layers {
            let Some(rect) = layer.air.rect else {
                continue;
            };
            let width = layer.spec.width;
            for y in rect.y0..rect.y1 {
                for i in y * width + rect.x0..y * width + rect.x1 {
                    let [ux, uy] = layer.air.u[i];
                    let [dx, dy] = layer.draw[i];
                    let v = [ux + dx, uy + dy];
                    let speed = v[0].hypot(v[1]);
                    let k = if speed > max_speed {
                        max_speed / speed
                    } else {
                        1.0
                    };
                    layer.carry[i] = [v[0] * k, v[1] * k];
                }
            }
        }
        let layers = &self.layers;
        let scratch = &mut self.scratch;
        for plume in self.plumes.values_mut() {
            // Emit.
            if plume.pending > 0.0 {
                let emit = plume.pending.min(plume.rate * dt);
                plume.pending -= emit;
                if plume.pending < smoke::TRACE {
                    plume.pending = 0.0;
                }
                if let Some((layer, at)) = plume.source {
                    let l = &layers[layer];
                    let field = plume.fields[layer].get_or_insert_with(|| Field::new(l.open.len()));
                    if !emit_into(l, field, at, plume.footprint, emit) {
                        plume.removed += emit;
                    }
                }
            }

            for (index, layer) in layers.iter().enumerate() {
                let Some(field) = plume.fields[index].as_mut() else {
                    continue;
                };
                let (width, height) = (layer.spec.width, layer.spec.height);
                for blast in self.blasts.iter().filter(|b| b.layer == index) {
                    let shove = (blast.strength * shove_per_strength).min(blast.radius);
                    shove_out(layer, field, blast.at, blast.radius, shove);
                }
                plume.removed +=
                    field.transport(&layer.open, &layer.carry, width, height, d, keep, scratch);
                plume.removed += scrub(
                    field,
                    &mut plume.filtered,
                    width,
                    self.vents
                        .iter()
                        .filter(|v| v.layer == index && v.kind == VentKind::Scrubber),
                    scrubber_radius,
                    filter * dt,
                );
            }

            for portal in &self.portals {
                let amount = |fields: &[Option<Field>], (l, i): (usize, usize)| {
                    fields[l].as_ref().map_or(0.0, |f| f.amount[i])
                };
                let flux =
                    exchange * (amount(&plume.fields, portal.a) - amount(&plume.fields, portal.b));
                if flux.abs() < smoke::TRACE {
                    continue;
                }
                let (from, to, flux) = if flux > 0.0 {
                    (portal.a, portal.b, flux)
                } else {
                    (portal.b, portal.a, -flux)
                };
                let moved = plume.fields[from.0]
                    .as_mut()
                    .map_or(0.0, |f| f.remove(from.1, flux));
                let l = &layers[to.0];
                plume.fields[to.0]
                    .get_or_insert_with(|| Field::new(l.open.len()))
                    .add(to.1, l.spec.width, moved);
            }
        }
    }

    fn get(&self, id: PlumeId) -> Option<&Plume> {
        self.plumes.get(&id)
    }

    /// Units still to be released.
    pub fn pending(&self, id: PlumeId) -> f32 {
        self.get(id).map_or(0.0, |p| p.pending)
    }

    /// Units in the air right now.
    pub fn airborne(&self, id: PlumeId) -> f32 {
        self.get(id).map_or(0.0, Plume::airborne)
    }

    pub fn is_emitting(&self, id: PlumeId) -> bool {
        self.pending(id) > 0.0
    }

    /// Units diluted or filtered out of the air since the last call.
    pub fn take_removed(&mut self, id: PlumeId) -> f32 {
        self.plumes
            .get_mut(&id)
            .map_or(0.0, |p| std::mem::take(&mut p.removed))
    }

    /// What each scrubber filtered out of this plume since the last call, as
    /// `(index in the set_vents list, units)`. Already counted in
    /// [`Air::take_removed`]; this only says where it went.
    pub fn take_filtered(&mut self, id: PlumeId) -> Vec<(usize, f32)> {
        self.plumes
            .get_mut(&id)
            .map(|p| std::mem::take(&mut p.filtered).into_iter().collect())
            .unwrap_or_default()
    }

    /// Brings the plume's pending + airborne total to `total`, scaling the
    /// field. For a peer that does not simulate breathing to follow the one
    /// that does.
    pub fn rescale(&mut self, id: PlumeId, total: f32) {
        let Some(plume) = self.plumes.get_mut(&id) else {
            return;
        };
        let total = total.max(0.0);
        plume.pending = plume.pending.min(total);
        let airborne = plume.airborne();
        if airborne > 0.0 {
            let factor = (total - plume.pending) / airborne;
            for field in plume.fields.iter_mut().flatten() {
                field.scale(factor);
            }
        }
    }

    /// The four cells around `at` with bilinear weights, open cells only.
    fn bilinear(&self, at: [f32; 3]) -> Option<(usize, [(usize, f32); 4])> {
        let (layer, [x, y]) = self.locate(at)?;
        let l = &self.layers[layer];
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let mut cells = [(0, 0.0); 4];
        let mut sum = 0.0;
        for (n, (dx, dy, w)) in [
            (0, 0, (1.0 - tx) * (1.0 - ty)),
            (1, 0, tx * (1.0 - ty)),
            (0, 1, (1.0 - tx) * ty),
            (1, 1, tx * ty),
        ]
        .into_iter()
        .enumerate()
        {
            let (cx, cy) = (x0 as i64 + dx, y0 as i64 + dy);
            if cx < 0 || cy < 0 || !l.is_open(cx as usize, cy as usize) {
                continue;
            }
            cells[n] = (cy as usize * l.spec.width + cx as usize, w);
            sum += w;
        }
        if sum <= 0.0 {
            return None;
        }
        for cell in &mut cells {
            cell.1 /= sum;
        }
        Some((layer, cells))
    }

    /// Units per square metre of floor at `at`.
    pub fn concentration(&self, id: PlumeId, at: [f32; 3]) -> f32 {
        let (Some(plume), Some((layer, cells))) = (self.get(id), self.bilinear(at)) else {
            return 0.0;
        };
        let Some(field) = plume.fields[layer].as_ref() else {
            return 0.0;
        };
        let units: f32 = cells.iter().map(|&(i, w)| w * field.amount[i]).sum();
        units / (self.params.cell * self.params.cell)
    }

    /// Units per square metre of floor at `at`, every plume together.
    pub fn total_concentration(&self, at: [f32; 3]) -> f32 {
        if self.plumes.is_empty() {
            return 0.0;
        }
        let Some((layer, cells)) = self.bilinear(at) else {
            return 0.0;
        };
        let units: f32 = self
            .plumes
            .values()
            .filter_map(|plume| plume.fields[layer].as_ref())
            .map(|field| cells.iter().map(|&(i, w)| w * field.amount[i]).sum::<f32>())
            .sum();
        units / (self.params.cell * self.params.cell)
    }

    /// Takes up to `units` of the plume out of the air around `at`, in
    /// proportion to how much each nearby cell holds. Returns what it took.
    pub fn take(&mut self, id: PlumeId, at: [f32; 3], units: f32) -> f32 {
        let Some((layer, cells)) = self.bilinear(at) else {
            return 0.0;
        };
        let Some(field) = self
            .plumes
            .get_mut(&id)
            .and_then(|p| p.fields[layer].as_mut())
        else {
            return 0.0;
        };
        let available: f32 = cells.iter().map(|&(i, w)| w * field.amount[i]).sum();
        if available <= 0.0 || units <= 0.0 {
            return 0.0;
        }
        let fraction = (units / available).min(1.0);
        cells
            .iter()
            .map(|&(i, w)| {
                let share = w * field.amount[i] * fraction;
                field.remove(i, share)
            })
            .sum()
    }

    /// Air velocity at `at`, metres per second.
    pub fn wind(&self, at: [f32; 3]) -> [f32; 2] {
        let Some((layer, cells)) = self.bilinear(at) else {
            return [0.0; 2];
        };
        let layer = &self.layers[layer];
        let scale = self.params.cell * self.params.step_hz;
        let mut wind = [0.0; 2];
        for &(i, w) in &cells {
            let (u, draw) = (layer.air.u[i], layer.draw[i]);
            wind[0] += w * (u[0] + draw[0]) * scale;
            wind[1] += w * (u[1] + draw[1]) * scale;
        }
        wind
    }

    /// One plume's amounts on one deck, and the cells that hold any.
    pub fn field(&self, id: PlumeId, layer: usize) -> Option<(&[f32], Rect)> {
        let field = self.get(id)?.fields.get(layer)?.as_ref()?;
        Some((&field.amount, field.bbox?))
    }

    /// Cells holding smoke from any plume on a deck.
    pub fn layer_bbox(&self, layer: usize) -> Option<Rect> {
        self.plumes
            .values()
            .filter_map(|p| p.fields.get(layer)?.as_ref()?.bbox)
            .reduce(Rect::union)
    }

    /// Total air mass on a deck. For tests of the lattice port.
    pub fn air_mass(&self, layer: usize) -> f32 {
        let l = &self.layers[layer];
        l.air.mass(&l.open)
    }

    /// Whether the air on a deck moved on the last step.
    pub fn air_moving(&self, layer: usize) -> bool {
        self.layers[layer].air.moving
    }
}

/// Whether a disc around `at` reaches into `rect`.
fn touches(rect: Rect, at: [f32; 2], radius: f32) -> bool {
    at[0] + radius >= rect.x0 as f32
        && at[0] - radius <= rect.x1 as f32
        && at[1] + radius >= rect.y0 as f32
        && at[1] - radius <= rect.y1 as f32
}

/// Lays every scrubber's draw: walking distance from its grille through open
/// cells (8-way, no cutting corners), then a flow down that distance's slope at
/// `scrubber_draw`, fading to nothing at `scrubber_reach`.
fn lay_draw(layers: &mut [Layer], vents: &[PlacedVent], p: &Params) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    // Distances in tenths of a cell, so the heap can order them.
    const STRAIGHT: u32 = 10;
    const DIAGONAL: u32 = 14;
    let reach = (p.scrubber_reach / p.cell * STRAIGHT as f32) as u32;
    let speed = p.scrubber_draw / (p.cell * p.step_hz);
    for (index, layer) in layers.iter_mut().enumerate() {
        layer.draw.fill([0.0; 2]);
        let (width, height) = (layer.spec.width, layer.spec.height);
        for vent in vents
            .iter()
            .filter(|v| v.layer == index && v.kind == VentKind::Scrubber)
        {
            let start = vent.at[1] as usize * width + vent.at[0] as usize;
            let mut distance = vec![u32::MAX; layer.open.len()];
            let mut reached = Vec::new();
            let mut queue = BinaryHeap::from([Reverse((0, start))]);
            distance[start] = 0;
            while let Some(Reverse((d, i))) = queue.pop() {
                if d > distance[i] {
                    continue;
                }
                reached.push(i);
                let (x, y) = ((i % width) as i64, (i / width) as i64);
                for (dx, dy) in [
                    (1, 0),
                    (-1, 0),
                    (0, 1),
                    (0, -1),
                    (1, 1),
                    (1, -1),
                    (-1, 1),
                    (-1, -1),
                ] {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= width as i64 || ny >= height as i64 {
                        continue;
                    }
                    let n = ny as usize * width + nx as usize;
                    let diagonal = dx != 0 && dy != 0;
                    if !layer.open[n]
                        || (diagonal
                            && !(layer.open[y as usize * width + nx as usize]
                                && layer.open[ny as usize * width + x as usize]))
                    {
                        continue;
                    }
                    let nd = d + if diagonal { DIAGONAL } else { STRAIGHT };
                    if nd < distance[n] && nd <= reach {
                        distance[n] = nd;
                        queue.push(Reverse((nd, n)));
                    }
                }
            }
            for i in reached {
                // Slope of the distance, treating unreached neighbours as level.
                let at = |n: usize| match distance[n] {
                    u32::MAX => distance[i],
                    d => d,
                } as f32;
                let gx = at(i + 1) - at(i - 1);
                let gy = at(i + width) - at(i - width);
                let length = gx.hypot(gy);
                if length <= 0.0 {
                    continue;
                }
                let k = speed * (1.0 - distance[i] as f32 / reach as f32) / length;
                layer.draw[i][0] -= gx * k;
                layer.draw[i][1] -= gy * k;
            }
        }
    }
}

/// Calls `visit(index, distance, dx, dy)` for every open cell whose centre lies
/// within `radius` of `at` and inside `rect`.
fn disc(
    layer: &Layer,
    rect: Rect,
    at: [f32; 2],
    radius: f32,
    mut visit: impl FnMut(usize, f32, f32, f32),
) {
    let width = layer.spec.width;
    let x0 = ((at[0] - radius).floor().max(rect.x0 as f32)) as usize;
    let y0 = ((at[1] - radius).floor().max(rect.y0 as f32)) as usize;
    let x1 = ((at[0] + radius).ceil() as usize + 1).min(rect.x1);
    let y1 = ((at[1] + radius).ceil() as usize + 1).min(rect.y1);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * width + x;
            if !layer.open[i] {
                continue;
            }
            let (dx, dy) = (x as f32 + 0.5 - at[0], y as f32 + 0.5 - at[1]);
            let distance = (dx * dx + dy * dy).sqrt();
            if distance <= radius {
                visit(i, distance, dx, dy);
            }
        }
    }
}

/// Pushes air outward from `at` (inward when `strength` is negative), and adds
/// air near the grille (removes it when `flow` is negative). The mass flow is
/// what makes a sustained draught; density is kept within 0.7..1.3 so a vent in
/// a sealed room cannot pump it without limit.
fn apply_force(layer: &mut Layer, rect: Rect, at: [f32; 2], radius: f32, strength: f32, flow: f32) {
    let mut cells = Vec::new();
    disc(layer, rect, at, radius, |i, distance, dx, dy| {
        cells.push((i, distance, dx, dy))
    });
    for (i, distance, dx, dy) in cells {
        let falloff = 1.0 - distance / radius.max(1e-3);
        if distance > 0.25 {
            let rho = layer.air.density(i);
            let s = strength * falloff * rho / distance;
            layer.air.push(i, dx * s, dy * s);
        }
        if distance <= 1.5 && flow > 0.0 && layer.air.density(i) < 1.3 {
            layer.air.scale_mass(i, 1.0 + flow);
        }
    }
}

/// Spreads `units` over the open cells of a disc around `at`, heavier at the
/// centre. False if there was nowhere open to put it.
fn emit_into(layer: &Layer, field: &mut Field, at: [f32; 2], radius: f32, units: f32) -> bool {
    let all = Rect {
        x0: 0,
        y0: 0,
        x1: layer.spec.width,
        y1: layer.spec.height,
    };
    let mut cells = Vec::new();
    let mut total = 0.0;
    disc(layer, all, at, radius + 0.5, |i, distance, _, _| {
        let weight = 1.0 - (distance / (radius + 1.0)).powi(2);
        total += weight;
        cells.push((i, weight));
    });
    if total <= 0.0 {
        return false;
    }
    for (i, weight) in cells {
        field.add(i, layer.spec.width, units * weight / total);
    }
    true
}

/// Filters smoke at every scrubber grille. Returns what it removed.
fn scrub<'a>(
    field: &mut Field,
    filtered: &mut BTreeMap<usize, f32>,
    width: usize,
    scrubbers: impl Iterator<Item = &'a PlacedVent>,
    radius: f32,
    rate: f32,
) -> f32 {
    let Some(bbox) = field.bbox else {
        return 0.0;
    };
    let mut removed = 0.0;
    for scrubber in scrubbers {
        if !touches(bbox, scrubber.at, radius) {
            continue;
        }
        let x0 = (scrubber.at[0] - radius).floor().max(bbox.x0 as f32) as usize;
        let y0 = (scrubber.at[1] - radius).floor().max(bbox.y0 as f32) as usize;
        let x1 = ((scrubber.at[0] + radius).ceil() as usize + 1).min(bbox.x1);
        let y1 = ((scrubber.at[1] + radius).ceil() as usize + 1).min(bbox.y1);
        let before = removed;
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = (
                    x as f32 + 0.5 - scrubber.at[0],
                    y as f32 + 0.5 - scrubber.at[1],
                );
                let distance = (dx * dx + dy * dy).sqrt();
                if distance > radius {
                    continue;
                }
                let i = y * width + x;
                let fraction = (rate * (1.0 - distance / radius)).min(1.0);
                removed += field.remove(i, field.amount[i] * fraction);
            }
        }
        if removed > before {
            *filtered.entry(scrubber.index).or_default() += removed - before;
        }
    }
    removed
}

/// A blast throws the smoke around it outward: each cell within `radius` moves
/// its smoke up to `shove` cells further from `at` (less toward the edge),
/// stopping short of any wall in the way. Pushing the lattice alone mostly
/// makes a sound wave that leaves the smoke where it was.
fn shove_out(layer: &Layer, field: &mut Field, at: [f32; 2], radius: f32, shove: f32) {
    let Some(bbox) = field.bbox else {
        return;
    };
    if shove <= 0.0 || !touches(bbox, at, radius) {
        return;
    }
    let width = layer.spec.width;
    let mut moves = Vec::new();
    disc(layer, bbox, at, radius, |i, distance, dx, dy| {
        if distance < 1e-3 || field.amount[i] <= 0.0 {
            return;
        }
        let reach = shove * (1.0 - distance / radius);
        let (nx, ny) = (dx / distance, dy / distance);
        let (cx, cy) = ((i % width) as f32 + 0.5, (i / width) as f32 + 0.5);
        let mut target = i;
        let mut travelled = 0.5;
        while travelled <= reach {
            let x = (cx + nx * travelled).floor();
            let y = (cy + ny * travelled).floor();
            if x < 0.0 || y < 0.0 || !layer.is_open(x as usize, y as usize) {
                break;
            }
            target = y as usize * width + x as usize;
            travelled += 0.5;
        }
        if target != i {
            moves.push((i, target));
        }
    });
    for (from, to) in moves {
        let units = field.amount[from];
        field.remove(from, units);
        field.add(to, width, units);
    }
}
