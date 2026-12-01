//! The missions screen's picture of the theater (#311): the system you're
//! posted to, in 3D (#346). Its star (or two, or three) on the left, its worlds on their
//! orbits, each turning in the star's light under a haze of its holder's
//! colour, and your company's ship (#327) parked over the world it's
//! fighting for.
//!
//! Over it, each world's sites on a ring round it: shield generators as
//! domes, foundries as squares, crystal mines as diamonds, in their holder's
//! colour. The ones your side fights for this tick are ringed and can be
//! clicked (each is a row of the list beside it); the one picked is amber. A damaged generator is a ghost of itself (#341, #422). A world
//! whose shields are up wears a hex shield in their holder's colour (#477).
//!
//! The attackers' fleets (`fleets`) are in orbit, your ship among them when
//! you're one; defending, it's down on the world and its name's under it. The
//! hull bar over it all (`forces`) has your side on the left, and each
//! side's pilots by its hulls.
//!
//! The scene (`SystemArt`, `scene`) and the marks over it (`draw`) share
//! one layout and camera, worked out from the theater and the screen's
//! shape alone, so the marks sit on the worlds without either needing the
//! other.

use std::f32::consts::{PI, TAU};

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};

use crate::companions;
use crate::faction::Faction;
use crate::galaxy::theater::{Ended, Outcome, Ship, SiteView, Theater, TickSummary, planet_name};
use crate::galaxy::{RAID, SIDES};
use crate::menu::Hit;
use crate::planet;
use crate::render::mesh::{Instance, MeshData, MeshId};
use crate::render::{Atmosphere, Camera, Particle, PointLight, Renderer, Scene};
use crate::scene::project;
use crate::ship_model;
use crate::star::{ORDINARY, Star};
use crate::ui::{Align, Hits, Painter, Rgba, TextStyle, design, measure, theme, with_alpha};

/// The fill behind the marks and labels: the black of space.
const BG: Rgba = [0.025, 0.025, 0.03, 1.0];
/// Height of the legend strip along the bottom.
const LEGEND_H: f32 = 46.0;
/// The UI's reference height (logical px), as the menu's.
const REF_HEIGHT: f32 = 900.0;
/// The view's left edge and right margin, logical px: right of the panel.
pub const VIEW_LEFT: f32 = design::MARGIN * 3.0 + design::COLUMN;
const VIEW_RIGHT: f32 = 56.0;
/// Its top and bottom margins.
const VIEW_TOP: f32 = 60.0;
const VIEW_BOTTOM: f32 = 60.0;

/// The most worlds a system has.
pub const MAX_PLANETS: usize = 3;
/// The star's radius, and each world's.
const STAR_R: f32 = 11.0;
const WORLD_R: f32 = 12.0;
/// The first world's orbit, and how much wider each next one's is.
const ORBIT0: f32 = 56.0;
const ORBIT_STEP: f32 = 55.0;
/// How far round its orbit each world is from the camera's right (radians,
/// positive away from the camera), so they don't stand in a flat row.
const PHASE: [f32; MAX_PLANETS] = [0.2, -0.08, -0.04];
/// How high over its world your ship is parked, and how big it's drawn
/// (`ship_model` builds it `ship_model::LEN` long).
const SHIP_UP: f32 = 29.0;
const SHIP_SCALE: f32 = 0.75;
/// How far off the camera is.
const DIST: f32 = 300.0;
/// How steeply the camera looks down on the orbits (radians).
const PITCH: f32 = 0.36;
/// The sphere of black round it all (inside the camera's far plane).
pub const SPACE_R: f32 = 520.0;
const STARS: usize = 1600;

/// Where everything is.
pub struct Layout {
    pub star: Vec3,
    pub worlds: Vec<Vec3>,
    /// Your ship, and the world it's over.
    pub ship: Option<(Vec3, usize)>,
}

pub fn layout(t: &Theater) -> Layout {
    let n = (t.planets as usize).clamp(1, MAX_PLANETS);
    let worlds = (0..n)
        .map(|i| {
            let r = ORBIT0 + ORBIT_STEP * i as f32;
            let a = PHASE[i];
            Vec3::new(r * a.cos(), 0.0, -r * a.sin())
        })
        .collect::<Vec<_>>();
    let ship = t.ship.as_ref().map(|s| {
        let i = (s.over as usize).min(n - 1);
        (worlds[i] + Vec3::Y * SHIP_UP, i)
    });
    Layout {
        star: Vec3::ZERO,
        worlds,
        ship,
    }
}

/// The view for a screen `aspect` wide: the star and every world framed in
/// the space right of the panel, looking down a little on their orbits.
pub fn camera(t: &Theater, aspect: f32) -> Camera {
    let l = layout(t);
    let last = l.worlds.last().map_or(0.0, |w| w.x);
    // From the star's glow to past the last world's ring of sites.
    let (lo, hi) = (-STAR_R * 2.6, last + WORLD_R + 28.0);
    let span = (hi - lo).max(170.0);
    let center = Vec3::new((lo + hi) * 0.5, 0.0, -10.0);
    let w = REF_HEIGHT * aspect;
    let (left, right) = (VIEW_LEFT / w, 1.0 - VIEW_RIGHT / w);
    let (fx, frac) = ((left + right) * 0.5, (right - left).max(0.2));
    // A fixed distance (well inside the black round it all), the view
    // widened until the span fills the view's width, and its height.
    let dist = DIST;
    let half = (span * 0.5 / (frac * aspect * dist))
        .max(span * 0.32 / (dist * (1.0 - (VIEW_TOP + VIEW_BOTTOM) / REF_HEIGHT)));
    // Slid left, so the system lands in the middle of the view.
    let shift = Vec3::X * (2.0 * fx - 1.0) * dist * half * aspect;
    let back = Vec3::new(0.0, PITCH.sin(), PITCH.cos()) * dist;
    Camera {
        pos: center + back - shift,
        target: center - shift,
        fov_y: 2.0 * half.atan(),
    }
}

/// A world's look from orbit, the same for every pilot (see
/// `galaxy::theater::world`).
fn world_look(system: usize, planet: usize) -> (u64, planet::Look) {
    let (_, seed, look) = crate::galaxy::theater::world(system, planet);
    (seed, look)
}

/// Each star of system `system`: where it is from their middle, its radius
/// (both in radii of a lone star), and its color.
fn suns(system: usize, starlight: f32, time: f32) -> Vec<(Vec3, f32, Vec3)> {
    let star = Star::of(starlight);
    let (main, size) = (star.color(), star.size());
    let companions: Vec<_> = companions::of_system(system)
        .into_iter()
        .flatten()
        .collect();
    let Some(first) = companions.first() else {
        return vec![(Vec3::ZERO, size, main)];
    };
    let round = |a: f32| Vec3::new(a.cos(), 0.0, -a.sin());
    // The close pair swing about their middle, the nearer it the heavier;
    // a third goes round them both, slower.
    let start = system as f32 * 2.4;
    let pair = round(start + time * 0.08);
    let mut all = vec![
        (pair * -0.6, 0.72 * size, main),
        (pair * 1.1, 0.72 * first.kind.size(), first.kind.color()),
    ];
    if let Some(third) = companions.get(1) {
        let at = round(start + 2.0 + time * 0.03) * 2.2;
        all.push((at, 0.6 * third.kind.size(), third.kind.color()));
    }
    all
}

/// The system view's meshes: its worlds, rebuilt when the theater changes,
/// and your ship.
pub struct SystemArt {
    worlds: [MeshId; MAX_PLANETS],
    shown: [Option<(u64, planet::Look)>; MAX_PLANETS],
    ship: MeshId,
    /// Each people's warship, and a raiding company's ship.
    fleet: [MeshId; SIDES],
    /// A smooth ball, for the stars.
    ball: MeshId,
}

impl SystemArt {
    pub fn upload(r: &mut Renderer) -> SystemArt {
        let blank = MeshData::sphere(8, 4);
        SystemArt {
            worlds: std::array::from_fn(|_| r.add_mesh(&blank)),
            shown: [None; MAX_PLANETS],
            ship: r.add_mesh(&ship_model::mesh()),
            fleet: std::array::from_fn(|f| r.add_mesh(&crate::fleet_model::mesh(Faction::side(f)))),
            ball: r.add_mesh(&MeshData::sphere(64, 32)),
        }
    }

    /// Build the worlds of `t` (only those that changed).
    pub fn show(&mut self, r: &mut Renderer, t: &Theater) {
        self.show_worlds(r, t.system, t.planets as usize);
    }

    /// Build the `n` worlds of system `system` (only those that changed).
    pub fn show_worlds(&mut self, r: &mut Renderer, system: usize, n: usize) {
        for i in 0..n.min(MAX_PLANETS) {
            let want = world_look(system, i);
            if self.shown[i] != Some(want) {
                r.replace_painted(self.worlds[i], &planet::mesh(want.0, &want.1));
                self.shown[i] = Some(want);
            }
        }
    }

    /// System `system`'s stars round `at`: its star, `r` in radius alone,
    /// or it and its companions turning round each other.
    pub fn stars(
        &self,
        (system, starlight): (usize, f32),
        at: Vec3,
        r: f32,
        time: f32,
        instances: &mut Vec<(MeshId, Instance)>,
        particles: &mut Vec<Particle>,
    ) {
        let power = 0.11 * Star::of(starlight).glow();
        for (off, size, color) in suns(system, starlight, time) {
            let hot = Vec3::new(1.0, 0.88, 0.66) + (color - ORDINARY) * 0.8;
            let (at, r) = (at + off * r, size * r);
            instances.push((
                self.ball,
                Instance::new(
                    Mat4::from_scale_rotation_translation(Vec3::splat(r * 2.0), Quat::IDENTITY, at),
                    hot.extend(6.0),
                ),
            ));
            // Many faint shells, so no one's edge shows.
            for k in 0..24 {
                let shell = r * (1.1 + 0.075 * k as f32);
                let light = color.lerp(Vec3::ONE, 0.3 * (1.0 - k as f32 / 24.0));
                particles.push(Particle::glow(at, shell, light, power, Vec3::ZERO));
            }
        }
    }

    /// World `i` at `at`, `r` in radius, turning, its air lit in the colour
    /// of side `holder` round its outline as seen from `eye`.
    #[allow(clippy::too_many_arguments)]
    pub fn world(
        &self,
        i: usize,
        at: Vec3,
        r: f32,
        holder: usize,
        eye: Vec3,
        time: f32,
        (instances, particles): (&mut Vec<(MeshId, Instance)>, &mut Vec<Particle>),
    ) {
        instances.push((
            self.worlds[i],
            Instance::new(
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(r * 2.0),
                    Quat::from_rotation_y(time * 0.05 + i as f32 * 2.0)
                        * Quat::from_rotation_z(0.25),
                    at,
                ),
                Vec4::new(1.0, 1.0, 1.0, 0.0),
            ),
        ));
        let tint = Vec3::from_slice(&Faction::side(holder).ui()[..3]);
        let view = (at - eye).normalize();
        let u = view.cross(Vec3::Y).normalize();
        let v = u.cross(view);
        let size = 0.7 * r / WORLD_R;
        for k in 0..480 {
            let a = TAU * k as f32 / 480.0;
            let rim = at + (u * a.cos() + v * a.sin()) * r * 1.03;
            particles.push(Particle::glow(rim, size, tint, 0.06, Vec3::ZERO));
        }
    }
}

/// The light: the star's, from the left and a little toward the camera,
/// so each world shows a lit crescent and a dark side.
fn atmosphere(l: &Layout, star: Star) -> Atmosphere {
    let mid = l.worlds.iter().copied().sum::<Vec3>() / l.worlds.len().max(1) as f32;
    let sun_dir = (l.star - mid + Vec3::new(0.0, 25.0, 30.0)).normalize();
    Atmosphere {
        sun_dir,
        sun_color: Vec3::new(2.2, 2.05, 1.85) * star.light(),
        sky_zenith: Vec3::new(0.05, 0.055, 0.07),
        sky_horizon: Vec3::new(0.03, 0.03, 0.04),
        ground_color: Vec3::new(0.02, 0.02, 0.025),
        fog_density: 0.0,
        wind: Vec2::ZERO,
        blowing_sand: 0.0,
        dust: Vec3::splat(0.2),
        settle: Vec3::splat(0.2),
        ambient: 0.35,
        stars: 0.0,
        companions: Default::default(),
        sun_size: 1.0,
    }
}

/// The system view of `t` on a screen `aspect` wide, at `time` seconds (the
/// worlds turn), or, while `transfer` plays, that.
pub fn scene(
    art: &SystemArt,
    t: &Theater,
    transfer: Option<&Transfer>,
    time: f32,
    aspect: f32,
) -> Scene {
    match transfer.and_then(|tr| tr.leg(t).map(|leg| (tr, leg))) {
        None => {
            // Defending, your ship's down on the planet with the rest.
            let l = layout(t);
            let up = t.ship.as_ref().is_some_and(|s| !s.defend);
            let ship = parked(&l, time).filter(|_| up);
            let mut s = system_scene(art, t, time, camera(t, aspect), ship);
            fleets(art, t, &l, time, &mut s);
            s
        }
        Some((tr, leg)) => transfer_scene(art, t, tr, leg, time, aspect),
    }
}

/// Where a fleet's ships sit round its middle.
const FORMATION: [Vec3; 5] = [
    Vec3::new(21.0, 11.0, -16.0),
    Vec3::new(-25.0, 11.0, -20.0),
    Vec3::new(36.0, -1.0, -2.0),
    Vec3::new(-2.0, 22.0, -34.0),
    Vec3::new(-37.0, -1.0, 2.0),
];

/// The attackers' fleets over the world your company's fighting for, more
/// ships the more hulls they have. Your employer's is round your ship.
fn fleets(art: &SystemArt, t: &Theater, l: &Layout, time: f32, s: &mut Scene) {
    let Some((at, _)) = l.ship else { return };
    let mut others = 0;
    for f in t.attackers() {
        let yours = f == t.employer;
        // Anyone else's holds off to the side of it.
        let mid = if yours {
            at
        } else {
            let first = !t.attackers().contains(&t.employer);
            let side = if first { others } else { others + 1 };
            others += 1;
            at + Vec3::X * 44.0 * side as f32
        };
        let n = match t.hulls[f] {
            // A raiding company's a single ship, and yours is there already.
            _ if f == RAID => !yours as usize,
            0..=9 => 1,
            10..=39 => 2,
            40..=149 => 3,
            150..=499 => 4,
            _ => 5,
        };
        let tint = Faction::side(f).ui();
        let tint = Vec3::new(tint[0], tint[1], tint[2]);
        // With no ship of yours in the middle, theirs leads.
        let lead = (!yours).then_some(&Vec3::ZERO);
        let spots = lead.into_iter().chain(&FORMATION);
        for (k, &off) in spots.take(n).enumerate() {
            let bob = (time * 0.7 + k as f32 * 1.9 + f as f32).sin() * 0.3;
            let pos = mid + off + Vec3::Y * bob;
            s.instances.push((
                art.fleet[f],
                Instance::new(
                    Mat4::from_scale_rotation_translation(
                        Vec3::splat(crate::fleet_model::SCALE),
                        parked_turn(),
                        pos,
                    ),
                    Vec4::new(1.0, 1.0, 1.0, 0.0),
                ),
            ));
            let back = pos - parked_turn() * Vec3::X * 7.0;
            s.particles
                .push(Particle::glow(back, 2.2, tint, 0.9, Vec3::ZERO));
        }
    }
}

/// Where your ship is in a frame, and how hard it's driving.
#[derive(Clone, Copy, Debug)]
struct Pose {
    at: Vec3,
    /// Turned from bow along +x.
    yaw: Quat,
    /// Its drives' glow (1 parked), and how far its wake streams back
    /// behind it (0 for none).
    drive: f32,
    wake: f32,
}

/// Your ship parked over its world, bow toward the star.
fn parked(l: &Layout, time: f32) -> Option<Pose> {
    l.ship.map(|(at, _)| Pose {
        at: at + Vec3::Y * (time * 0.8).sin() * 0.3,
        yaw: parked_turn(),
        drive: 1.0,
        wake: 0.0,
    })
}

/// The system of `t`, at `time` seconds, seen by `camera`, your ship at `ship`.
fn system_scene(
    art: &SystemArt,
    t: &Theater,
    time: f32,
    camera: Camera,
    ship: Option<Pose>,
) -> Scene {
    let l = layout(t);
    let mut instances = Vec::new();
    let mut particles = Vec::new();
    // Black space round the camera, self-lit so no light reaches it.
    instances.push((
        MeshId::SPHERE,
        Instance::new(
            Mat4::from_scale_rotation_translation(
                Vec3::splat(SPACE_R * 2.0),
                Quat::IDENTITY,
                camera.pos,
            ),
            Vec4::new(0.004, 0.005, 0.009, 1.0),
        ),
    ));
    stars(camera.pos, &mut particles);

    let star = Star::of(t.starlight);
    art.stars(
        (t.system, t.starlight),
        l.star,
        STAR_R,
        time,
        &mut instances,
        &mut particles,
    );

    // Orbits: hairline rings of faint light round the star.
    for w in &l.worlds {
        let r = (w.x * w.x + w.z * w.z).sqrt();
        let n = (r * 1.6) as usize;
        for k in 0..n {
            let a = TAU * k as f32 / n as f32;
            let at = l.star + Vec3::new(a.cos(), 0.0, a.sin()) * r;
            particles.push(Particle::glow(
                at,
                0.34,
                Vec3::new(0.7, 0.74, 0.8),
                0.5,
                Vec3::ZERO,
            ));
        }
    }

    let holders = holders(t);
    for (i, &w) in l.worlds.iter().enumerate() {
        let (eye, out) = (camera.pos, (&mut instances, &mut particles));
        art.world(i, w, WORLD_R, holders[i], eye, time, out);
    }

    // Your ship, drives aglow, and a cool fill light out toward the camera
    // and above, so the side away from the star still shows its shape.
    let lights = ship
        .map(|pose| {
            ship_parts(art, pose, &mut instances, &mut particles);
            let toward = (camera.pos - pose.at).normalize();
            PointLight {
                pos: pose.at + toward * 20.0 + Vec3::new(-6.0, 12.0, 0.0),
                color: Vec3::new(0.75, 0.82, 1.0) * 70.0,
                radius: 60.0,
            }
        })
        .into_iter()
        .collect();
    let atmosphere = atmosphere(&l, star);
    Scene {
        camera,
        time,
        sun_dir: atmosphere.sun_dir,
        atmosphere,
        // No shadows: the sun's light is one direction, so an inner world
        // would throw a band of shadow out across the system. The shadow
        // map covers a patch far off, and nothing here falls in it.
        shadow_center: Vec3::new(0.0, -1.0e5, 0.0),
        shadow_radius: 1.0,
        instances,
        particles,
        rivers: Default::default(),
        lights,
        ui: Vec::new(),
        world: false,
    }
}

/// Your ship in the scene at `pose`: its hull, its drives' glow, and its
/// wake streaming back behind it while it's under way.
fn ship_parts(
    art: &SystemArt,
    pose: Pose,
    instances: &mut Vec<(MeshId, Instance)>,
    particles: &mut Vec<Particle>,
) {
    instances.push((
        art.ship,
        Instance::new(
            Mat4::from_scale_rotation_translation(Vec3::splat(SHIP_SCALE), pose.yaw, pose.at),
            Vec4::new(1.0, 1.0, 1.0, 0.0),
        ),
    ));
    let amber = Faction::Company.ui();
    let amber = Vec3::new(amber[0], amber[1], amber[2]);
    let back = pose.yaw * -Vec3::X;
    for &(mouth, r) in &ship_model::DRIVES {
        let d = pose.at + pose.yaw * mouth * SHIP_SCALE;
        particles.push(Particle::glow(
            d,
            r * 1.3 * SHIP_SCALE * pose.drive.sqrt(),
            amber,
            1.2 * pose.drive,
            Vec3::ZERO,
        ));
        if pose.wake > 0.0 {
            let len = ship_model::LEN * SHIP_SCALE * 0.5 * pose.wake;
            particles.push(Particle::glow(
                d + back * len,
                0.7,
                Vec3::new(1.0, 0.8, 0.55),
                0.8,
                back * (len / 0.7),
            ));
        }
    }
}

/// Moving onto your company's next contract (#348), played over the system
/// view: the ship you're aboard leaves the system it was in, jumps, and
/// arrives over the world of its new one; or, staying in the same system,
/// flies over to its new contract's world. Switching company (#449) moves
/// only your hull, not a ship: it warps off the old ship and onto the new
/// one, and neither ship goes anywhere.
#[derive(Clone, Debug)]
pub struct Transfer {
    /// The theater you were in.
    pub from: Theater,
    /// Seconds it's played.
    pub age: f32,
    /// The previous contract failed, so the transfer caption says
    /// "CONTRACT FAILED" instead of "CONTRACT DONE".
    pub failed: bool,
    /// You switched company (#449): your hull warps across, rather than
    /// the ship flying.
    pub warp: bool,
}

/// A jump to another system: leaving, under way, arriving (seconds).
const LEAVE_S: f32 = 1.7;
const JUMP_S: f32 = 1.5;
const ARRIVE_S: f32 = 2.0;
/// A move to another world of the same system (or a new contract over the same one).
const MOVE_S: f32 = 2.6;
/// Switching company: your hull warps off the old ship, then onto the new.
const WARP_OUT_S: f32 = 1.6;
const WARP_IN_S: f32 = 1.6;
/// How the ship sits parked: bow toward the star, a little toward the camera.
const PARKED_YAW: Quat = Quat::from_xyzw(0.0, -0.974_794_1, 0.0, 0.223_106_4);
/// How far it banks over toward the camera while parked, so its deck shows.
const PARKED_BANK: f32 = -0.4;

/// How the ship sits parked: `PARKED_YAW`, banked.
fn parked_turn() -> Quat {
    PARKED_YAW * Quat::from_rotation_x(PARKED_BANK)
}
/// How far off into the deep it goes leaving, and comes from arriving
/// (inside the black round the camera).
const DEEP: f32 = 190.0;

/// Which part of a transfer is playing, and how far through it (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leg {
    Leave(f32),
    Jump(f32),
    Arrive(f32),
    Move(f32),
    /// Switching company: your hull gathers light and warps off the old ship,
    WarpOut(f32),
    /// then streaks in onto the new one.
    WarpIn(f32),
}

impl Transfer {
    pub fn new(from: Theater) -> Transfer {
        Transfer {
            from,
            age: 0.0,
            failed: false,
            warp: false,
        }
    }

    /// You switched company from `from` (#449): your hull warps across.
    /// No summary: the old contract didn't end, you left it.
    pub fn warp(from: Theater) -> Transfer {
        Transfer {
            warp: true,
            ..Transfer::new(from)
        }
    }

    /// A transfer from `from` to `to`: its caption says whether the
    /// contract in `from` failed, if the galaxy recorded how it ended.
    pub fn after(from: Theater, to: &Theater) -> Transfer {
        let ended = from
            .ship
            .as_ref()
            .zip(to.ship.as_ref())
            .and_then(|(old, new)| {
                new.ended
                    .iter()
                    .rev()
                    .find(|e| e.ship == old.id && e.signed == old.signed)
                    .copied()
            });
        Transfer {
            failed: ended.is_some_and(|e| !e.outcome.won()),
            ..Transfer::new(from)
        }
    }

    /// Going from theater `from` to `to` is a transfer: you're aboard
    /// another ship, or on another contract, or in another system.
    pub fn between(from: &Theater, to: &Theater) -> bool {
        match (&from.ship, &to.ship) {
            (Some(a), Some(b)) => a.id != b.id || a.signed != b.signed || from.system != to.system,
            _ => false,
        }
    }

    /// It jumps to another system (else it moves within the one it's in).
    pub fn jumps(&self, to: &Theater) -> bool {
        self.from.system != to.system
    }

    /// How long it plays, seconds.
    pub fn length(&self, to: &Theater) -> f32 {
        if self.warp {
            WARP_OUT_S + WARP_IN_S
        } else if self.jumps(to) {
            LEAVE_S + JUMP_S + ARRIVE_S
        } else {
            MOVE_S
        }
    }

    /// How far through it is (0..1).
    pub fn progress(&self, to: &Theater) -> f32 {
        (self.age / self.length(to)).clamp(0.0, 1.0)
    }

    /// What's playing, toward `to`; None once it's done.
    pub fn leg(&self, to: &Theater) -> Option<Leg> {
        let a = self.age.max(0.0);
        if a >= self.length(to) {
            return None;
        }
        Some(if self.warp {
            if a < WARP_OUT_S {
                Leg::WarpOut(a / WARP_OUT_S)
            } else {
                Leg::WarpIn((a - WARP_OUT_S) / WARP_IN_S)
            }
        } else if !self.jumps(to) {
            Leg::Move(a / MOVE_S)
        } else if a < LEAVE_S {
            Leg::Leave(a / LEAVE_S)
        } else if a < LEAVE_S + JUMP_S {
            Leg::Jump((a - LEAVE_S) / JUMP_S)
        } else {
            Leg::Arrive((a - LEAVE_S - JUMP_S) / ARRIVE_S)
        })
    }
}

/// The theater whose worlds are on screen: the one you're leaving while
/// the ship's still in it, else `t`.
pub fn on_screen<'a>(t: &'a Theater, transfer: Option<&'a Transfer>) -> &'a Theater {
    match transfer.and_then(|tr| tr.leg(t).map(|leg| (tr, leg))) {
        Some((tr, Leg::Leave(_) | Leg::WarpOut(_))) => &tr.from,
        _ => t,
    }
}

fn smooth(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Away from `camera` past `at`, into the deep beyond it, leaning `side`
/// to the right (left if negative) so the ship shows its flank as it goes.
fn deep(camera: Camera, at: Vec3, side: f32) -> Vec3 {
    let ray = (at - camera.pos).normalize();
    let right = ray.cross(Vec3::Y).normalize();
    (ray + right * side).normalize()
}

/// Turned so its bow points along `dir` (level).
fn heading(dir: Vec3) -> Quat {
    Quat::from_rotation_y((-dir.z).atan2(dir.x))
}

/// A frame of `tr` toward `t`, `leg` of it.
fn transfer_scene(
    art: &SystemArt,
    t: &Theater,
    tr: &Transfer,
    leg: Leg,
    time: f32,
    aspect: f32,
) -> Scene {
    match leg {
        // It turns out of the system and goes, faster and faster, until it
        // jumps in a flash.
        Leg::Leave(u) => {
            let from = &tr.from;
            let cam = camera(from, aspect);
            let Some(mut pose) = parked(&layout(from), time) else {
                return system_scene(art, from, time, cam, None);
            };
            let out = deep(cam, pose.at, 0.3);
            pose.yaw = parked_turn().slerp(heading(out), smooth(u / 0.4));
            let go = ((u - 0.3) / 0.7).clamp(0.0, 1.0);
            pose.at += out * (go * go * go * DEEP);
            pose.drive = 1.0 + 5.0 * go;
            pose.wake = 6.0 * go * go;
            let mut s = system_scene(art, from, time, cam, Some(pose));
            flash(&mut s, pose.at, ((u - 0.82) / 0.18).clamp(0.0, 1.0));
            s
        }
        // Under way between the stars: the ship, and space streaming past.
        Leg::Jump(u) => jump_scene(art, u, time),
        // It drops in from a flash, slows, and settles over its new world.
        Leg::Arrive(u) => {
            let cam = camera(t, aspect);
            let Some(mut pose) = parked(&layout(t), time) else {
                return system_scene(art, t, time, cam, None);
            };
            let dir = -deep(cam, pose.at, -0.35);
            let k = 1.0 - smooth(u / 0.75);
            pose.at -= dir * (k * k * DEEP);
            pose.yaw = heading(dir).slerp(parked_turn(), smooth((u - 0.55) / 0.45));
            pose.drive = 1.0 + 4.0 * k;
            pose.wake = 5.0 * k * k;
            let mut s = system_scene(art, t, time, cam, Some(pose));
            flash(&mut s, pose.at, 1.0 - (u / 0.15).clamp(0.0, 1.0));
            s
        }
        // Up off its world, over to the next, and down to park.
        Leg::Move(u) => {
            let l = layout(t);
            let Some(mut pose) = parked(&l, time) else {
                return system_scene(art, t, time, camera(t, aspect), None);
            };
            let a = layout(&tr.from).ship.map_or(pose.at, |(at, _)| at);
            let b = pose.at;
            let e = smooth(u);
            let flat = Vec3::new(b.x - a.x, 0.0, b.z - a.z);
            let way = if flat.length() > 1.0 {
                pose.at = a.lerp(b, e) + Vec3::Y * (34.0 * (PI * e).sin());
                heading(flat)
            } else {
                // The same world: a lap round it, out to the right and back
                // behind it.
                let (r, ang) = (30.0, TAU * e);
                pose.at = b + Vec3::new(ang.sin(), 0.0, ang.cos() - 1.0) * r;
                heading(Vec3::new(ang.cos(), 0.0, -ang.sin()))
            };
            let turn = smooth(u / 0.2) * (1.0 - smooth((u - 0.75) / 0.25));
            pose.yaw = parked_turn().slerp(way, turn);
            let speed = (PI * e).sin();
            pose.drive = 1.0 + 2.5 * speed;
            pose.wake = 2.0 * speed;
            system_scene(art, t, time, camera(t, aspect), Some(pose))
        }
        // The old ship stays parked; light gathers on its deck where your
        // hull stands, and the hull warps off it in a streak.
        Leg::WarpOut(u) => {
            let from = &tr.from;
            let cam = camera(from, aspect);
            let Some(pose) = parked(&layout(from), time) else {
                return system_scene(art, from, time, cam, None);
            };
            let mut s = system_scene(art, from, time, cam, Some(pose));
            let deck = pose.at + Vec3::Y * DECK_H;
            let gather = smooth(u / 0.6);
            motes(
                &mut s,
                deck,
                1.0 - gather,
                (1.0 - gather).min(gather * 4.0),
                time,
            );
            warp_glow(&mut s, deck, gather * (1.0 - smooth((u - 0.6) / 0.15)));
            let go = ((u - 0.6) / 0.4).clamp(0.0, 1.0);
            if go > 0.0 {
                let out = warp_way(cam, deck);
                let head = deck + out * (go * go * DEEP);
                streak(&mut s, deck.lerp(head, 0.6 * go), head, 1.0);
            }
            s
        }
        // On the new ship's deck: the streak comes in, a pulse, and the
        // light scatters off your hull.
        Leg::WarpIn(u) => {
            let cam = camera(t, aspect);
            let Some(pose) = parked(&layout(t), time) else {
                return system_scene(art, t, time, cam, None);
            };
            let mut s = system_scene(art, t, time, cam, Some(pose));
            let deck = pose.at + Vec3::Y * DECK_H;
            let come = smooth(u / 0.35);
            if come < 1.0 {
                let from = deck + warp_way(cam, deck) * DEEP;
                let head = from.lerp(deck, come);
                streak(&mut s, head, from.lerp(head, 0.4 + 0.6 * come), 1.0);
            }
            let k = ((u - 0.3) / 0.7).clamp(0.0, 1.0);
            if k > 0.0 {
                warp_glow(&mut s, deck, 1.0 - smooth(k / 0.6));
                motes(&mut s, deck, smooth(k), 1.0 - smooth(k), time);
            }
            s
        }
    }
}

/// How high over the ship's middle its deck is, where your hull stands.
const DECK_H: f32 = 4.0;
/// Warp light: cold, like a jump's.
const WARP: Vec3 = Vec3::new(0.62, 0.8, 1.0);
const WARP_HOT: Vec3 = Vec3::new(0.9, 0.96, 1.0);

/// Which way your hull warps off a ship at `at` (and comes in onto one
/// from): up and away from the camera.
fn warp_way(cam: Camera, at: Vec3) -> Vec3 {
    (deep(cam, at, 0.25) + Vec3::Y * 0.8).normalize()
}

/// Your hull's light at `at`, `k` (0..1) of its brightest.
fn warp_glow(s: &mut Scene, at: Vec3, k: f32) {
    if k <= 0.0 {
        return;
    }
    s.particles
        .push(Particle::glow(at, 1.5 + 5.0 * k, WARP, 2.5 * k, Vec3::ZERO));
    s.particles.push(Particle::glow(
        at,
        0.8 + 1.2 * k,
        WARP_HOT,
        4.0 * k,
        Vec3::ZERO,
    ));
}

/// Motes of warp light round `at`, `spread` (0..1) of the way out from it,
/// at `k` of their brightest, swirling.
fn motes(s: &mut Scene, at: Vec3, spread: f32, k: f32, time: f32) {
    if k <= 0.0 {
        return;
    }
    const N: usize = 24;
    for i in 0..N {
        let f = i as f32 / N as f32;
        let r = (6.0 + 22.0 * f.sqrt()) * spread + 0.5;
        let ang = TAU * f * 7.0 + time * 2.4 + spread * 3.0;
        let at = at + Vec3::new(ang.cos() * r, (f - 0.5) * 8.0 * spread, ang.sin() * r);
        let swirl = Vec3::new(-ang.sin(), 0.0, ang.cos()) * 2.0;
        s.particles
            .push(Particle::glow(at, 0.45, WARP, (0.8 + f) * k, swirl));
    }
}

/// A streak of warp light from `tail` to `head`, `k` of its brightest.
fn streak(s: &mut Scene, tail: Vec3, head: Vec3, k: f32) {
    let r = 0.9;
    let d = head - tail;
    let half = d.length() * 0.5;
    let stretch = if half > r {
        d.normalize() * (half / r - 1.0)
    } else {
        Vec3::ZERO
    };
    s.particles.push(Particle::glow(
        tail.lerp(head, 0.5),
        r,
        WARP,
        2.0 * k,
        stretch,
    ));
    s.particles
        .push(Particle::glow(head, 1.4, WARP_HOT, 4.0 * k, Vec3::ZERO));
}

/// A jump's flash at `at`, `k` (0..1) of its brightest.
fn flash(s: &mut Scene, at: Vec3, k: f32) {
    if k <= 0.0 {
        return;
    }
    let white = Vec3::new(0.9, 0.95, 1.0);
    s.particles.push(Particle::glow(
        at,
        6.0 + 30.0 * k,
        white,
        3.0 * k,
        Vec3::ZERO,
    ));
    s.particles
        .push(Particle::glow(at, 2.0, white, 4.0 * k, Vec3::X * 60.0 * k));
}

/// Between the stars, `u` (0..1) of the way: the ship side on, bow ahead,
/// and the stars streaming past, longest mid-jump.
fn jump_scene(art: &SystemArt, u: f32, time: f32) -> Scene {
    let camera = Camera {
        pos: Vec3::new(-40.0, 26.0, 150.0),
        target: Vec3::new(-24.0, 0.0, 0.0),
        fov_y: 0.62,
    };
    let mut instances = vec![(
        MeshId::SPHERE,
        Instance::new(
            Mat4::from_scale_rotation_translation(
                Vec3::splat(SPACE_R * 2.0),
                Quat::IDENTITY,
                camera.pos,
            ),
            Vec4::new(0.004, 0.005, 0.009, 1.0),
        ),
    )];
    let mut particles = Vec::new();
    // Up to speed, and back down.
    let speed = (PI * u).sin().max(0.0).powf(0.6);
    let mut h = 0x9E37_79B9u32;
    let mut rnd = || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        (h >> 8) as f32 / 16_777_216.0
    };
    const SPAN: f32 = 900.0;
    for _ in 0..220 {
        let (a, b, c, d) = (rnd(), rnd(), rnd(), rnd());
        let x = (a * SPAN - time * 1400.0).rem_euclid(SPAN) - SPAN * 0.5;
        let at = Vec3::new(x, (b - 0.5) * 300.0, -60.0 - c * 420.0);
        let len = 1.0 + 90.0 * speed * (0.4 + d);
        let color = Vec3::new(0.8 + 0.2 * d, 0.88, 1.0);
        particles.push(Particle::glow(
            at,
            0.4 + 0.6 * d,
            color,
            0.25 + 0.7 * d,
            -Vec3::X * len,
        ));
    }
    let pose = Pose {
        at: Vec3::Y * (time * 1.7).sin() * 0.4,
        yaw: heading(Vec3::new(1.0, 0.0, 0.12)),
        drive: 3.0,
        wake: 5.0 + 4.0 * speed,
    };
    ship_parts(art, pose, &mut instances, &mut particles);
    let atmosphere = Atmosphere {
        sun_dir: Vec3::new(-0.3, 0.6, 0.75).normalize(),
        ..atmosphere(
            &Layout {
                star: Vec3::ZERO,
                worlds: Vec::new(),
                ship: None,
            },
            Star::of(1.0),
        )
    };
    // The jump's own light, cold, round the hull.
    let lights = vec![PointLight {
        pos: Vec3::new(-6.0, 14.0, 26.0),
        color: Vec3::new(0.75, 0.85, 1.0) * 5.0,
        radius: 50.0,
    }];
    let mut s = Scene {
        camera,
        time,
        sun_dir: atmosphere.sun_dir,
        atmosphere,
        shadow_center: Vec3::new(0.0, -1.0e5, 0.0),
        shadow_radius: 1.0,
        instances,
        particles,
        rivers: Default::default(),
        lights,
        ui: Vec::new(),
        world: false,
    };
    flash(
        &mut s,
        Vec3::new(30.0, 0.0, 0.0),
        1.0 - (u / 0.15).clamp(0.0, 1.0),
    );
    flash(
        &mut s,
        Vec3::new(30.0, 0.0, 0.0),
        ((u - 0.85) / 0.15).clamp(0.0, 1.0),
    );
    s
}

/// Who holds most of each world's sites (index into `Faction::ALL`).
fn holders(t: &Theater) -> Vec<usize> {
    (0..(t.planets as usize).max(1))
        .map(|pl| {
            let mut held = [0usize; SIDES];
            for s in t.sites.iter().filter(|s| s.planet as usize == pl) {
                held[s.owner] += 1;
            }
            (0..SIDES).max_by_key(|&f| held[f]).unwrap_or(0)
        })
        .collect()
}

/// Stars all round, far out (fixed, so they don't swim as the view changes).
pub fn stars(eye: Vec3, out: &mut Vec<Particle>) {
    let mut h = 0x2545_f491u32;
    let mut rnd = || {
        h ^= h << 13;
        h ^= h >> 17;
        h ^= h << 5;
        (h >> 8) as f32 / 16_777_216.0
    };
    for _ in 0..STARS {
        let (a, b, c, d) = (rnd(), rnd(), rnd(), rnd());
        let z = a * 2.0 - 1.0;
        let s = (1.0 - z * z).sqrt();
        let dir = Vec3::new(s * (TAU * b).cos(), z, s * (TAU * b).sin());
        let bright = c * c * c;
        let color = Vec3::new(0.85 + 0.15 * d, 0.88, 1.0 - 0.15 * d);
        out.push(Particle::glow(
            eye + dir * (SPACE_R * 0.92),
            0.6 + 1.0 * bright,
            color,
            0.25 + 1.6 * bright,
            Vec3::ZERO,
        ));
    }
}

/// `a` over `b`, `k` of the way.
fn mix(b: Rgba, a: Rgba, k: f32) -> Rgba {
    [
        b[0] + (a[0] - b[0]) * k,
        b[1] + (a[1] - b[1]) * k,
        b[2] + (a[2] - b[2]) * k,
        b[3] + (a[3] - b[3]) * k,
    ]
}

/// A full circle, smooth at any size.
fn ring(p: &mut Painter, c: Vec2, r: f32, width: f32, color: Rgba) {
    let n = ((r * 1.2) as usize).clamp(20, 160);
    let pts: Vec<Vec2> = (0..=n)
        .map(|i| TAU * i as f32 / n as f32)
        .map(|a| c + Vec2::new(a.cos(), a.sin()) * r)
        .collect();
    p.polyline(&pts, width, color);
}

/// A solid disc with a crisp edge.
fn dot(p: &mut Painter, c: Vec2, r: f32, color: Rgba) {
    p.disc(c, r, color, color);
    ring(p, c, r - 0.5, 1.0, color);
}

/// The marks over the system view of `t`, on a screen `w` by `h` logical
/// px, contested site `selected` marked
/// and the one the pointer's `over` ringed. Each contested site's marker is a
/// `Hit::Row` of its index in the list.
/// While a `transfer` is playing, draws its caption instead.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    p: &mut Painter,
    hits: &mut Hits<Hit>,
    t: &Theater,
    transfer: Option<&Transfer>,
    selected: usize,
    over: Option<usize>,
    w: f32,
    h: f32,
) {
    let min = Vec2::new(VIEW_LEFT, VIEW_TOP);
    let max = Vec2::new(w - VIEW_RIGHT, h - VIEW_BOTTOM);
    if let Some((tr, leg)) = transfer.and_then(|tr| tr.leg(t).map(|leg| (tr, leg))) {
        caption(p, t, tr, leg, min, max);
        return;
    }
    let over = over.and_then(|k| t.contested_site(k));
    worlds(p, hits, t, selected, w, h, |p, site, at| {
        if over.is_some_and(|o| std::ptr::eq(o, site)) {
            ring(p, at, 20.0, 1.5, design::TEXT);
        }
    });
    forces(p, t, None, min, max);
}

/// What a battle did to its system (`s`), `time` seconds into the page: the
/// sites changing hands, rung in their new holder's color, the hull bar
/// running from before to now, and on, if it's `ready` to go.
#[allow(clippy::too_many_arguments)]
pub fn aftermath(
    p: &mut Painter,
    s: &TickSummary,
    time: f32,
    ready: bool,
    lit: bool,
    w: f32,
    h: f32,
) -> (Vec2, Vec2) {
    use design::{TITLE, UNIT};
    p.set_halo(None);
    let t = s.at(time);
    let none = usize::MAX;
    worlds(p, &mut Hits::new(), &t, none, w, h, |p, site, at| {
        let Some(k) = s.flips.iter().position(|f| f.site == site.index) else {
            return;
        };
        let since = time - TickSummary::flips_at(k);
        if since < 0.0 {
            return;
        }
        let color = Faction::side(s.flips[k].to).ui();
        // A ring bursting off it, then one that stays.
        let u = (since / 0.9).min(1.0);
        ring(p, at, 15.0 + 40.0 * u, 3.0, with_alpha(color, 1.0 - u));
        p.disc(at, 34.0, with_alpha(color, 0.5), with_alpha(color, 0.0));
        ring(p, at, 19.0, 2.0, color);
    });
    let mid = w * 0.5;
    p.text(Vec2::new(mid, UNIT * 5.0), &s.name, &TITLE, Align::Center);
    let top = UNIT * 12.0;
    let (min, max) = (Vec2::new(VIEW_RIGHT, top), Vec2::new(w - VIEW_RIGHT, h));
    forces(p, &t, Some(s.before()), min, max);
    let size = Vec2::new(UNIT * 26.0, design::BUTTON);
    let at = Vec2::new(mid - size.x * 0.5, h - UNIT * 12.0);
    let go = if ready { "Continue" } else { "Loading" };
    design::button(p, at, size.x, go, ready, lit);
    (at, size)
}

/// How far from a world's middle its sites' marks are, a world drawn `r` in
/// radius: closer in where they're drawn small, so rings don't meet.
fn sites_ring(r: f32) -> f32 {
    r + 30.0 * (r / 45.0).clamp(0.55, 1.0)
}

/// The worlds of `t` with their marks; `under` is called with each site and
/// where its mark goes, before it's drawn.
fn worlds(
    p: &mut Painter,
    hits: &mut Hits<Hit>,
    t: &Theater,
    selected: usize,
    w: f32,
    h: f32,
    under: impl Fn(&mut Painter, &SiteView, Vec2),
) {
    let l = layout(t);
    let vp = camera(t, w / h).view_proj(w / h);
    let at = |v: Vec3| project(vp, v, w, h).map(|(x, y)| Vec2::new(x, y));
    let holders = holders(t);
    // How big a world looks: its radius, projected.
    let right = {
        let c = camera(t, w / h);
        (c.target - c.pos).cross(Vec3::Y).normalize()
    };

    for (pl, &wpos) in l.worlds.iter().enumerate() {
        let (Some(c), Some(edge)) = (at(wpos), at(wpos + right * WORLD_R)) else {
            continue;
        };
        let r = (edge - c).length();
        let tint = Faction::side(holders[pl]).ui();
        let sites: Vec<(usize, &SiteView)> = t
            .sites
            .iter()
            .enumerate()
            .filter(|(_, s)| s.planet as usize == pl)
            .collect();
        // Its shields (#477): up while a generator on it works, a hex
        // shield round it in each holder's colour of a working one, nested
        // when more than one side's is up (each keeps the others out).
        let shield = shield_state(&sites);
        if let Shield::Up(up) = shield {
            for (k, f) in (0..SIDES).filter(|&f| up[f]).enumerate() {
                hex_shield(p, c, r + 10.0 - 5.0 * k as f32, Faction::side(f).ui());
            }
        }

        // Its sites on a ring round it, from the top.
        let ring_r = sites_ring(r);
        let k = sites.len().max(1);
        for (j, &(i, s)) in sites.iter().enumerate() {
            let a = -PI * 0.5 + TAU * j as f32 / k as f32;
            let dir = Vec2::new(a.cos(), a.sin());
            let m = c + dir * ring_r;
            p.line(
                c + dir * (r + 4.0),
                c + dir * (ring_r - 15.0),
                1.0,
                with_alpha(tint, 0.5),
            );
            let row = t.contested.iter().position(|&x| x == i);
            under(p, s, m);
            site_marker(p, m, s, row == Some(selected));
            if let Some(row) = row.filter(|_| s.committed) {
                hits.add(p, m - Vec2::splat(18.0), Vec2::splat(36.0), Hit::Row(row));
            }
        }

        // Your ship's name over it.
        if let Some((ship, _)) = l.ship.filter(|&(_, i)| i == pl)
            && t.ship.as_ref().is_some_and(|s| !s.defend)
            && let (Some(s), Some(name)) = (
                at(ship + Vec3::Y * SHIP_SCALE * 4.5),
                t.ship.as_ref().map(|s| &s.name),
            )
        {
            let style = design::BODY.colored(design::AMBER);
            p.text(s - Vec2::new(0.0, 22.0), name, &style, Align::Center);
        }

        // Defending, you're down there.
        if let (Some(ship), Some((_, over))) = (&t.ship, l.ship)
            && ship.defend
            && over == pl
        {
            let style = design::BODY.colored(design::AMBER);
            let at = Vec2::new(c.x, c.y + ring_r + 52.0);
            p.text(at, &ship.name, &style, Align::Center);
        }

        // Its name.
        let below = Vec2::new(c.x, c.y + ring_r + 30.0);
        p.text(
            below,
            &planet_name(&t.name, pl as u8),
            &design::BODY,
            Align::Center,
        );
    }
}

/// The hull bar, along the top between `min` and `max`: your side's hulls
/// from the left, its mercs' in amber, then everyone else's, up to the right.
/// Against `before`, what's been lost since is a gap between them, and what
/// each side's lost or gained is beside its count. Without `before`, each
/// side's pilots are beside its hulls.
fn forces(p: &mut Painter, t: &Theater, before: Option<[u32; SIDES]>, min: Vec2, max: Vec2) {
    let mut sides: Vec<usize> = (0..SIDES)
        .filter(|&f| t.hulls[f] > 0 || t.held[f] > 0 || before.is_some_and(|b| b[f] > 0))
        .collect();
    sides.sort_by_key(|&f| (f != t.employer, std::cmp::Reverse(t.hulls[f])));
    let now: u32 = sides.iter().map(|&f| t.hulls[f]).sum();
    let was: u32 = before.map_or(0, |b| sides.iter().map(|&f| b[f]).sum());
    let total = now.max(was);
    if total == 0 {
        return;
    }
    let w = (max.x - min.x).min(design::UNIT * 80.0);
    let x0 = (min.x + max.x - w) * 0.5;
    let bar = min.y + design::UNIT * 3.0;
    let wide = |n: u32| w * n as f32 / total as f32;
    let rail = with_alpha(theme::HOT, 0.25);
    if total > now {
        p.rect(Vec2::new(x0, bar), Vec2::new(w, design::UNIT), rail);
    }
    let yours = sides.first().map_or(0, |&f| t.hulls[f]);
    let mut x = x0;
    for (k, &f) in sides.iter().enumerate() {
        let side = Faction::side(f);
        let mercs = t.mercs[f].min(t.hulls[f]);
        let own = t.hulls[f] - mercs;
        let style = design::BODY.colored(side.ui());
        // The others end at the right, however many are left.
        if k == 1 {
            x = x0 + w - wide(now - yours);
        }
        for (n, color) in [(own, side.ui()), (mercs, design::AMBER)] {
            if n > 0 {
                let width = (wide(n) - 2.0).max(1.0);
                p.rect(Vec2::new(x, bar), Vec2::new(width, design::UNIT), color);
            }
            x += wide(n);
        }
        let change = before.map(|b| t.hulls[f] as i64 - b[f] as i64);
        let change = change.filter(|&n| n != 0).map(|n| {
            let color = if n < 0 { theme::HOT } else { design::TEXT };
            (format!("{n:+}"), design::BODY.colored(color))
        });
        // Yours is counted at the left end, theirs at the right.
        let gap = design::UNIT * 2.0;
        if k == 0 {
            let mut at = Vec2::new(x0, min.y);
            // Raiders are all mercs.
            if f != RAID {
                let n = own.to_string();
                at.x += crate::ui::emblem::tagged(p, at, side, &n, &style, Align::Left);
                at.x += gap;
            }
            if mercs > 0 {
                let amber = design::BODY.colored(design::AMBER);
                let n = mercs.to_string();
                at.x += crate::ui::emblem::tagged(p, at, Faction::Company, &n, &amber, Align::Left);
                at.x += gap;
            }
            if before.is_none() {
                pilots(p, at, t.pilots[f], &style, Align::Left);
            }
            if let Some((text, style)) = change {
                p.text(at, &text, &style, Align::Left);
            }
        } else {
            let mut at = Vec2::new(x0 + w, min.y);
            at.y += design::UNIT * 5.5 * (k - 1) as f32;
            if let Some((text, style)) = change {
                at.x -= p.text(at, &text, &style, Align::Right) + gap;
            }
            let n = t.hulls[f].to_string();
            at.x -= crate::ui::emblem::tagged(p, at, side, &n, &style, Align::Right) + gap;
            if before.is_none() {
                pilots(p, at, t.pilots[f], &style, Align::Right);
            }
        }
    }
}

/// A pilot's head and shoulders, then how many, laid out like `Painter::text`.
fn pilots(p: &mut Painter, pos: Vec2, n: u32, style: &TextStyle, align: Align) {
    let text = n.to_string();
    let mark = crate::ui::emblem::mark_width(style);
    let x = match align {
        Align::Left => pos.x,
        Align::Center => pos.x - (mark + measure(&text, style)) * 0.5,
        Align::Right => pos.x - mark - measure(&text, style),
    };
    let k = style.size;
    let c = Vec2::new(x + k * 0.5, pos.y + k * 0.5);
    let arc = |at: Vec2, r: f32, from: f32, sweep: f32| -> Vec<Vec2> {
        (0..=16)
            .map(|i| from + sweep * i as f32 / 16.0)
            .map(|a| at + Vec2::new(a.cos(), a.sin()) * r)
            .collect()
    };
    let head = arc(c - Vec2::new(0.0, k * 0.27), k * 0.25, 0.0, TAU);
    p.polyline(&head, 1.5, style.color);
    let base = c + Vec2::new(0.0, k * 0.55);
    let mut body = arc(base, k * 0.48, PI, PI);
    body.push(body[0]);
    p.polyline(&body, 1.5, style.color);
    p.text(Vec2::new(x + mark, pos.y), &text, style, Align::Left);
}

/// What a contract's for, in caps.
fn job(ship: &Ship) -> &'static str {
    crate::galaxy::theater::job(ship.side, ship.defend)
}

/// What a transfer's caption leads with, `leg` of it toward `t`: the
/// contract that ended, and whether the company renewed it (#386).
pub fn headline(tr: &Transfer, t: &Theater, leg: Leg) -> &'static str {
    let (Some(old), Some(new)) = (&tr.from.ship, &t.ship) else {
        return "NEW CONTRACT";
    };
    let renewed = old.id == new.id
        && old.side == new.side
        && old.realm == new.realm
        && tr.from.system == t.system;
    match (leg, tr.failed) {
        (Leg::Leave(_), false) => "CONTRACT DONE · LEAVING",
        (Leg::Leave(_), true) => "CONTRACT FAILED · LEAVING",
        (Leg::Jump(_), _) => "UNDER WAY",
        (Leg::Arrive(_), _) => "ARRIVING · NEW CONTRACT",
        (Leg::WarpOut(_), _) => "SWITCHING COMPANY · WARPING OUT",
        (Leg::WarpIn(_), _) => "WARPING IN · NEW COMPANY",
        (Leg::Move(_), _) if old.signed == new.signed => "ABOARD ANOTHER SHIP",
        (Leg::Move(_), false) if renewed => "CONTRACT DONE · RENEWED",
        (Leg::Move(_), true) if renewed => "CONTRACT FAILED · RENEWED",
        (Leg::Move(_), false) => "CONTRACT DONE · NEW CONTRACT",
        (Leg::Move(_), true) => "CONTRACT FAILED · NEW CONTRACT",
    }
}

/// What a transfer says over the view: where from and to, a route with
/// the ship along it, and the contract it's going to.
fn caption(p: &mut Painter, t: &Theater, tr: &Transfer, leg: Leg, min: Vec2, max: Vec2) {
    let amber = Faction::Company.ui();
    let mut style = design::SMALL;
    style.color = amber;
    let what = headline(tr, t, leg);
    p.text(
        Vec2::new(min.x + 24.0, min.y + 22.0),
        what,
        &style,
        Align::Left,
    );
    let jumps = tr.jumps(t);
    let world = |th: &Theater| {
        th.ship
            .as_ref()
            .map_or(th.name.clone(), |s| planet_name(&th.name, s.over))
    };
    let employer = |th: &Theater| {
        th.ship.as_ref().map_or(String::new(), |s| match s.side {
            RAID => format!("THE {}", s.name),
            f => format!("{} OF {}", Faction::side(f).name(), s.realm),
        })
    };
    let ship_name = |th: &Theater| {
        th.ship
            .as_ref()
            .map_or(String::new(), |s| format!("THE {}", s.name))
    };
    // The route's ends: the ships for a warp, the systems for a jump, else
    // whose contract.
    let (a, b) = if tr.warp {
        (ship_name(&tr.from), ship_name(t))
    } else if jumps {
        (
            format!("{} SYSTEM", tr.from.name),
            format!("{} SYSTEM", t.name),
        )
    } else {
        (employer(&tr.from), employer(t))
    };
    let head = if jumps {
        format!("{a}  \u{2192}  {b}")
    } else if world(&tr.from) == world(t) {
        format!("STAYING OVER {}", world(t))
    } else {
        format!("{}  \u{2192}  {}", world(&tr.from), world(t))
    };
    p.text(
        Vec2::new(min.x + 24.0, min.y + 38.0),
        &head,
        &design::HEAD,
        Align::Left,
    );
    let mut dim = design::SMALL;
    dim.color = design::TEXT_2;
    if let Some(ship) = &t.ship {
        let realm = Faction::side(ship.side);
        let aboard = match &tr.from.ship {
            Some(old) if old.id != ship.id => format!("ABOARD THE {} · ", ship.name),
            _ => String::new(),
        };
        p.text(
            Vec2::new(min.x + 24.0, min.y + 68.0),
            &format!(
                "{aboard}{} {} · UP TO {} BATTLES",
                match ship.side {
                    RAID => job(ship).to_string(),
                    _ => format!(
                        "HIRED BY THE {} OF {} TO {}",
                        realm.name(),
                        ship.realm,
                        job(ship)
                    ),
                },
                t.name,
                ship.ticks_left
            ),
            &dim,
            Align::Left,
        );
    }

    // The route, along the bottom: from, to, and the ship on its way.
    let y = max.y - LEGEND_H * 0.5;
    let (x0, x1) = (min.x + 40.0, max.x - 40.0);
    let k = smooth(tr.progress(t));
    let ship_x = x0 + (x1 - x0) * k;
    p.line(
        Vec2::new(x0, y),
        Vec2::new(ship_x, y),
        2.0,
        with_alpha(amber, 0.8),
    );
    p.line(Vec2::new(ship_x, y), Vec2::new(x1, y), 1.0, theme::FAINT);
    dot(p, Vec2::new(x0, y), 4.0, design::TEXT_2);
    ring(p, Vec2::new(x1, y), 6.0, 1.5, amber);
    p.text(Vec2::new(x0, y - 24.0), &a, &dim, Align::Left);
    p.text(Vec2::new(x1, y - 24.0), &b, &dim, Align::Right);
    if tr.warp {
        // Just your hull on its way: a mote of warp light.
        let c = Vec2::new(ship_x, y);
        dot(p, c, 3.5, [WARP_HOT.x, WARP_HOT.y, WARP_HOT.z, 1.0]);
        ring(p, c, 7.0, 1.0, [WARP.x, WARP.y, WARP.z, 0.6]);
    } else {
        ship_glyph(p, Vec2::new(ship_x, y), 0.5);
    }
}

/// The two title lines of the contract summary card: "CONTRACT DONE" or
/// "CONTRACT FAILED", and a short result like "CARIDIS TAKEN" (#414).
pub fn verdict(from: &Theater, e: &Ended) -> (&'static str, String) {
    let world = from
        .ship
        .as_ref()
        .map_or(from.name.clone(), |s| planet_name(&from.name, s.over));
    let head = if e.outcome.won() {
        "CONTRACT DONE"
    } else {
        "CONTRACT FAILED"
    };
    let how = match e.outcome {
        Outcome::Won if e.loot.is_some() => format!("{} PLUNDERED", from.name),
        Outcome::Spent if e.loot.is_some() => "DRIVEN OFF".to_string(),
        Outcome::Won if e.defend => format!("{world} HELD"),
        Outcome::Won => format!("{} TAKEN", from.name),
        Outcome::Fell => format!("{world} FELL"),
        Outcome::Spent => "HULLS SPENT".to_string(),
        Outcome::Gone => "EMPLOYER GONE".to_string(),
        Outcome::Expired => "OUT OF TIME".to_string(),
    };
    (head, how)
}

/// The contract summary (#414), a page over the system the contract was in
/// (`from`): how it ended (`e`), what it cost, and CONTINUE.
pub fn summary(
    p: &mut Painter,
    hits: &mut Hits<Hit>,
    from: &Theater,
    e: &Ended,
    lit: bool,
    w: f32,
    h: f32,
) {
    use design::{BODY, HEAD, SMALL, TEXT, TEXT_2, TITLE, UNIT};
    p.set_halo(None);
    // The system's still there, knocked back.
    p.rect(Vec2::ZERO, Vec2::new(w, h), [0.0, 0.0, 0.0, 0.35]);
    let mid = w * 0.5;
    let (head, how) = verdict(from, e);
    let tone = if e.outcome.won() {
        design::AMBER
    } else {
        theme::HOT
    };
    let mut y = UNIT * 8.0;
    let style = TITLE.colored(tone);
    p.text(Vec2::new(mid, y), head, &style, Align::Center);
    y += UNIT * 5.0;
    let style = BODY.colored(TEXT_2);
    p.text(Vec2::new(mid, y), &how, &style, Align::Center);
    // What it cost, and the way on, under the system.
    y = h - UNIT * 24.0;
    let battles = e.tick.saturating_sub(e.signed).max(1).to_string();
    let mut facts = vec![
        ("Battles", battles),
        ("Hulls lost", format!("{} / {}", e.lost, e.committed)),
    ];
    if e.own.of > 0 {
        let gone = e.own.of - e.own.left.min(e.own.of);
        facts.push(("Yours lost", format!("{gone} / {}", e.own.of)));
    }
    if let Some(cr) = e.loot {
        facts.push(("Company took", format!("{cr} cr")));
    }
    let pitch = UNIT * 24.0;
    let n = facts.len() as f32;
    for (k, (name, value)) in facts.iter().enumerate() {
        let x = mid + (k as f32 - (n - 1.0) * 0.5) * pitch;
        let at = Vec2::new(x, y);
        p.text(at, value, &HEAD.colored(TEXT), Align::Center);
        let at = at + Vec2::Y * UNIT * 4.0;
        p.text(at, name, &SMALL.colored(TEXT_2), Align::Center);
    }
    y += UNIT * 9.0;
    let size = Vec2::new(UNIT * 26.0, design::BUTTON);
    let min = Vec2::new(mid - size.x * 0.5, y);
    design::button(p, min, size.x, "Continue", true, lit);
    hits.add(p, min, size, Hit::Continue);
}

/// A jump's flash over the whole screen (`w` by `h`), at the cuts between
/// its legs: under the panel, so it stays readable.
pub fn veil(p: &mut Painter, t: &Theater, transfer: Option<&Transfer>, w: f32, h: f32) {
    let Some(leg) = transfer.and_then(|tr| tr.leg(t)) else {
        return;
    };
    let k = match leg {
        Leg::Leave(u) => (u - 0.88) / 0.12,
        Leg::Jump(u) => (1.0 - u / 0.12).max((u - 0.88) / 0.12),
        Leg::Arrive(u) => 1.0 - u / 0.12,
        Leg::Move(_) => 0.0,
        Leg::WarpOut(u) => (u - 0.9) / 0.1,
        Leg::WarpIn(u) => 1.0 - u / 0.1,
    }
    .clamp(0.0, 1.0);
    if k > 0.0 {
        p.rect(Vec2::ZERO, Vec2::new(w, h), [0.88, 0.92, 1.0, 0.9 * k]);
    }
}

/// A company ship at `at`, `k` times its size: a long hull, bow to the
/// right, its drives aglow at the stern, in the Company's amber.
fn ship_glyph(p: &mut Painter, at: Vec2, k: f32) {
    let amber = Faction::Company.ui();
    let pts: Vec<Vec2> = [
        (30.0, 0.0),
        (16.0, -6.0),
        (-6.0, -6.0),
        (-12.0, -11.0),
        (-22.0, -11.0),
        (-20.0, -5.0),
        (-24.0, -5.0),
        (-24.0, 5.0),
        (-20.0, 5.0),
        (-22.0, 11.0),
        (-12.0, 11.0),
        (-6.0, 6.0),
        (16.0, 6.0),
        (30.0, 0.0),
    ]
    .iter()
    .map(|&(x, y)| at + Vec2::new(x, y) * k)
    .collect();
    // Drives, then the hull's fill and outline.
    for dy in [-2.5, 2.5] {
        let d = at + Vec2::new(-27.0, dy) * k;
        p.disc(d, 6.0 * k, with_alpha(amber, 0.5), with_alpha(amber, 0.0));
    }
    p.rect(
        at + Vec2::new(-20.0, -4.5) * k,
        Vec2::new(36.0, 9.0) * k,
        mix(BG, amber, 0.25),
    );
    p.polyline(&pts, 1.5, amber);
    p.line(
        at + Vec2::new(-6.0, 0.0) * k,
        at + Vec2::new(14.0, 0.0) * k,
        1.0,
        mix(BG, amber, 0.6),
    );
}

/// The state a world's shields are in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shield {
    /// No generator on it.
    None,
    /// Every generator on it is damaged.
    Down,
    /// A generator on it works: which sides hold a working one.
    Up([bool; SIDES]),
}

/// The shields of a world with these `sites`.
fn shield_state(sites: &[(usize, &SiteView)]) -> Shield {
    let mut up = [0usize; SIDES];
    let mut any = false;
    for (_, s) in sites.iter().filter(|(_, s)| s.is_shield()) {
        any = true;
        if !s.damaged() {
            up[s.owner] += 1;
        }
    }
    match up.iter().any(|&n| n > 0) {
        true => Shield::Up(up.map(|n| n > 0)),
        false if any => Shield::Down,
        false => Shield::None,
    }
}

/// A hex shield of radius `r` round `c` in `color`: a faint bubble, its
/// edge, and a honeycomb of hairlines over it.
fn hex_shield(p: &mut Painter, c: Vec2, r: f32, color: Rgba) {
    p.disc(c, r, with_alpha(color, 0.0), with_alpha(color, 0.07));
    // Pointy-topped cells, each edge drawn once (shared edges would show
    // twice as bright), the ones wholly inside the bubble.
    let size = (r / 4.5).clamp(5.0, 11.0);
    let corner = |at: Vec2, k: usize| {
        let a = PI / 6.0 + PI / 3.0 * k as f32;
        at + Vec2::new(a.cos(), a.sin()) * size
    };
    let (dx, dy) = (3f32.sqrt() * size, 1.5 * size);
    let n = (r / dy).ceil() as i32 + 1;
    let mut seen = std::collections::HashSet::new();
    let line = with_alpha(color, 0.08);
    for row in -n..=n {
        for col in -n..=n {
            let at = c + Vec2::new(dx * (col as f32 + 0.5 * (row & 1) as f32), dy * row as f32);
            for k in 0..6 {
                let (a, b) = (corner(at, k), corner(at, k + 1));
                if (a - c).length() > r || (b - c).length() > r {
                    continue;
                }
                let mid = (a + b) * 0.5;
                if seen.insert(((mid.x * 4.0).round() as i32, (mid.y * 4.0).round() as i32)) {
                    p.line(a, b, 1.0, line);
                }
            }
        }
    }
    ring(p, c, r, 1.2, with_alpha(color, 0.6));
}

/// What kind of site it is, as a small glyph in `color` at `at`.
fn glyph(p: &mut Painter, at: Vec2, s: &SiteView, color: Rgba) {
    if s.is_shield() {
        // A dome on its base (smooth: `Painter::arc` is coarse this small).
        let base = at + Vec2::new(0.0, 3.5);
        let dome: Vec<Vec2> = (0..=16)
            .map(|i| PI + PI * i as f32 / 16.0)
            .map(|a| base + Vec2::new(a.cos(), a.sin()) * 7.0)
            .collect();
        p.polyline(&dome, 1.6, color);
        p.line(
            base + Vec2::new(-9.0, 0.0),
            base + Vec2::new(9.0, 0.0),
            1.6,
            color,
        );
    } else if s.kind_name() == crate::galaxy::theater::CRYSTAL_MINE {
        p.polyline(
            &[
                at + Vec2::new(0.0, -7.0),
                at + Vec2::new(5.5, 0.0),
                at + Vec2::new(0.0, 7.0),
                at + Vec2::new(-5.5, 0.0),
                at + Vec2::new(0.0, -7.0),
            ],
            1.5,
            color,
        );
    } else if s.hoard.is_some() {
        // A cube, seen from over a corner.
        let on = |x: f32, y: f32| at + Vec2::new(x, y) * 7.0;
        let (w, h) = (0.87, 0.5);
        let rim = [
            (0.0, -1.0),
            (w, -h),
            (w, h),
            (0.0, 1.0),
            (-w, h),
            (-w, -h),
            (0.0, -1.0),
        ];
        p.polyline(&rim.map(|(x, y)| on(x, y)), 1.5, color);
        for (x, y) in [(-w, -h), (w, -h), (0.0, 1.0)] {
            p.line(on(0.0, 0.0), on(x, y), 1.5, color);
        }
    } else if s.kind == crate::galaxy::SiteKind::Outpost {
        // A flag.
        p.line(
            at + Vec2::new(-4.0, -7.0),
            at + Vec2::new(-4.0, 7.0),
            1.5,
            color,
        );
        p.polyline(
            &[
                at + Vec2::new(-4.0, -7.0),
                at + Vec2::new(6.0, -3.5),
                at + Vec2::new(-4.0, 0.0),
            ],
            1.5,
            color,
        );
    } else {
        p.rect_outline(at - Vec2::splat(5.5), Vec2::splat(11.0), 1.5, color);
    }
}

fn site_marker(p: &mut Painter, at: Vec2, s: &SiteView, selected: bool) {
    let owner = Faction::side(s.owner).ui();
    // A damaged generator is a ghost of itself.
    let color = if s.damaged() {
        mix(BG, owner, 0.4)
    } else {
        owner
    };
    // Yours to fight: ringed, in amber once it's picked.
    dot(p, at, 15.0, BG);
    if s.committed {
        let c = if selected { design::AMBER } else { theme::HOT };
        ring(p, at, 15.0, if selected { 3.0 } else { 1.5 }, c);
    }
    glyph(p, at, s, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theater(planets: u8) -> Theater {
        Theater {
            system: 7,
            name: "TEST".into(),
            employer: 0,
            planets,
            starlight: 1.0,
            mercs: [0; 5],
            hulls: [0; 5],
            pilots: [0; 5],
            held: [0; 5],
            tiers: [0; 5],
            sites: Vec::new(),
            contested: Vec::new(),
            tick: 0,
            ship: None,
        }
    }

    /// The star and every world, with room for their rings of sites, land
    /// in the view right of the panel, on any screen shape.
    #[test]
    fn the_system_fills_the_view_on_any_screen() {
        for planets in 1..=MAX_PLANETS as u8 {
            let t = theater(planets);
            let l = layout(&t);
            for aspect in [5.0 / 4.0, 16.0 / 10.0, 16.0 / 9.0, 21.0 / 9.0, 32.0 / 9.0] {
                let (w, h) = (REF_HEIGHT * aspect, REF_HEIGHT);
                let cam = camera(&t, aspect);
                let vp = cam.view_proj(aspect);
                // Everything inside the black round the camera.
                for &p in l.worlds.iter().chain([&l.star]) {
                    assert!((p - cam.pos).length() < SPACE_R * 0.8);
                }
                let (sx, _) = project(vp, l.star, w, h).unwrap();
                assert!(sx > VIEW_LEFT + 60.0, "star at {sx} ({planets}, {aspect})");
                for &p in &l.worlds {
                    let (x, y) = project(vp, p, w, h).unwrap();
                    assert!(
                        x > VIEW_LEFT + 60.0 && x < w - VIEW_RIGHT - 60.0,
                        "world at x {x} ({planets} worlds, aspect {aspect})"
                    );
                    assert!(y > VIEW_TOP + 100.0 && y < h - VIEW_BOTTOM - LEGEND_H - 100.0);
                }
            }
        }
    }

    /// A system's stars never run into each other or the first world, and
    /// stay in the view.
    #[test]
    fn suns_keep_clear() {
        let t = theater(3);
        for system in 0..300 {
            for time in (0..40).map(|k| k as f32 * 7.0) {
                let all = suns(system, [0.1, 1.0, 8.0][system % 3], time);
                for (i, &(at, r, _)) in all.iter().enumerate() {
                    for &(b, q, _) in &all[..i] {
                        assert!(at.distance(b) > r + q, "system {system} at {time}");
                    }
                    assert!((at.length() + r) * STAR_R < ORBIT0 - WORLD_R);
                    let aspect = 16.0 / 9.0;
                    let vp = camera(&t, aspect).view_proj(aspect);
                    let (x, _) = project(vp, at * STAR_R, REF_HEIGHT * aspect, REF_HEIGHT).unwrap();
                    assert!(x > VIEW_LEFT, "star at {x} in system {system}");
                }
            }
        }
    }

    /// However many sites they have, no world's marks reach the next's.
    #[test]
    fn rings_of_sites_dont_meet() {
        for planets in 2..=MAX_PLANETS as u8 {
            let t = theater(planets);
            let l = layout(&t);
            for aspect in [5.0 / 4.0, 4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0, 32.0 / 9.0] {
                let (w, h) = (REF_HEIGHT * aspect, REF_HEIGHT);
                let cam = camera(&t, aspect);
                let vp = cam.view_proj(aspect);
                let at = |v: Vec3| project(vp, v, w, h).map(Vec2::from).unwrap();
                let right = (cam.target - cam.pos).cross(Vec3::Y).normalize();
                // Each world's middle, and how far out its marks reach.
                let rings: Vec<(Vec2, f32)> = l
                    .worlds
                    .iter()
                    .map(|&v| {
                        let r = (at(v + right * WORLD_R) - at(v)).length();
                        (at(v), sites_ring(r) + 18.0)
                    })
                    .collect();
                for k in 1..rings.len() {
                    let ((a, ra), (b, rb)) = (rings[k - 1], rings[k]);
                    let room = (b - a).length() - ra - rb;
                    assert!(room >= 0.0, "{room} px, world {k} of {planets}, {aspect}");
                }
            }
        }
    }

    /// The parked heading is the one the ship always had: bow toward the star.
    #[test]
    fn a_world_is_shielded_while_a_generator_on_it_works() {
        let site = |owner: usize, damaged: bool| SiteView {
            owner,
            kind: crate::galaxy::SiteKind::Shield { damaged },
            ..SiteView::example(true)
        };
        let mine = SiteView::example(false);
        let (a, b, c) = (site(2, true), site(1, false), site(3, true));
        assert_eq!(shield_state(&[(0, &mine)]), Shield::None);
        assert_eq!(shield_state(&[(0, &a), (1, &c), (2, &mine)]), Shield::Down);
        let up = |sides: &[usize]| Shield::Up(std::array::from_fn(|f| sides.contains(&f)));
        assert_eq!(shield_state(&[(0, &a), (1, &b), (2, &mine)]), up(&[1]));
        // Each side holding a working one: both are up, not just one.
        let d = site(0, false);
        assert_eq!(shield_state(&[(0, &d), (1, &b), (2, &mine)]), up(&[0, 1]));
    }

    #[test]
    fn parked_yaw_is_bow_to_the_star() {
        let want = Quat::from_rotation_y(PI + 0.45);
        assert!(PARKED_YAW.dot(want).abs() > 0.99999);
        let bow = PARKED_YAW * Vec3::X;
        assert!(bow.x < -0.8, "{bow}");
    }

    /// A transfer is a change of ship, contract or system, not of tick.
    #[test]
    fn what_counts_as_a_transfer() {
        let mut a = theater(2);
        a.ship = Some(Ship {
            id: 1,
            name: "TEST".into(),
            over: 0,
            realm: "R".into(),
            side: 0,
            defend: false,
            ticks_left: 10,
            signed: 4,
            committed: 0,
            own: Default::default(),
            pay: (0, 0),
            ended: Vec::new(),
        });
        let mut b = a.clone();
        b.tick += 3;
        b.ship.as_mut().unwrap().ticks_left = 7;
        assert!(!Transfer::between(&a, &b));
        let mut c = b.clone();
        c.ship.as_mut().unwrap().id = 2;
        assert!(Transfer::between(&a, &c));
        let mut d = b.clone();
        d.system = 8;
        assert!(Transfer::between(&a, &d));
        assert!(!Transfer::between(&theater(2), &d), "not from no ship");
        let tr = Transfer::new(a.clone());
        assert!(tr.jumps(&d) && !tr.jumps(&c));
        assert!(tr.length(&d) > tr.length(&c));
    }
    /// The caption says whether the contract that ended was renewed (#386).
    #[test]
    fn the_caption_tells_a_renewal() {
        let mut a = theater(3);
        a.ship = Some(Ship {
            id: 4,
            name: "A".into(),
            over: 1,
            realm: "KALARUN".into(),
            side: 0,
            defend: false,
            ticks_left: 0,
            signed: 10,
            committed: 0,
            own: Default::default(),
            pay: (0, 0),
            ended: Vec::new(),
        });
        let tr = Transfer::new(a.clone());
        let mut renewed = a.clone();
        renewed.ship.as_mut().unwrap().signed = 16;
        assert_eq!(
            headline(&tr, &renewed, Leg::Move(0.0)),
            "CONTRACT DONE · RENEWED"
        );
        let mut other = renewed.clone();
        other.ship.as_mut().unwrap().realm = "GORGAL".into();
        assert_eq!(
            headline(&tr, &other, Leg::Move(0.0)),
            "CONTRACT DONE · NEW CONTRACT"
        );
        let mut ship = a.clone();
        ship.ship.as_mut().unwrap().id = 5;
        assert_eq!(headline(&tr, &ship, Leg::Move(0.0)), "ABOARD ANOTHER SHIP");
        assert_eq!(
            headline(&tr, &renewed, Leg::Leave(0.0)),
            "CONTRACT DONE · LEAVING"
        );
    }
}
