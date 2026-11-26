//! The Uthenn's style: not a city, a machine for turning a planet into
//! tungsten cubes, grown to a city's size. Every building's a part of it,
//! square and on the grid: furnaces, presses, hoppers, cube stores, halls the
//! cubes go through. No doors, windows, stairs or flags. Green where it's
//! still running, dark where the war's stopped it.
//!
//! - big: furnaces with a bay to back into, open presses, closed plant;
//!   double-size, halls to drive through.
//! - on legs: hoppers, to drive under.
//! - small: stacked cubes, waiting. Heaps: cubes spilled.

use glam::{Vec2, Vec3, Vec3Swizzles};

use super::skeleton::*;
use super::{Centerpiece, Style, civic};
use crate::map::ruins::Drift;
use crate::map::{Ambient, Map, OBox};
use crate::render::material::Material;
use crate::rng::Rng;

const TUNGSTEN: Vec3 = Vec3::new(0.2, 0.24, 0.3);
const SHELL: Vec3 = Vec3::new(0.44, 0.49, 0.46);
const DARK: Vec3 = Vec3::new(0.12, 0.15, 0.14);
const GREEN: Vec3 = Vec3::new(0.15, 0.9, 0.35);
const GROUND: Vec3 = Vec3::new(0.3, 0.32, 0.31);

pub(super) struct Uthenn;

impl Style for Uthenn {
    fn ground(&self) -> Vec3 {
        GROUND
    }

    fn road(&self) -> Vec3 {
        Vec3::splat(0.8)
    }

    fn stone(&self) -> civic::Stone {
        civic::Stone {
            wall: SHELL,
            mat: Material::Painted,
            trim: DARK,
            roof: TUNGSTEN,
            land: GROUND,
        }
    }

    fn civic(&self, map: &mut Map, lot: &Lot, kind: CivicKind, rng: &mut Rng) {
        civic::build(map, rng, lot, kind, self.stone());
    }

    fn hold_name(&self, piece: Centerpiece, _: LandmarkKind) -> &'static str {
        match piece {
            Centerpiece::Monument => "WORKS",
            Centerpiece::ShieldGenerator(..) => "GENERATOR",
        }
    }

    /// The Works: a hall with a way in on every side, a great press over
    /// its middle.
    fn landmark(&self, map: &mut Map, sk: &Skeleton, lm: &Landmark, rng: &mut Rng) -> Vec<Drift> {
        let g = sk.ground(lm.center);
        let mark = super::skeleton::Mark::of(map);
        hall(map, rng, lm.center, lm.radius, 17.0, 6.5);
        // The press: its head up in the roof, a cube hung under it.
        let c = lm.center;
        cube(map, c, 5.5, (12.5, 21.0), TUNGSTEN, true);
        cube(map, c, 6.2, (18.2, 19.0), DARK, false);
        seam(map, c, 5.56, (13.4, 13.9));
        cube(map, c, 3.0, (7.5, 12.5), TUNGSTEN * 1.5, true);
        for d in DIRS {
            let o = Vec2::new(d.x + d.y, d.y - d.x) * 8.4;
            cube(map, c + o, 1.2, (-0.5, 16.8), SHELL * 0.8, true);
        }
        map.sound(Ambient::Machine, Vec3::new(c.x, 9.0, c.y));
        mark.raise(map, g);
        Vec::new()
    }

    fn platform(&self, map: &mut Map, _sk: &Skeleton, p: &Platform, _rng: &mut Rng) {
        map.paving(p, &[], SHELL * 0.8);
    }

    fn street(&self, _: &mut Map, _: &Skeleton, _: &Street, _: &mut Rng) {}

    fn span(&self, _: &mut Map, _: &Skeleton, _: &Span, _: &mut Rng) {}

    fn lot(&self, map: &mut Map, sk: &Skeleton, lot: &Lot, rng: &mut Rng) -> Vec<Drift> {
        let (c, a) = (lot.at(), lot.reach() * 2.0);
        match lot.kind {
            LotKind::Big if a > 20.0 => hall(map, rng, c, a * 0.5 - 0.3, 11.0, 4.2),
            LotKind::Big => match rng.f32() {
                x if x < 0.36 => furnace(map, rng, c, a),
                x if x < 0.56 => press(map, rng, c, a),
                _ => plant(map, rng, c, a),
            },
            LotKind::Small => small(map, rng, c, a),
            LotKind::Raised => hopper(map, rng, c, a),
            LotKind::Rubble => {
                for _ in 0..7 {
                    let h = rng.range(0.4, 1.0);
                    let r = a * 0.5 - h;
                    let p = c + Vec2::new(rng.range(-r, r), rng.range(-r, r));
                    cube(map, p, h, (-0.2, h * 2.0 - 0.2), SHELL * 0.6, true);
                }
            }
            LotKind::Distant => {
                let up = 1 + (sk.out(c).max(0.0) / 45.0 * rng.range(0.0, 1.6)) as i32;
                for k in 0..up {
                    let half = a * 0.5 - 0.05 - 0.3 * (k % 2) as f32;
                    let y = k as f32 * a;
                    let y = (y - if k == 0 { 0.5 } else { 0.0 }, y + a);
                    cube(map, c, half, y, tint(rng), false);
                }
                if rng.chance(0.2) {
                    let y = a * rng.range(0.3, 0.7);
                    seam(map, c, a * 0.5 + 0.06, (y, y + 0.5));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn base(&self, map: &mut Map, sk: &Skeleton, side: usize, b: &Base, rng: &mut Rng) {
        map.staging_court(rng, side, b, sk.center(), SHELL);
    }

    fn edge(&self, map: &mut Map, _sk: &Skeleton, e: &Edge, rng: &mut Rng) {
        match e.kind {
            EdgeKind::Barricade => map.street_barricade(rng, e, SHELL * 0.7),
            EdgeKind::Blockade => {
                map.rubble_bank(rng, e.start, e.along, e.inward, (e.from, e.to), SHELL * 0.6)
            }
        }
    }

    fn deco(&self, _: &mut Map, _: &Skeleton, _: &Deco, _: &mut Rng) {}

    fn beyond(&self, map: &mut Map, sk: &Skeleton, _rng: &mut Rng) {
        map.skyline_ground(sk, GROUND);
    }

    fn finish(&self, _map: &mut Map) {}
}

fn tint(rng: &mut Rng) -> Vec3 {
    let c = if rng.chance(0.3) {
        SHELL * 0.8
    } else {
        TUNGSTEN * 1.2
    };
    c * rng.range(0.88, 1.1)
}

fn slab(map: &mut Map, c: Vec2, half: Vec2, y: (f32, f32), color: Vec3, solid: bool) {
    let mat = if color.y > 0.3 {
        Material::Painted
    } else {
        Material::Metal
    };
    map.oboxes.push(OBox {
        center: c,
        half,
        y0: y.0,
        y1: y.1,
        color,
        side_mat: mat,
        top_mat: mat,
        solid,
        ..OBox::default()
    });
}

fn cube(map: &mut Map, c: Vec2, half: f32, y: (f32, f32), color: Vec3, solid: bool) {
    slab(map, c, Vec2::splat(half), y, color, solid);
}

/// A lit line right round a cube.
fn seam(map: &mut Map, c: Vec2, half: f32, y: (f32, f32)) {
    cube(map, c, half, y, GREEN, false);
    let o = map.oboxes.last_mut().unwrap();
    (o.side_mat, o.top_mat) = (Material::Glow, Material::Glow);
}

/// The grid's four ways.
const DIRS: [Vec2; 4] = [Vec2::X, Vec2::Y, Vec2::NEG_X, Vec2::NEG_Y];

/// A lot's own frame: along `d`, and across it.
struct Frame {
    c: Vec2,
    d: Vec2,
}

impl Frame {
    fn new(rng: &mut Rng, c: Vec2) -> Frame {
        Frame {
            c,
            d: DIRS[rng.index(4)],
        }
    }

    fn at(&self, u: f32, v: f32) -> Vec2 {
        self.c + self.d * u + self.d.perp() * v
    }

    fn slab(&self, map: &mut Map, at: (f32, f32), half: (f32, f32), y: (f32, f32), color: Vec3) {
        let h = if self.d.x != 0.0 {
            Vec2::new(half.0, half.1)
        } else {
            Vec2::new(half.1, half.0)
        };
        slab(map, self.at(at.0, at.1), h, y, color, true);
    }

    fn lit(&self, map: &mut Map, at: (f32, f32), half: (f32, f32), y: (f32, f32)) {
        self.slab(map, at, half, y, GREEN);
        let o = map.oboxes.last_mut().unwrap();
        (o.side_mat, o.top_mat, o.solid) = (Material::Glow, Material::Glow, false);
    }
}

/// Walls round a floor, a way through in the middle of each, `door` each
/// side; a roof, open down its middle.
fn hall(map: &mut Map, rng: &mut Rng, c: Vec2, half: f32, h: f32, door: f32) {
    let wall = tint(rng);
    let t = 0.9;
    let lintel = h * 0.5;
    let running = rng.chance(0.6);
    for d in DIRS {
        let f = Frame { c, d };
        let run = (half - door) * 0.5;
        for e in [-1.0f32, 1.0] {
            // (Shorter one way than the other, to meet at the corners.)
            let cut = if d.x != 0.0 { t } else { 0.0 };
            f.slab(
                map,
                (half - t, e * (door + run - cut)),
                (t, run - cut),
                (-0.5, h),
                wall,
            );
            f.slab(
                map,
                (half - t * 0.8, e * (door + 0.6)),
                (t, 0.6),
                (-0.5, lintel + 1.6),
                DARK,
            );
        }
        f.slab(
            map,
            (half - t * 1.1, 0.0),
            (t * 0.8, door),
            (lintel, h - 0.2),
            wall * 0.9,
        );
        if running {
            f.lit(
                map,
                (half - 0.25, 0.0),
                (0.1, door * 0.8),
                (lintel + 0.4, lintel + 0.8),
            );
        }
    }
    let f = Frame::new(rng, c);
    let gap = half * 0.3;
    let wide = (half - gap) * 0.5;
    for e in [-1.0f32, 1.0] {
        f.slab(
            map,
            (0.0, e * (gap + wide)),
            (half - 0.2, wide - 0.2),
            (h - 0.1, h + 0.9),
            TUNGSTEN,
        );
        // What the cubes ride along, overhead.
        f.slab(
            map,
            (0.0, e * gap * 0.8),
            (half - 1.0, 0.4),
            (h - 2.2, h - 1.4),
            DARK,
        );
        for k in [-0.5f32, 0.1, 0.6] {
            if rng.chance(0.7) {
                let y = (h - 4.0, h - 2.2);
                f.slab(
                    map,
                    (half * k, e * gap * 0.8),
                    (0.9, 0.9),
                    y,
                    TUNGSTEN * 1.5,
                );
            }
        }
    }
    // Cubes on the floor, off the ways through.
    let r = (door + half) * 0.5;
    for (u, v) in [(r, r), (r, -r), (-r, r), (-r, -r)] {
        if rng.chance(0.7) {
            let s = (half - door) * rng.range(0.16, 0.24);
            f.slab(map, (u, v), (s, s), (-0.2, s * 2.0), TUNGSTEN * 1.4);
        }
    }
    map.sound(Ambient::Machine, Vec3::new(c.x, h * 0.6, c.y));
}

/// A furnace: a bay between two arms, the fire at the back of it, a stack
/// over that.
fn furnace(map: &mut Map, rng: &mut Rng, c: Vec2, a: f32) {
    let f = Frame::new(rng, c);
    let h = a * 0.5 - 0.1;
    let color = tint(rng);
    let tall = rng.range(8.0, 11.0);
    f.slab(map, (-h * 0.5, 0.0), (h * 0.5, h), (-0.5, tall), color);
    for e in [-1.0f32, 1.0] {
        f.slab(
            map,
            (h * 0.5 - 0.1, e * (h - 1.7)),
            (h * 0.5 - 0.1, 1.6),
            (-0.5, tall * 0.6),
            color * 0.9,
        );
        f.slab(
            map,
            (h * 0.5, e * (h - 1.7)),
            (h * 0.5 + 0.02, 0.5),
            (tall * 0.6 - 0.1, tall * 0.6 + 0.5),
            DARK,
        );
    }
    let lit = rng.chance(0.65);
    if lit {
        f.lit(map, (0.04, 0.0), (0.06, 2.6), (0.6, 3.8));
        map.sound(Ambient::Furnace, f.at(1.0, 0.0).extend(2.0).xzy());
        map.lights.push(light(f.at(1.6, 0.0), 2.4));
    } else {
        f.slab(map, (0.02, 0.0), (0.06, 2.6), (0.6, 3.8), DARK);
    }
    f.slab(map, (0.1, 0.0), (0.3, 3.2), (4.0, 4.9), DARK);
    let r = rng.range(1.5, 2.2);
    let up = tall + rng.range(6.0, 13.0);
    f.slab(map, (-h * 0.5, 0.0), (r, r), (tall - 0.3, up), DARK * 1.6);
    f.slab(
        map,
        (-h * 0.5, 0.0),
        (r + 0.25, r + 0.25),
        (up - 1.2, up + 0.1),
        TUNGSTEN,
    );
    if lit {
        seam(map, f.at(-h * 0.5, 0.0), r + 0.06, (up - 2.4, up - 2.0));
    }
}

/// A press in the open: its head on four posts over a block, with room to
/// drive through round it.
fn press(map: &mut Map, rng: &mut Rng, c: Vec2, a: f32) {
    let f = Frame { c, d: Vec2::X };
    let h = a * 0.5 - 0.1;
    for (u, v) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        f.slab(
            map,
            (u * (h - 0.9), v * (h - 0.9)),
            (0.8, 0.8),
            (-0.5, 9.2),
            DARK * 1.6,
        );
    }
    f.slab(map, (0.0, 0.0), (h, h), (9.0, 12.0), tint(rng));
    f.slab(map, (0.0, 0.0), (3.0, 3.0), (11.8, 14.5), DARK * 1.5);
    f.slab(map, (0.0, 0.0), (1.4, 1.4), (6.4, 9.1), SHELL);
    f.slab(map, (0.0, 0.0), (2.0, 2.0), (5.2, 6.5), TUNGSTEN);
    f.slab(map, (0.0, 0.0), (1.5, 1.5), (-0.5, 0.9), TUNGSTEN * 1.4);
    if rng.chance(0.6) {
        seam(map, c, h + 0.06, (9.6, 10.0));
        map.sound(Ambient::Machine, Vec3::new(c.x, 6.0, c.y));
    }
}

/// Closed plant: a hard block to fight round, a ledge for cover, its roof
/// full of the works.
fn plant(map: &mut Map, rng: &mut Rng, c: Vec2, a: f32) {
    let f = Frame::new(rng, c);
    let h = a * 0.5 - 0.1;
    let tall = rng.range(6.0, 15.0);
    let color = tint(rng);
    f.slab(map, (0.0, 0.0), (h, h), (-0.5, 1.4), DARK * 1.4);
    f.slab(map, (-0.6, 0.0), (h - 0.8, h - 0.3), (1.2, tall), color);
    // Ribs, and a duct down the front.
    for k in -1..=1 {
        f.slab(
            map,
            (-0.6, k as f32 * h * 0.62),
            (h - 0.66, 0.45),
            (1.3, tall + 0.5),
            color * 0.8,
        );
    }
    let duct = rng.range(-0.3, 0.3) * h;
    f.slab(
        map,
        (h - 0.9, duct),
        (0.7, 0.8),
        (1.3, tall * 0.75),
        TUNGSTEN * 1.3,
    );
    for k in 0..rng.int(1, 3) {
        let s = rng.range(0.9, 1.9);
        let at = (-h * 0.5 + k as f32 * h * 0.45, rng.range(-0.5, 0.5) * h);
        f.slab(
            map,
            at,
            (s, s),
            (tall - 0.2, tall + s * rng.range(0.8, 2.0)),
            DARK * 1.7,
        );
    }
    if rng.chance(0.4) {
        f.lit(
            map,
            (h - 1.38, 0.0),
            (0.05, h * 0.7),
            (tall * 0.82, tall * 0.82 + 0.35),
        );
    }
}

/// A hopper on legs, its spout over a way through.
fn hopper(map: &mut Map, rng: &mut Rng, c: Vec2, a: f32) {
    let f = Frame { c, d: Vec2::X };
    let h = a * 0.5 - 0.1;
    let color = tint(rng);
    let tall = rng.range(11.0, 14.0);
    for (u, v) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
        f.slab(
            map,
            (u * (h - 0.8), v * (h - 0.8)),
            (0.7, 0.7),
            (-0.5, 7.2),
            DARK * 1.6,
        );
    }
    f.slab(map, (0.0, 0.0), (h, h), (7.0, tall), color);
    f.slab(
        map,
        (0.0, 0.0),
        (h * 0.66, h * 0.66),
        (6.1, 7.1),
        color * 0.85,
    );
    f.slab(
        map,
        (0.0, 0.0),
        (h * 0.36, h * 0.36),
        (5.3, 6.2),
        color * 0.7,
    );
    f.slab(
        map,
        (0.0, 0.0),
        (h + 0.15, h + 0.15),
        (tall - 0.9, tall + 0.1),
        DARK,
    );
    if rng.chance(0.5) {
        f.lit(map, (0.0, 0.0), (h * 0.22, h * 0.22), (5.22, 5.4));
        map.lights.push(light(c, 4.6));
    }
}

/// Green light from a running part.
fn light(p: Vec2, y: f32) -> crate::render::PointLight {
    crate::render::PointLight {
        pos: Vec3::new(p.x, y, p.y),
        color: GREEN * 5.0,
        radius: 13.0,
    }
}

/// A cut cell's cube: one or two high.
fn small(map: &mut Map, rng: &mut Rng, c: Vec2, a: f32) {
    let n = rng.int(1, 3);
    for k in 0..n {
        let y = k as f32 * a;
        let half = a * 0.5 - 0.06 * k as f32;
        let foot = if k == 0 { -0.5 } else { y };
        cube(map, c, half, (foot, y + a), tint(rng), true);
        if rng.chance(0.25) {
            let m = y + a * 0.5;
            seam(map, c, half + 0.06, (m - 0.12, m + 0.12));
        }
    }
}
