//! The Uthenn's style: they don't build cities, they build one machine, and
//! it's a circuit board the size of a city. Parts soldered to it (see
//! `board`), traces of copper between them, green where it's still live.

mod kit;

use std::f32::consts::{PI, TAU};

use glam::{Vec2, Vec3};

use self::kit::{Kit, Skin};
use super::board::{CPU, Part};
use super::skeleton::*;
use super::{Centerpiece, Style, civic};
use crate::map::ruins::Drift;
use crate::map::{Ambient, Map, OBox};
use crate::render::PointLight;
use crate::render::material::Material;
use crate::rng::Rng;

const BOARD: Vec3 = Vec3::new(0.035, 0.085, 0.06);
const EPOXY: Skin = Skin(Vec3::new(0.06, 0.062, 0.07), Material::Carbon);
const BARE: Skin = Skin(Vec3::new(0.11, 0.115, 0.125), Material::Plain);
const COPPER: Skin = Skin(Vec3::new(0.72, 0.36, 0.14), Material::Metal);
const GOLD: Skin = Skin(Vec3::new(0.85, 0.6, 0.2), Material::Metal);
const TIN: Skin = Skin(Vec3::new(0.62, 0.64, 0.66), Material::Metal);
const LIVE: Skin = Skin(Vec3::new(0.15, 0.9, 0.35), Material::Glow);
const INK: Skin = Skin(Vec3::new(0.75, 0.77, 0.74), Material::Plain);
/// How high what's printed on the board stands off it.
const PRINT: f32 = 0.05;

pub(super) struct Uthenn;

impl Style for Uthenn {
    fn ground(&self) -> Vec3 {
        BOARD
    }

    fn road(&self) -> Vec3 {
        Vec3::splat(0.72)
    }

    fn stone(&self) -> civic::Stone {
        civic::Stone {
            wall: EPOXY.0,
            mat: EPOXY.1,
            trim: GOLD.0,
            roof: BARE.0,
            land: BOARD,
        }
    }

    fn civic(&self, map: &mut Map, lot: &Lot, kind: CivicKind, rng: &mut Rng) {
        civic::build(map, rng, lot, kind, self.stone());
    }

    fn hold_name(&self, piece: Centerpiece, _: LandmarkKind) -> &'static str {
        match piece {
            Centerpiece::Monument => "CORE",
            Centerpiece::ShieldGenerator(..) => "GENERATOR",
        }
    }

    fn landmark(&self, map: &mut Map, _sk: &Skeleton, lm: &Landmark, _: &mut Rng) -> Vec<Drift> {
        processor(map, lm.center);
        Vec::new()
    }

    fn platform(&self, _: &mut Map, _: &Skeleton, _: &Platform, _: &mut Rng) {}

    /// A bus's run: its traces side by side, some live, pads down its sides.
    fn street(&self, map: &mut Map, sk: &Skeleton, s: &Street, rng: &mut Rng) {
        // (Drawn whole, from its first run.)
        let Some(k) = sk
            .streets
            .iter()
            .position(|t| t.from == s.from && t.to == s.to)
        else {
            return;
        };
        if k % 3 != 0 || k + 2 >= sk.streets.len() {
            return;
        }
        let line = [s.from, s.to, sk.streets[k + 1].to, sk.streets[k + 2].to];
        let live = rng.int(0, 4);
        let mut kit = Kit::world(map);
        for t in 0..5 {
            let off = (t as f32 - 2.0) * 2.7;
            let pts = offset(&line, off);
            let skin = if t == live { LIVE.times(0.5) } else { COPPER };
            kit.ribbon(&pts, if t == live { 0.28 } else { 0.62 }, PRINT, skin);
        }
    }

    fn span(&self, _: &mut Map, _: &Skeleton, _: &Span, _: &mut Rng) {}

    fn lot(&self, map: &mut Map, sk: &Skeleton, lot: &Lot, rng: &mut Rng) -> Vec<Drift> {
        if let LotKind::Board(p) = lot.kind {
            part(map, &lot.footprint, p);
            fan_out(map, sk, lot, p, rng);
        }
        Vec::new()
    }

    fn base(&self, map: &mut Map, sk: &Skeleton, side: usize, b: &Base, rng: &mut Rng) {
        map.staging_court(rng, side, b, sk.center(), BARE.0 * 2.0);
    }

    fn edge(&self, map: &mut Map, _sk: &Skeleton, e: &Edge, rng: &mut Rng) {
        match e.kind {
            EdgeKind::Barricade => map.street_barricade(rng, e, BARE.0 * 1.6),
            EdgeKind::Blockade => map.rubble_bank(
                rng,
                e.start,
                e.along,
                e.inward,
                (e.from, e.to),
                BARE.0 * 1.5,
            ),
        }
    }

    fn deco(&self, _: &mut Map, _: &Skeleton, _: &Deco, _: &mut Rng) {}

    fn beyond(&self, map: &mut Map, sk: &Skeleton, rng: &mut Rng) {
        traces(map, sk, rng);
        map.skyline_ground(sk, BOARD);
    }

    fn finish(&self, map: &mut Map) {
        for t in [&mut map.terrain, &mut map.scenery_terrain] {
            if let Some(t) = t {
                t.material = Material::Plain;
            }
        }
        // Nothing's blown onto it: it's kept clean.
        let a = &mut map.atmosphere;
        a.settle = BOARD;
        a.blowing_sand = 0.0;
        a.dust = Vec3::new(0.2, 0.26, 0.23);
        a.ground_color = Vec3::new(0.09, 0.13, 0.11);
        a.sky_horizon = Vec3::new(0.42, 0.5, 0.47);
        a.sky_zenith = Vec3::new(0.16, 0.23, 0.25);
    }
}

/// `line` moved sideways by `off`, its bends kept parallel.
fn offset(line: &[Vec2], off: f32) -> Vec<Vec2> {
    let n = line.len();
    (0..n)
        .map(|k| {
            let d = |i: usize| (line[i + 1] - line[i]).normalize();
            let (a, b) = (d(k.saturating_sub(1).min(n - 2)), d(k.min(n - 2)));
            let m = (a + b).normalize().perp();
            line[k] + m * off / m.dot(a.perp())
        })
        .collect()
}

/// Fine traces over the bare board, in bundles that bend together.
fn traces(map: &mut Map, sk: &Skeleton, rng: &mut Rng) {
    let mut taken: Vec<Vec2> = Vec::new();
    for _ in 0..1600 {
        let a = Vec2::new(rng.range(-40.0, 1.0), rng.range(-40.0, 1.0));
        let a = a.abs() / 40.0 * (sk.size + 80.0) - 40.0;
        let d = WAYS[rng.index(4)];
        let n = d.perp() * if rng.chance(0.5) { 1.0 } else { -1.0 };
        let (u, v, w) = (
            rng.range(5.0, 26.0),
            rng.range(3.0, 14.0),
            rng.range(4.0, 26.0),
        );
        let line = [
            a,
            a + d * u,
            a + d * (u + v) + n * v,
            a + d * (u + v + w) + n * v,
        ];
        let lines = rng.int(2, 6);
        let wide = lines as f32 * 0.55 + 0.6;
        let pts: Vec<Vec2> = line
            .windows(2)
            .flat_map(|l| (0..8).map(move |k| l[0].lerp(l[1], k as f32 / 7.0)))
            .collect();
        let clear = pts.iter().all(|&p| {
            sk.streets.iter().all(|s| s.distance(p) > s.half + wide)
                && sk.off_plazas(p) > wide
                && sk.bases.iter().all(|b| !b.contains(p, wide + 1.0))
                && taken.iter().all(|q| q.distance(p) > wide + 4.0)
                && sk.lots.iter().all(|l| l.footprint.distance(p) > wide + 3.4)
        });
        if !clear {
            continue;
        }
        taken.extend(&pts);
        let mut kit = Kit::world(map);
        let live = rng.chance(0.12);
        for k in 0..lines {
            let off = (k as f32 - (lines - 1) as f32 * 0.5) * 1.1;
            let l = offset(&line, off);
            let s = if live && k == 0 {
                LIVE.times(0.4)
            } else {
                COPPER.times(0.6)
            };
            kit.ribbon(&l, 0.2, PRINT, s);
            for (p, d) in [(l[0], -d), (l[3], d)] {
                kit.pad(p + d * 0.4, 0.5, 0.2, PRINT, GOLD.times(0.8));
            }
        }
    }
}

/// Short traces off a part, each to a pad, where nothing's in the way.
fn fan_out(map: &mut Map, sk: &Skeleton, lot: &Lot, part: Part, rng: &mut Rng) {
    let f = &lot.footprint;
    let (ax, az) = f.axes();
    let step = match part {
        Part::Chip | Part::Dip => 3.2,
        Part::Small | Part::Can => 2.6,
        _ => 5.0,
    };
    for (d, n, reach, wide) in [
        (ax, az, f.half.x, f.half.y),
        (-ax, az, f.half.x, f.half.y),
        (az, ax, f.half.y, f.half.x),
        (-az, ax, f.half.y, f.half.x),
    ] {
        let turn = if rng.chance(0.5) { 1.0 } else { -1.0 };
        let count = (wide * 2.0 / step) as i32;
        for k in 0..count {
            if rng.chance(0.25) {
                continue;
            }
            let v = (k as f32 + 0.5) * step - wide;
            let a = f.center + d * (reach + 0.2) + n * v;
            let b = a + d * 1.3;
            let c = b + (d + n * turn) * 1.1;
            let clear = [a, b, c, c + d].iter().all(|&p| {
                sk.streets.iter().all(|s| s.distance(p) > s.half + 1.0)
                    && sk.off_plazas(p) > 1.0
                    && sk.bases.iter().all(|b| !b.contains(p, 2.0))
                    && sk
                        .lots
                        .iter()
                        .all(|l| l.at() == lot.at() || l.footprint.distance(p) > 2.9)
            });
            if clear {
                let mut kit = Kit::world(map);
                kit.ribbon(&[a, b, c], 0.22, PRINT, COPPER.times(0.8));
                kit.pad(c + d * 0.5, 0.6, 0.25, PRINT, GOLD);
            }
        }
    }
}

/// Builds a part on its footprint: the same every time.
pub fn part(map: &mut Map, f: &OBox, part: Part) {
    let seed = (f.center.x.to_bits() as u64) << 32 | f.center.y.to_bits() as u64;
    let mut rng = Rng::new(seed);
    let rng = &mut rng;
    match part {
        Part::Daughter => daughter(map, rng, f),
        Part::Riser => riser(map, rng, f),
        Part::Chip => chip(map, rng, f),
        Part::Dip => dip(map, rng, f),
        Part::Memory => memory(map, rng, f),
        Part::Capacitor => capacitor(map, rng, f),
        Part::Coil => coil(map, rng, f),
        Part::Fins => fins(map, rng, f),
        Part::Can => can(map, f),
        Part::Small => small(map, rng, f),
    }
}

/// A bent leg: out from a body at height `h`, down to a foot on the board.
/// `at` where it leaves the body, along `d`, `out` long.
fn leg(kit: &mut Kit, at: Vec2, d: Vec2, out: f32, h: f32, w: f32) {
    let p = |u: f32, y: f32| Vec3::new(at.x + d.x * u, y, at.y + d.y * u);
    let side = Vec3::new(-d.y, 0.0, d.x);
    let t = w * 0.2;
    let pts = [
        p(-0.3, h),
        p(out * 0.22, h),
        p(out * 0.36, h - w * 0.35),
        p(out * 0.52, t + w * 0.4),
        p(out * 0.64, t + 0.02),
        p(out, t + 0.02),
    ];
    kit.sweep(&pts, side, w * 0.5, t, TIN);
    let m = at + d * out * 0.4;
    let half = (d.abs() * out * 0.17) + d.perp().abs() * w * 0.5;
    kit.hide(m, half, 0.0, (-0.3, h));
}

const WAYS: [Vec2; 4] = [Vec2::X, Vec2::Y, Vec2::NEG_X, Vec2::NEG_Y];

/// The processor: four cores round a court, a great fan over it.
fn processor(map: &mut Map, c: Vec2) {
    let f = OBox {
        center: c,
        ..OBox::default()
    };
    let mut kit = Kit::on(map, &f);
    let (lane, court) = (7.0, 19.0);
    let h = 11.0;
    for (x, z) in [(1.0f32, 1.0f32), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
        // A square with its inner corner cut off for the court.
        let q = |u: f32, v: f32| Vec2::new(x * u, z * v);
        let pts = [
            q(court, lane),
            q(CPU, lane),
            q(CPU, CPU - 4.0),
            q(CPU - 4.0, CPU),
            q(lane, CPU),
            q(lane, court),
        ];
        kit.prism(&pts, (0.0, h), 0.8, EPOXY, BARE);
        // Its lid, in metal.
        let lid: Vec<Vec2> = [
            (court + 3.0, lane + 4.5),
            (CPU - 4.5, lane + 4.5),
            (CPU - 4.5, CPU - 6.5),
            (CPU - 6.5, CPU - 4.5),
            (lane + 4.5, CPU - 4.5),
            (lane + 4.5, court + 3.0),
        ]
        .iter()
        .map(|&(u, v)| q(u, v))
        .collect();
        kit.prism(
            &lid,
            (h - 0.05, h + 1.6),
            0.5,
            TIN.times(0.8),
            TIN.times(0.7),
        );
        // To collide with: two boxes, and one across the cut corner.
        let side = (CPU + court) * 0.5;
        let long = (CPU - court) * 0.5;
        let wide = (CPU - lane) * 0.5;
        kit.hide(q(side, lane + wide), Vec2::new(long, wide), 0.0, (-0.5, h));
        let half = Vec2::new((court - lane) * 0.5, long);
        kit.hide(q((court + lane) * 0.5, side), half, 0.0, (-0.5, h));
        let cut = (court + lane) * 0.5 + 1.8;
        kit.hide(
            q(cut, cut),
            Vec2::new(8.4, 2.5),
            PI / 4.0 * x * z,
            (-0.5, h),
        );
        // A live line round it, over the lanes.
        for (at, half) in [
            (
                q(CPU * 0.5 + court * 0.5, lane),
                Vec2::new(long - 1.0, 0.06),
            ),
            (
                q(lane, CPU * 0.5 + court * 0.5),
                Vec2::new(0.06, long - 1.0),
            ),
        ] {
            kit.block(at, half, (3.2, 3.6), 0.0, LIVE);
        }
        // Posts for the fan.
        kit.drum(q(17.5, 17.5), 1.3, (0.0, 24.0), 0.2, TIN.times(0.6), TIN);
        kit.hide(q(17.5, 17.5), Vec2::splat(1.2), 0.0, (-0.5, 24.0));
    }
    // Legs all round, tall enough to drive among.
    for d in WAYS {
        for k in 0..5 {
            for e in [-1.0f32, 1.0] {
                let v = e * (lane + 2.6 + k as f32 * 5.2);
                leg(&mut kit, d * CPU + d.perp() * v, d, 7.0, 6.0, 1.5);
            }
        }
    }
    // The die in the middle of the court, set in the board.
    kit.ribbon(
        &[Vec2::new(-11.0, 0.0), Vec2::new(11.0, 0.0)],
        11.0,
        PRINT,
        GOLD.times(0.5),
    );
    for i in 0..4 {
        for j in 0..4 {
            let p = Vec2::new(i as f32 - 1.5, j as f32 - 1.5) * 5.2;
            let on = (i * 7 + j * 5) % 3 != 0;
            let s = if on { LIVE.times(0.35) } else { EPOXY };
            kit.ribbon(
                &[p - Vec2::X * 2.1, p + Vec2::X * 2.1],
                2.1,
                PRINT + 0.06,
                s,
            );
        }
    }
    // The fan, over it.
    let (ring, hub) = (23.0, 4.0);
    let n = 40;
    let around = |r: f32, y: f32| -> Vec<Vec3> {
        (0..=n)
            .map(|k| {
                let a = Vec2::from_angle(k as f32 / n as f32 * TAU) * r;
                Vec3::new(a.x, y, a.y)
            })
            .collect()
    };
    kit.sweep(&around(ring, 24.0), Vec3::Y, 2.2, 0.5, EPOXY);
    kit.sweep(&around(ring - 0.6, 22.4), Vec3::Y, 0.25, 0.2, LIVE);
    kit.drum(Vec2::ZERO, hub, (22.4, 26.4), 0.6, EPOXY, BARE);
    for k in 0..9 {
        let a = Vec2::from_angle(k as f32 / 9.0 * TAU);
        let pts: Vec<Vec3> = (0..=5)
            .map(|i| {
                let t = i as f32 / 5.0;
                let r = hub + (ring - 1.2 - hub) * t;
                let p = Vec2::from_angle(t * 0.35).rotate(a) * r;
                Vec3::new(p.x, 24.2, p.y)
            })
            .collect();
        let side = (Vec3::new(-a.y, 0.0, a.x) + Vec3::Y * 0.75).normalize();
        kit.sweep(&pts, side, 2.6, 0.12, BARE);
    }
    for k in 0..4 {
        let a = Vec2::from_angle((k as f32 + 0.5) * TAU / 4.0);
        let p = |r: f32| Vec3::new(a.x * r, 22.0, a.y * r);
        kit.sweep(
            &[p(0.0), p(ring)],
            Vec3::new(-a.y, 0.0, a.x),
            0.6,
            0.35,
            EPOXY,
        );
    }
    map.lights.push(PointLight {
        pos: Vec3::new(c.x, 4.0, c.y),
        color: LIVE.0 * 9.0,
        radius: 26.0,
    });
    map.sound(Ambient::Machine, Vec3::new(c.x, 12.0, c.y));
}

/// A board on standoffs, parts on top of it.
fn daughter(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let (y0, y1) = (9.0, 10.2);
    let green = Skin(Vec3::new(0.03, 0.12, 0.08), Material::Plain);
    kit.solid(Vec2::ZERO, f.half, (y0, y1), 0.15, green);
    let (nx, nz) = ((f.half.x / 7.0) as i32, (f.half.y / 7.0) as i32);
    for i in 0..nx {
        for j in 0..nz {
            // (Every other one, and the corners.)
            let edge = (i == 0 || i == nx - 1) && (j == 0 || j == nz - 1);
            if !edge && (i + j) % 2 == 1 {
                continue;
            }
            let p = Vec2::new(
                (i as f32 - (nx - 1) as f32 * 0.5) * 12.6,
                (j as f32 - (nz - 1) as f32 * 0.5) * 13.0,
            );
            kit.drum(p, 1.1, (0.0, y0 + 0.1), 0.0, GOLD, GOLD);
            kit.drum(p, 1.7, (0.0, 0.8), 0.2, TIN, TIN);
            kit.hide(p, Vec2::splat(1.0), 0.0, (-0.5, y0));
        }
    }
    // A chip, and drums, on top; lit underneath.
    let half = Vec2::splat(f.half.min_element() * rng.range(0.35, 0.5));
    let at = Vec2::new(0.0, f.half.y * rng.range(-0.4, 0.4));
    kit.solid(at, half, (y1 - 0.1, y1 + 2.6), 0.4, EPOXY);
    for _ in 0..7 {
        let r = rng.range(0.9, 2.2);
        let m = f.half - r - 0.6;
        let p = Vec2::new(rng.range(-m.x, m.x), rng.range(-m.y, m.y));
        if ((p - at).abs() - half).max_element() > r {
            let h = y1 + r * rng.range(1.6, 3.0);
            kit.drum(p, r, (y1 - 0.1, h), r * 0.12, BARE, TIN);
        }
    }
    for e in [-1.0f32, 1.0] {
        let z = e * (f.half.y + 0.04);
        kit.block(
            Vec2::new(0.0, z),
            Vec2::new(f.half.x * 0.8, 0.04),
            (9.4, 9.7),
            0.0,
            LIVE,
        );
    }
}

/// A card standing on edge, the height of a tower block.
fn riser(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let (long, h) = (f.half.y, rng.range(34.0, 70.0));
    let green = Skin(Vec3::new(0.03, 0.1, 0.07), Material::Plain);
    kit.solid(Vec2::ZERO, Vec2::new(2.6, long), (0.0, 4.0), 0.3, BARE);
    kit.solid(Vec2::ZERO, Vec2::new(0.6, long - 2.0), (3.8, h), 0.1, green);
    kit.block(
        Vec2::ZERO,
        Vec2::new(0.66, long - 3.0),
        (4.0, 6.0),
        0.0,
        GOLD,
    );
    for _ in 0..10 {
        let r = Vec2::new(rng.range(2.0, 7.0), rng.range(2.0, 6.0));
        let z = rng.range(-1.0, 1.0) * (long - 3.0 - r.x);
        let y = rng.range(8.0 + r.y, h - r.y - 1.0);
        kit.block(
            Vec2::new(0.0, z),
            Vec2::new(rng.range(1.0, 2.2), r.x),
            (y - r.y, y + r.y),
            0.15,
            if rng.chance(0.3) {
                TIN.times(0.6)
            } else {
                EPOXY
            },
        );
    }
    for k in 0..4 {
        let y = 8.0 + (h - 10.0) * (k as f32 + 0.5) / 4.0;
        let s = if rng.chance(0.4) { LIVE } else { COPPER };
        kit.block(
            Vec2::ZERO,
            Vec2::new(0.64, long * rng.range(0.4, 0.9)),
            (y, y + 0.35),
            0.0,
            s,
        );
    }
}

/// A chip: a black slab, a notch and a dot, its legs out all round.
fn chip(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let body = f.half - 2.4;
    let h = rng.range(4.6, 7.5);
    kit.solid(Vec2::ZERO, body, (0.7, h), 0.6, EPOXY);
    kit.hide(Vec2::ZERO, body, 0.0, (-0.5, 0.8));
    kit.block(Vec2::ZERO, body * 0.96, (0.0, 0.8), 0.05, BARE.times(0.6));
    // Its mark: a dot, lines of print.
    let dot = -body + 2.4;
    kit.pad(dot, 1.0, 0.0, h + 0.05, INK);
    for k in 0..rng.int(2, 4) {
        let z = -body.y * 0.25 + k as f32 * body.y * 0.28;
        let long = body.x * rng.range(0.3, 0.65);
        kit.ribbon(
            &[
                Vec2::new(-long, z),
                Vec2::new(long * rng.range(0.3, 1.0), z),
            ],
            body.y * 0.06,
            h + 0.05,
            INK.times(0.6),
        );
    }
    for (k, d) in WAYS.into_iter().enumerate() {
        let (reach, wide) = if k % 2 == 0 {
            (body.x, body.y)
        } else {
            (body.y, body.x)
        };
        let n = ((wide * 2.0 - 2.0) / 2.6) as i32;
        for j in 0..n {
            let v = (j as f32 - (n - 1) as f32 * 0.5) * 2.6;
            leg(&mut kit, d * reach + d.perp() * v, d, 2.5, 2.2, 1.0);
        }
    }
}

/// A chip up on its legs, room for a tank under it and between them.
fn dip(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let half = f.half;
    let body = Vec2::new(half.x - 1.6, half.y - 0.6);
    let (under, h) = (6.0, rng.range(9.0, 10.5));
    kit.solid(Vec2::ZERO, body, (under, h), 0.5, EPOXY);
    kit.drum(
        Vec2::new(0.0, -body.y + 1.2),
        1.1,
        (h - 0.1, h + 0.04),
        0.0,
        BARE,
        BARE,
    );
    kit.ribbon(
        &[Vec2::new(0.0, -body.y * 0.5), Vec2::new(0.0, body.y * 0.5)],
        0.7,
        h + 0.05,
        INK.times(0.6),
    );
    let n = (half.y / 3.0) as i32;
    for k in 0..n {
        let z = (k as f32 - (n - 1) as f32 * 0.5) * 6.0;
        for e in [-1.0f32, 1.0] {
            let d = Vec2::X * e;
            leg(&mut kit, d * body.x + Vec2::Y * z, d, 1.8, under + 1.4, 1.5);
        }
    }
    if rng.chance(0.5) {
        kit.ribbon(
            &[Vec2::new(0.0, -body.y * 0.7), Vec2::new(0.0, body.y * 0.7)],
            0.5,
            PRINT,
            LIVE.times(0.5),
        );
    }
}

/// Sticks of memory standing in their sockets, aisles between.
fn memory(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let n = (f.half.x / 4.6).round() as i32;
    let long = f.half.y;
    for k in 0..n {
        let x = (k as f32 - (n - 1) as f32 * 0.5) * 9.2;
        kit.solid(
            Vec2::new(x, 0.0),
            Vec2::new(1.5, long),
            (0.0, 2.4),
            0.25,
            BARE,
        );
        for e in [-1.0f32, 1.0] {
            let at = Vec2::new(x, e * (long - 1.0));
            kit.solid(at, Vec2::new(1.1, 0.9), (2.3, 6.0), 0.2, INK.times(0.7));
        }
        if rng.chance(0.14) {
            // Pulled.
            continue;
        }
        let h = 14.0;
        let half = Vec2::new(0.45, long - 2.2);
        let green = Skin(Vec3::new(0.05, 0.17, 0.11), Material::Plain);
        kit.solid(Vec2::new(x, 0.0), half, (2.3, h), 0.08, green);
        kit.block(
            Vec2::new(x, 0.0),
            Vec2::new(0.5, long - 2.6),
            (2.4, 3.3),
            0.0,
            GOLD,
        );
        let chips = ((long * 2.0 - 6.0) / 5.4) as i32;
        for j in 0..chips {
            let z = (j as f32 - (chips - 1) as f32 * 0.5) * 5.4;
            for e in [-1.0f32, 1.0] {
                kit.block(
                    Vec2::new(x + e * 0.62, z),
                    Vec2::new(0.35, 2.1),
                    (5.2, 11.6),
                    0.1,
                    EPOXY,
                );
            }
        }
        if rng.chance(0.6) {
            kit.block(
                Vec2::new(x, 0.0),
                Vec2::new(0.52, half.y * 0.9),
                (12.7, 13.0),
                0.0,
                LIVE,
            );
        }
    }
}

fn capacitor(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let r = f.half.x;
    let h = r * rng.range(2.2, 3.4);
    let sleeve = [
        Vec3::new(0.05, 0.06, 0.1),
        Vec3::new(0.22, 0.1, 0.05),
        Vec3::new(0.05, 0.12, 0.16),
    ][rng.index(3)];
    let sleeve = Skin(sleeve, Material::Plain);
    let o = Vec2::ZERO;
    kit.drum(o, r, (0.0, 0.7), 0.1, BARE, BARE);
    kit.drum(o, r * 0.93, (0.6, 1.4), 0.0, TIN.times(0.5), TIN);
    kit.drum(o, r, (1.3, h), r * 0.12, sleeve, TIN);
    // The stripe down its side, and the cross scored in its top.
    for k in 0..5 {
        let a = Vec2::from_angle(0.35 + k as f32 * 0.1);
        let p = a * (r + 0.02);
        kit.drum(p * 0.985, r * 0.06, (1.8, h - r * 0.2), 0.0, INK, INK);
    }
    for d in [Vec2::X, Vec2::Y] {
        kit.ribbon(&[-d * r * 0.6, d * r * 0.6], r * 0.05, h + 0.05, BARE);
    }
    kit.hide_drum(o, r, (-0.5, h));
}

/// A coil lying along its footprint: turn after turn of wire over a way
/// through.
fn coil(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let (r, long) = (7.0, f.half.y - 1.0);
    let n = (long * 2.0 / 2.3) as i32;
    let dead = rng.int(0, n - 1);
    for k in 0..n {
        let z = (k as f32 - (n - 1) as f32 * 0.5) * 2.3;
        // (A turn's been shot away.)
        if k == dead {
            continue;
        }
        let pts: Vec<Vec3> = (0..=14)
            .map(|i| {
                let a = -0.12 + (PI + 0.24) * i as f32 / 14.0;
                Vec3::new(
                    a.cos() * r,
                    a.sin() * r * 1.15,
                    z + (i as f32 / 14.0 - 0.5) * 1.0,
                )
            })
            .collect();
        kit.sweep(&pts, Vec3::Z, 0.72, 0.6, COPPER);
    }
    for e in [-1.0f32, 1.0] {
        kit.solid(
            Vec2::new(e * r, 0.0),
            Vec2::new(1.1, long + 0.6),
            (0.0, 1.0),
            0.2,
            EPOXY,
        );
        kit.hide(
            Vec2::new(e * (r - 0.2), 0.0),
            Vec2::new(0.7, long),
            0.0,
            (0.0, 5.2),
        );
    }
    kit.hide(Vec2::ZERO, Vec2::new(3.6, long), 0.0, (7.0, 8.4));
}

/// A heat sink: fins on edge, lanes between them.
fn fins(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let n = (f.half.x / 3.2).round() as i32;
    let tall = rng.range(6.5, 10.0);
    for k in 0..n {
        let x = (k as f32 - (n - 1) as f32 * 0.5) * 6.4;
        // Some of it's cut through, or broken short.
        let gap = rng.range(-0.5, 0.5) * f.half.y;
        for e in [-1.0f32, 1.0] {
            let (a, b) = if e > 0.0 {
                (gap + 3.2, f.half.y)
            } else {
                (-f.half.y, gap - 3.2)
            };
            if b - a < 2.0 {
                continue;
            }
            let h = if rng.chance(0.2) { tall * 0.35 } else { tall };
            let at = Vec2::new(x, (a + b) * 0.5);
            let half = Vec2::new(0.55, (b - a) * 0.5);
            kit.solid(at, half, (0.0, h), 0.25, TIN.times(rng.range(0.6, 0.72)));
            kit.block(
                at,
                Vec2::new(0.95, half.y - 0.1),
                (0.0, 0.8),
                0.2,
                TIN.times(0.45),
            );
        }
    }
}

fn can(map: &mut Map, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let (r, l) = (f.half.x - 0.5, f.half.y - f.half.x);
    let ring = |r: f32| -> Vec<Vec2> {
        (0..24)
            .map(|k| {
                let a = Vec2::from_angle((k as f32 + 0.5) / 24.0 * TAU);
                a * r + Vec2::Y * a.y.signum() * l
            })
            .collect()
    };
    kit.prism(
        &ring(r + 0.4),
        (0.0, 0.7),
        0.1,
        TIN.times(0.6),
        TIN.times(0.6),
    );
    kit.prism(&ring(r), (0.6, 4.6), 0.4, TIN, TIN);
    kit.hide(Vec2::ZERO, Vec2::new(r, l + r * 0.5), 0.0, (-0.5, 4.6));
}

/// Little blocks in a row, silver at their ends.
fn small(map: &mut Map, rng: &mut Rng, f: &OBox) {
    let mut kit = Kit::on(map, f);
    let n = (f.half.y / 2.4).round() as i32;
    for k in 0..n {
        let z = (k as f32 - (n - 1) as f32 * 0.5) * 4.8;
        let half = Vec2::new(1.3, 1.9);
        let at = Vec2::new(0.0, z);
        let h = rng.range(1.5, 2.4);
        let s = if rng.chance(0.5) {
            EPOXY
        } else {
            Skin(Vec3::new(0.36, 0.26, 0.17), Material::Plain)
        };
        kit.solid(at, half, (0.0, h), 0.12, s);
        for e in [-1.0f32, 1.0] {
            let end = at + Vec2::Y * e * 1.45;
            kit.block(end, Vec2::new(1.38, 0.55), (0.0, h + 0.08), 0.12, TIN);
        }
    }
}
