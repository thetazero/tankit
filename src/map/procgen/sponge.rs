//! An Uthenn place's layout: no streets, only holes. One grid of cells, cut
//! in threes: the middle of the whole is knocked out, the middle of each
//! ninth of it, the middle of each ninth of those. Between the holes a cell
//! is a cube, a cube with a way through under it, cut down into smaller
//! cubes, or gone. The same everywhere, and nothing to find your way by:
//! that's meant.

use glam::Vec2;

use super::land::Land;
use super::skeleton::*;
use crate::rng::Rng;

/// A cell, m; how many across the arena (3 * 3 * 3).
pub const CELL: f32 = 14.0;
const N: i32 = 27;
/// How many cells the place runs on past the edge, and how many of those
/// are near enough to be seen properly.
const SPRAWL: i32 = 9;
const NEAR: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell {
    Hole,
    Cube,
    Tunnel,
    Cut,
    Heap,
}

/// Knocked out: in the middle both ways at some scale.
fn knocked_out(i: i32, j: i32) -> bool {
    let (mut i, mut j) = (i, j);
    for _ in 0..3 {
        if i.rem_euclid(3) == 1 && j.rem_euclid(3) == 1 {
            return true;
        }
        (i, j) = (i.div_euclid(3), j.div_euclid(3));
    }
    false
}

/// The middle of cell (i, j).
fn at(i: i32, j: i32) -> Vec2 {
    Vec2::new(i as f32 + 0.5, j as f32 + 0.5) * CELL
}

pub fn skeleton(rng: &mut Rng, sides: usize) -> Skeleton {
    let size = N as f32 * CELL;
    let mid = Vec2::splat(size * 0.5);
    let (lo, hi) = (-SPRAWL, N + SPRAWL);
    let wide = (hi - lo) as usize;
    let index = |i: i32, j: i32| (i - lo) as usize * wide + (j - lo) as usize;
    let inside = |i: i32, j: i32| (0..N).contains(&i) && (0..N).contains(&j);

    let mut cells = vec![Cell::Hole; wide * wide];
    for i in lo..hi {
        for j in lo..hi {
            let middles = (i.rem_euclid(3) == 1) as i32 + (j.rem_euclid(3) == 1) as i32;
            let r = rng.f32();
            // Round the edge of the great court, below its slope.
            let rim = (i - N / 2).abs().max((j - N / 2).abs()) == 4;
            cells[index(i, j)] = if rim && i != N / 2 && j != N / 2 {
                match r {
                    x if x < 0.3 => Cell::Cut,
                    x if x < 0.5 => Cell::Heap,
                    x if x < 0.62 => Cell::Tunnel,
                    _ => Cell::Hole,
                }
            } else if knocked_out(i, j) {
                Cell::Hole
            } else if middles == 1 {
                // Between two of its block's corners: mostly a way through.
                match r {
                    x if x < 0.56 => Cell::Hole,
                    x if x < 0.76 => Cell::Tunnel,
                    x if x < 0.88 => Cell::Cut,
                    _ => Cell::Cube,
                }
            } else {
                match r {
                    x if x < 0.60 => Cell::Cube,
                    x if x < 0.74 => Cell::Tunnel,
                    x if x < 0.88 => Cell::Cut,
                    x if x < 0.95 => Cell::Heap,
                    _ => Cell::Hole,
                }
            };
        }
    }

    // A court in each corner, the first two across from each other.
    let court = CELL * 3.0;
    let turn = rng.index(2);
    let corners = [
        (Vec2::ZERO, Vec2::ONE),
        (Vec2::splat(size), -Vec2::ONE),
        (Vec2::new(size, 0.0), Vec2::new(-1.0, 1.0)),
        (Vec2::new(0.0, size), Vec2::new(1.0, -1.0)),
    ];
    let bases: Vec<Base> = (0..sides.min(4))
        .map(|k| {
            let (corner, inward) = corners[(k + turn * 2) % 4];
            Base {
                corner,
                inward,
                size: court,
                kind: BaseKind::Court,
                camp: None,
            }
        })
        .collect();
    for i in 0..N {
        for j in 0..N {
            // (And a cell out from it, to come out into.)
            if bases.iter().any(|b| b.contains(at(i, j), CELL)) {
                cells[index(i, j)] = Cell::Hole;
            }
        }
    }

    let plaza = Platform {
        center: mid,
        half: 38.0,
        round: 2.0,
        height: 2.0,
        ramp: 12.0,
    };
    let doors = vec![Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y];
    let mut sk = Skeleton {
        size,
        heart: mid,
        bases,
        landmarks: vec![Landmark {
            center: mid,
            radius: CELL * 1.5,
            precinct: 35.0,
            doors,
            fallen: None,
            kind: LandmarkKind::Great(0),
            clear: 0.0,
            reach: 37.0,
            facing: Vec2::X,
        }],
        land: Land {
            platforms: vec![plaza],
            ..Land::default()
        },
        ..Skeleton::default()
    };

    let lot = |c: Vec2, half: f32, kind: LotKind| {
        let mut l = Lot::round(kind, c, half);
        l.footprint.y0 = 0.0;
        l
    };
    // Where four cubes meet, sometimes they're one.
    for i in (lo + 1..hi - 1).filter(|i| i.rem_euclid(3) == 2) {
        for j in (lo + 1..hi - 1).filter(|j| j.rem_euclid(3) == 2) {
            let four = [(i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)];
            let cubes = four.iter().all(|&(a, b)| cells[index(a, b)] == Cell::Cube);
            let same = four.iter().all(|&(a, b)| inside(a, b) == inside(i, j));
            if cubes && same && rng.chance(0.6) {
                for (a, b) in four {
                    cells[index(a, b)] = Cell::Hole;
                }
                let kind = if inside(i, j) || near(i, j) {
                    LotKind::Big
                } else {
                    LotKind::Distant
                };
                let c = Vec2::new(i as f32 + 1.0, j as f32 + 1.0) * CELL;
                sk.lots.push(lot(c, CELL, kind));
            }
        }
    }
    for i in lo..hi {
        for j in lo..hi {
            let c = at(i, j);
            let kind = match cells[index(i, j)] {
                Cell::Hole => continue,
                _ if !inside(i, j) && !near(i, j) => LotKind::Distant,
                Cell::Cube => LotKind::Big,
                Cell::Tunnel => LotKind::Raised,
                Cell::Heap => LotKind::Rubble,
                Cell::Cut => {
                    // Its four corners, ways between them.
                    for (x, z) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                        let p = c + Vec2::new(x, z) * (CELL * 0.5 - CUT);
                        sk.lots.push(lot(p, CUT, LotKind::Small));
                    }
                    continue;
                }
            };
            sk.lots.push(lot(c, CELL * 0.5, kind));
        }
    }
    cordon(&mut sk, rng);
    super::city::repairs(&mut sk, rng);
    sk
}

/// Half a small cube: ways 5.6 m wide between a cut cell's four.
const CUT: f32 = 2.1;

fn near(i: i32, j: i32) -> bool {
    (-NEAR..N + NEAR).contains(&i) && (-NEAR..N + NEAR).contains(&j)
}

/// Something across each way out between cubes.
fn cordon(sk: &mut Skeleton, rng: &mut Rng) {
    let mut edges = Vec::new();
    for (start, along, inward) in super::city::sides(sk.size) {
        let mut k = 0;
        while k < N {
            let open = |k: i32| {
                let p = start + along * (k as f32 + 0.5) * CELL + inward * CELL * 0.5;
                let cube = |l: &Lot| l.kind == LotKind::Big && l.footprint.distance(p) <= 0.0;
                !sk.lots.iter().any(cube) && !sk.bases.iter().any(|b| b.contains(p, 0.0))
            };
            let from = k;
            while k < N && open(k) {
                k += 1;
            }
            if k > from {
                edges.push(Edge {
                    start,
                    along,
                    inward,
                    from: from as f32 * CELL,
                    to: k as f32 * CELL,
                    kind: if rng.chance(0.3) {
                        EdgeKind::Blockade
                    } else {
                        EdgeKind::Barricade
                    },
                });
            }
            k += 1;
        }
    }
    sk.edges = edges;
}
