//! Free-form shapes drawn onto a map, with plain unseen boxes to collide
//! with.

use std::f32::consts::{FRAC_PI_4, TAU};

use glam::{Vec2, Vec3, Vec4};

use crate::map::{Map, OBox};
use crate::render::material::Material;

#[derive(Clone, Copy)]
pub struct Skin(pub Vec3, pub Material);

impl Skin {
    fn v(self) -> Vec4 {
        self.0.extend(self.1 as u32 as f32)
    }

    pub fn times(self, k: f32) -> Skin {
        Skin(self.0 * k, self.1)
    }
}

/// Draws in a footprint's frame, or the world's.
pub struct Kit<'a> {
    pub map: &'a mut Map,
    pub c: Vec2,
    pub ax: Vec2,
    pub az: Vec2,
    pub yaw: f32,
}

impl<'a> Kit<'a> {
    pub fn on(map: &'a mut Map, f: &OBox) -> Kit<'a> {
        let (ax, az) = f.axes();
        Kit {
            map,
            c: f.center,
            ax,
            az,
            yaw: f.yaw,
        }
    }

    pub fn world(map: &'a mut Map) -> Kit<'a> {
        Kit::on(map, &OBox::default())
    }

    pub fn at(&self, x: f32, z: f32) -> Vec2 {
        self.c + self.ax * x + self.az * z
    }

    fn p(&self, v: Vec3) -> Vec3 {
        let q = self.at(v.x, v.z);
        Vec3::new(q.x, v.y, q.y)
    }

    fn face(&mut self, p: [Vec3; 3], inside: Vec3, s: Skin) {
        let p = p.map(|q| self.p(q));
        let inside = self.p(inside);
        self.map.sculpted.facet(p, inside, s.v());
    }

    fn quad(&mut self, p: [Vec3; 4], inside: Vec3, s: Skin) {
        self.face([p[0], p[1], p[2]], inside, s);
        self.face([p[0], p[2], p[3]], inside, s);
    }

    /// A column on a convex outline, its top edge cut back by `bevel`.
    pub fn prism(&mut self, pts: &[Vec2], y: (f32, f32), bevel: f32, s: Skin, top: Skin) {
        let n = pts.len();
        let mid = pts.iter().copied().sum::<Vec2>() / n as f32;
        let inside = Vec3::new(mid.x, (y.0 + y.1) * 0.5, mid.y);
        let lift = |p: Vec2, h: f32| Vec3::new(p.x, h, p.y);
        let inner: Vec<Vec2> = pts
            .iter()
            .map(|&p| p - (p - mid).normalize_or_zero() * bevel)
            .collect();
        for k in 0..n {
            let j = (k + 1) % n;
            let (a, b) = (pts[k], pts[j]);
            let h = y.1 - bevel;
            self.quad(
                [lift(a, y.0), lift(b, y.0), lift(b, h), lift(a, h)],
                inside,
                s,
            );
            let (c, d) = (inner[k], inner[j]);
            if bevel > 0.0 {
                self.quad(
                    [lift(a, h), lift(b, h), lift(d, y.1), lift(c, y.1)],
                    inside,
                    s.times(1.25),
                );
            }
            self.face([lift(mid, y.1), lift(c, y.1), lift(d, y.1)], inside, top);
            if y.0 > 0.3 {
                self.face([lift(mid, y.0), lift(a, y.0), lift(b, y.0)], inside, s);
            }
        }
    }

    /// A box with its corners cut.
    pub fn block(&mut self, at: Vec2, half: Vec2, y: (f32, f32), bevel: f32, s: Skin) {
        let c = bevel.max(0.02);
        let pts: Vec<Vec2> = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)]
            .iter()
            .enumerate()
            .flat_map(|(k, &(x, z))| {
                let corner = Vec2::new(x * half.x, z * half.y);
                let a = corner - Vec2::new(x * c, 0.0);
                let b = corner - Vec2::new(0.0, z * c);
                if k % 2 == 0 { [b, a] } else { [a, b] }
            })
            .map(|p| p + at)
            .collect();
        self.prism(&pts, y, bevel, s, s);
    }

    pub fn drum(&mut self, at: Vec2, r: f32, y: (f32, f32), bevel: f32, s: Skin, top: Skin) {
        let n = 24;
        let pts: Vec<Vec2> = (0..n)
            .map(|k| at + Vec2::from_angle(k as f32 / n as f32 * TAU) * r)
            .collect();
        self.prism(&pts, y, bevel, s, top);
    }

    /// A flat strip swept along `pts`, `w` each way along `side`, `t` thick
    /// each way.
    pub fn sweep(&mut self, pts: &[Vec3], side: Vec3, w: f32, t: f32, s: Skin) {
        let n = pts.len();
        let up = |k: usize| {
            let a = pts[k.saturating_sub(1)];
            let b = pts[(k + 1).min(n - 1)];
            (b - a).cross(side).normalize_or_zero()
        };
        for k in 0..n - 1 {
            let (u, v) = (up(k), up(k + 1));
            let (a, b) = (pts[k], pts[k + 1]);
            let mid = (a + b) * 0.5;
            let ring = |p: Vec3, u: Vec3| {
                [
                    p + side * w + u * t,
                    p - side * w + u * t,
                    p - side * w - u * t,
                    p + side * w - u * t,
                ]
            };
            let (p, q) = (ring(a, u), ring(b, v));
            for e in 0..4 {
                let f = (e + 1) % 4;
                self.quad([p[e], p[f], q[f], q[e]], mid, s);
            }
            if k == 0 {
                self.quad(p, mid, s);
            }
            if k == n - 2 {
                self.quad(q, mid, s);
            }
        }
    }

    /// A strip painted on the ground, `half` each side of `pts`.
    pub fn ribbon(&mut self, pts: &[Vec2], half: f32, y: f32, s: Skin) {
        let n = pts.len();
        let side = |k: usize| {
            let d = |i: usize| (pts[i + 1] - pts[i]).normalize_or_zero();
            let (a, b) = (d(k.saturating_sub(1).min(n - 2)), d(k.min(n - 2)));
            let m = (a + b).normalize_or(a).perp();
            m / m.dot(a.perp()).max(0.5)
        };
        let lift = |p: Vec2| Vec3::new(p.x, y, p.y);
        for k in 0..n - 1 {
            let (u, v) = (side(k) * half, side(k + 1) * half);
            let q = [pts[k] - u, pts[k] + u, pts[k + 1] + v, pts[k + 1] - v].map(lift);
            let under = lift((pts[k] + pts[k + 1]) * 0.5) - Vec3::Y;
            self.quad(q, under, s);
        }
    }

    /// A ring painted on the ground.
    pub fn pad(&mut self, at: Vec2, r: f32, hole: f32, y: f32, s: Skin) {
        let n = 16;
        for k in 0..n {
            let e = |k: i32| Vec2::from_angle(k as f32 / n as f32 * TAU);
            let lift = |p: Vec2| Vec3::new(p.x, y, p.y);
            let (a, b) = (e(k), e(k + 1));
            let q = [a * hole, a * r, b * r, b * hole].map(|p| lift(at + p));
            self.quad(q, lift(at) - Vec3::Y, s);
        }
    }

    /// Something to collide with, not drawn.
    pub fn hide(&mut self, at: Vec2, half: Vec2, turn: f32, y: (f32, f32)) {
        let center = self.at(at.x, at.y);
        self.map.oboxes.push(OBox {
            center,
            yaw: self.yaw + turn,
            half,
            y0: y.0,
            y1: y.1,
            hidden: true,
            solid: true,
            side_mat: Material::Metal,
            top_mat: Material::Metal,
            ..OBox::default()
        });
    }

    pub fn hide_drum(&mut self, at: Vec2, r: f32, y: (f32, f32)) {
        let half = Vec2::new(r * 0.924, r * 0.383);
        for k in 0..4 {
            self.hide(at, half, k as f32 * FRAC_PI_4, y);
        }
    }

    /// A block, drawn and solid.
    pub fn solid(&mut self, at: Vec2, half: Vec2, y: (f32, f32), bevel: f32, s: Skin) {
        self.block(at, half, y, bevel, s);
        let foot = if y.0 < 0.1 { -0.5 } else { y.0 };
        self.hide(at, half, 0.0, (foot, y.1));
    }
}
