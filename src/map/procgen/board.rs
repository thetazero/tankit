//! An Uthenn place's layout: a circuit board. The processor near the middle;
//! buses of traces out from its sides, straight, bending together at 45
//! degrees, straight again to the edge; parts of every size on the ground
//! the buses leave. No streets or blocks: you go along the buses, and
//! between and under the parts.

use std::f32::consts::FRAC_PI_2;

use glam::Vec2;

use super::land::Land;
use super::skeleton::*;
use crate::rng::Rng;

/// What's soldered to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// A smaller board standing over this one, parts on it: driven under.
    Daughter,
    /// A great card on edge, beyond the fight.
    Riser,
    /// A chip flat on the board, legs all round it.
    Chip,
    /// A chip standing up on two rows of legs: driven under.
    Dip,
    /// Sticks of memory on edge, with aisles between.
    Memory,
    /// A drum, tall.
    Capacitor,
    /// A coil lying down, to drive through.
    Coil,
    /// A heat sink: rows of fins, lanes between.
    Fins,
    /// A low silver can.
    Can,
    /// A few little blocks in a row: cover.
    Small,
}

/// Half the processor; half a bus.
pub const CPU: f32 = 36.0;
const BUS: f32 = 7.5;

pub fn skeleton(rng: &mut Rng, sides: usize) -> Skeleton {
    let size = 420.0;
    let mid = Vec2::splat(size * 0.5);
    let heart = mid + Vec2::new(rng.range(-24.0, 24.0), rng.range(-24.0, 24.0)).round();

    let court = 42.0;
    let flip = rng.index(2);
    let corners = [
        (Vec2::ZERO, Vec2::ONE),
        (Vec2::splat(size), -Vec2::ONE),
        (Vec2::new(size, 0.0), Vec2::new(-1.0, 1.0)),
        (Vec2::new(0.0, size), Vec2::new(1.0, -1.0)),
    ];
    let bases: Vec<Base> = (0..sides.min(4))
        .map(|k| {
            let (corner, inward) = corners[(k + flip * 2) % 4];
            Base {
                corner,
                inward,
                size: court,
                kind: BaseKind::Court,
            }
        })
        .collect();

    let dirs = [Vec2::X, Vec2::Y, Vec2::NEG_X, Vec2::NEG_Y];
    let mut sk = Skeleton {
        size,
        heart,
        bases,
        landmarks: vec![Landmark {
            center: heart,
            radius: CPU - 4.0,
            precinct: CPU + 10.0,
            doors: dirs.to_vec(),
            fallen: None,
            kind: LandmarkKind::Great(0),
            clear: 0.0,
            reach: CPU + 10.0,
            facing: Vec2::X,
        }],
        land: Land {
            platforms: vec![Platform {
                center: heart,
                half: CPU + 10.0,
                round: 1.0,
                height: 0.0,
                ramp: 2.0,
            }],
            ..Land::default()
        },
        ..Skeleton::default()
    };

    // The buses: each side's bend the same way, as far, so they stay side by
    // side.
    let mut runs: Vec<[Vec2; 4]> = Vec::new();
    for d in dirs {
        let n = d.perp();
        for _ in 0..60 {
            let shift = rng.range(24.0, 85.0) * if rng.chance(0.5) { 1.0 } else { -1.0 };
            let lead = rng.range(16.0, 50.0);
            let gap = rng.range(20.0, 24.0);
            let count = rng.int(2, 3);
            let group: Vec<[Vec2; 4]> = (0..count)
                .map(|k| {
                    let v = (k as f32 - (count - 1) as f32 * 0.5) * gap;
                    // (The one on the inside of the bend turns first.)
                    let u = CPU + 8.0 + lead - v * shift.signum() * 0.414;
                    let a = heart + d * (CPU + 4.0) + n * v;
                    let b = heart + d * u + n * v;
                    let c = b + d * shift.abs() + n * shift;
                    let out = if d.x + d.y > 0.0 {
                        size - c.dot(d)
                    } else {
                        -c.dot(d)
                    };
                    [a, b, c, c + d * (out.max(0.0) + 150.0)]
                })
                .collect();
            let points = |r: &[Vec2; 4]| -> Vec<Vec2> {
                r.windows(2)
                    .flat_map(|w| (0..=20).map(move |k| w[0].lerp(w[1], k as f32 / 20.0)))
                    .collect()
            };
            let clear = group.iter().all(|r| {
                // (It's still inside where it's bent back.)
                (r[2].min_element() > 10.0 && r[2].max_element() < size - 10.0)
                    && points(r).iter().all(|&p| {
                        sk.bases.iter().all(|b| !b.contains(p, BUS + 5.0))
                            && runs.iter().all(|q| {
                                q.windows(2)
                                    .all(|w| seg_distance(w[0], w[1], p) > BUS * 2.4)
                            })
                    })
            });
            if clear {
                runs.extend(group);
                break;
            }
        }
    }
    for r in &runs {
        for w in r.windows(2) {
            sk.streets.push(Street {
                from: w[0],
                to: w[1],
                half: BUS,
                clear: BUS - 1.5,
                rank: Rank::Lane,
                out: sk.out(w[1]) > 0.0,
            });
        }
    }

    // The parts: the biggest first, each where there's room.
    let wants: [(Part, usize, usize, f32); 15] = [
        // (Which, how many tries, how many, room round it.)
        (Part::Daughter, 900, 3, 6.0),
        (Part::Memory, 900, 4, 7.0),
        (Part::Fins, 900, 4, 6.5),
        (Part::Chip, 1500, 14, 6.5),
        (Part::Dip, 1500, 14, 6.0),
        (Part::Coil, 1200, 8, 5.5),
        (Part::Capacitor, 3000, 60, 5.0),
        (Part::Can, 1500, 24, 4.6),
        (Part::Small, 5000, 120, 4.2),
        // (Beyond the edge too, where they're only seen.)
        (Part::Riser, 900, 16, 10.0),
        (Part::Daughter, 500, 8, 8.0),
        (Part::Memory, 500, 14, 10.0),
        (Part::Chip, 900, 40, 7.0),
        (Part::Capacitor, 2500, 160, 5.0),
        (Part::Dip, 700, 30, 6.0),
    ];
    for (k, (part, tries, want, room)) in wants.into_iter().enumerate() {
        let beyond = k >= 9;
        let mut got = 0;
        for _ in 0..tries {
            if got >= want {
                break;
            }
            let half = footprint(rng, part);
            let quarter = rng.index(2);
            let reach = if quarter == 0 {
                half
            } else {
                half.perp().abs()
            };
            let p = if beyond {
                Vec2::new(
                    rng.range(-130.0, size + 130.0),
                    rng.range(-130.0, size + 130.0),
                )
            } else {
                Vec2::new(rng.range(0.0, size), rng.range(0.0, size))
            };
            let o = OBoxAt { c: p, half: reach };
            let out = sk.out(p);
            if beyond && out < reach.max_element() + 14.0 {
                continue;
            }
            // (Inside, or right across the edge.)
            if !beyond && out > -reach.max_element() - 2.0 {
                continue;
            }
            let free = sk.lots.iter().all(|l| {
                let h = l.footprint.half;
                let h = if l.footprint.yaw == 0.0 {
                    h
                } else {
                    h.perp().abs()
                };
                o.gap(l.at(), h) > room
            }) && o.gap(heart, Vec2::splat(CPU + 8.0)) > 8.0
                && sk
                    .bases
                    .iter()
                    .all(|b| o.gap(b.middle(), Vec2::splat(court * 0.5)) > 7.0)
                && sk.streets.iter().all(|s| o.off_street(s) > BUS + 0.6);
            if !free {
                continue;
            }
            got += 1;
            sk.lots.push(Lot {
                footprint: crate::map::OBox {
                    center: p,
                    half,
                    yaw: quarter as f32 * FRAC_PI_2,
                    ..Default::default()
                },
                front: (1, 1.0),
                kind: LotKind::Board(part),
            });
        }
    }
    cordon(&mut sk, rng);
    super::city::repairs(&mut sk, rng);
    sk
}

fn footprint(rng: &mut Rng, part: Part) -> Vec2 {
    match part {
        Part::Daughter => Vec2::new(7.0 * rng.int(3, 4) as f32, 7.0 * rng.int(4, 6) as f32),
        Part::Riser => Vec2::new(3.0, rng.range(26.0, 46.0)),
        Part::Chip => Vec2::splat(rng.range(10.0, 19.0)),
        Part::Dip => Vec2::new(8.5, 3.0 * rng.int(4, 8) as f32),
        Part::Memory => Vec2::new(4.6 * rng.int(3, 5) as f32, rng.range(18.0, 27.0)),
        Part::Capacitor => Vec2::splat(rng.range(2.6, 6.5)),
        Part::Coil => Vec2::new(8.5, rng.range(9.0, 17.0)),
        Part::Fins => Vec2::new(3.2 * rng.int(5, 9) as f32, rng.range(11.0, 18.0)),
        Part::Can => Vec2::new(2.6, 5.4),
        Part::Small => Vec2::new(1.4, 2.4 * rng.int(1, 3) as f32),
    }
}

fn seg_distance(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    let d = b - a;
    let t = ((p - a).dot(d) / d.length_squared().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + d * t)
}

/// A footprint along the axes.
struct OBoxAt {
    c: Vec2,
    half: Vec2,
}

impl OBoxAt {
    fn gap(&self, c: Vec2, half: Vec2) -> f32 {
        ((self.c - c).abs() - self.half - half).max_element()
    }

    /// How far its nearest point is from the middle of `s`.
    fn off_street(&self, s: &Street) -> f32 {
        let (mut best, n) = (f32::MAX, 8);
        for i in 0..=n {
            for j in 0..=n {
                let k = Vec2::new(i as f32, j as f32) / n as f32 * 2.0 - 1.0;
                best = best.min(s.distance(self.c + self.half * k));
            }
        }
        best
    }
}

/// Wreckage along the edge, wherever there's no part or court.
fn cordon(sk: &mut Skeleton, rng: &mut Rng) {
    let mut edges = Vec::new();
    for (start, along, inward) in super::city::sides(sk.size) {
        let mut t = 0.0;
        while t < sk.size {
            let len = rng.range(14.0, 24.0f32).min(sk.size - t);
            let p = start + along * (t + len * 0.5);
            if !sk.bases.iter().any(|b| b.contains(p, 4.0)) {
                edges.push(Edge {
                    start,
                    along,
                    inward,
                    from: t,
                    to: t + len,
                    kind: if rng.chance(0.25) {
                        EdgeKind::Blockade
                    } else {
                        EdgeKind::Barricade
                    },
                });
            }
            t += len;
        }
    }
    sk.edges = edges;
}
