//! Shapes that drip. A body and its drips run into each other, as liquids do.

use std::ops::Range;

use super::layout::Rect;

#[derive(Debug, Clone, Copy)]
pub struct Drip {
    pub x: f32,
    /// The center of the bead at its tip.
    pub end: f32,
    pub radius: f32,
}

#[derive(Debug, Clone)]
pub struct Goo {
    body: Rect,
    radius: f32,
    /// How far apart parts start to fuse.
    fuse: f32,
    drips: Vec<Drip>,
}

/// A fixed number from 0 to 1 for each `seed`, so nothing moves between paints.
pub fn jitter(seed: u32) -> f32 {
    let mixed = (seed ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(0xc2b2_ae35);
    ((mixed ^ (mixed >> 16)) & 0xffff) as f32 / 65535.0
}

impl Goo {
    pub fn new(body: Rect, radius: f32, fuse: f32) -> Self {
        Self { body, radius: radius.min(body.w / 2.0).min(body.h / 2.0), fuse, drips: Vec::new() }
    }

    /// Adds a drip that hangs `length` below the body.
    pub fn drip(&mut self, x: f32, length: f32, radius: f32) {
        self.drips.push(Drip { x, end: self.body.y + self.body.h + length, radius });
    }

    /// Everywhere this can draw.
    pub fn bounds(&self) -> Rect {
        let b = self.body;
        let bottom = self.drips.iter().map(|drip| drip.end + drip.radius).fold(b.y + b.h, f32::max) + self.fuse;
        Rect::new(b.x - self.fuse, b.y - 1.0, b.w + 2.0 * self.fuse, bottom - b.y + 1.0)
    }

    /// The drips close enough to matter in the column at `x`.
    pub fn near(&self, x: f32, out: &mut Vec<Drip>) {
        out.clear();
        out.extend(self.drips.iter().filter(|drip| (x - drip.x).abs() < drip.radius + self.fuse + 1.0));
    }

    /// Where the column at `x` is solid, as drips only ever add, and how far down it can reach at all.
    pub fn span(&self, x: f32, near: &[Drip]) -> (Range<f32>, f32) {
        let b = self.body;
        let from_side = (x - b.x).min(b.x + b.w - x);
        // Off the straight part of the edge, only the middle is sure to be solid.
        let inset = if from_side >= self.radius { 1.0 } else { self.radius };
        let solid = if from_side >= 1.0 { b.y + inset..b.y + b.h - inset } else { 0.0..0.0 };
        let reach = near.iter().map(|drip| drip.end + drip.radius + self.fuse).fold(b.y + b.h + 1.0, f32::max);
        (solid, reach)
    }

    /// The signed distance to the edge, given the drips `near` this column.
    pub fn distance(&self, x: f32, y: f32, near: &[Drip]) -> f32 {
        let b = self.body;
        let dx = (x - b.x - b.w / 2.0).abs() - (b.w / 2.0 - self.radius);
        let dy = (y - b.y - b.h / 2.0).abs() - (b.h / 2.0 - self.radius);
        let corner = if dx > 0.0 && dy > 0.0 { (dx * dx + dy * dy).sqrt() } else { dx.max(dy) };
        let mut distance = corner - self.radius;
        let bottom = b.y + b.h;
        for drip in near {
            let top = bottom - drip.radius;
            if y < top - drip.radius - self.fuse {
                continue;
            }
            let across = x - drip.x;
            let along = y - y.clamp(top.min(drip.end), drip.end);
            let neck = (across * across + along * along).sqrt() - drip.radius * 0.6;
            let down = y - drip.end;
            let bead = (across * across + down * down).sqrt() - drip.radius;
            distance = fused(distance, neck.min(bead), self.fuse);
        }
        distance
    }
}

/// A minimum that rounds off where the two meet.
fn fused(a: f32, b: f32, within: f32) -> f32 {
    let overlap = (within - (a - b).abs()).max(0.0) / within;
    a.min(b) - overlap * overlap * within / 4.0
}
