//! Team fights: two factions, five-minute rounds, no friendly fire; each side
//! spawns at its own base. Under the Attrition contract (a raid on an enemy
//! camp) the side that costs the other most hulls wins; under Hold, the side
//! that holds the site longest (`hold`).
//!
//! A battle drawn from the galaxy (`galaxy::battle`) gives each side a hull
//! allocation: every tank it puts in play is one, and when they're spent it
//! has no more. A side out of hulls and tanks is out of the fight, and the
//! last side still in wins whatever the objective says.
//!
//! Wraps the physics `World` with what a fight needs: shells in flight, hull
//! health, kills and deaths, respawns, the round clock, and the bots. Tank 0
//! is the player, on side 0; bots fill both sides.

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use rapier3d::parry::query::details::ShapeCastOptions;
use rapier3d::prelude::{Ball, Collider, ColliderHandle, Pose, QueryFilter, Ray};

use crate::ai::{self, Bot, Brain, Contact, NavGrid, Objective};
use crate::arrival::{ARRIVAL_TIME, Arrival};
use crate::economy::Levels;
use crate::faction::Faction;
use crate::fx;
use crate::game::DT;
use crate::hold::{self, Hold};
use crate::map::Map;
use crate::mission::Contract;
use crate::raid::{self, Raid};
use crate::render::mesh::{Instance, MeshId};
use crate::render::{Particle, PointLight};
use crate::repair::Repairs;
use crate::rng::Rng;
use crate::sim::{Command, GRAVITY, HullKind, Tank, TurretKind, World, wrap_angle, yaw_of};

pub const ROUND_TIME: f32 = 300.0;
/// Seconds dead before a tank comes back: long enough that dying costs you.
pub const RESPAWN_TIME: f32 = 10.0;
/// Tanks wear their own paint, not their side's color: sides are told apart
/// by their markers on the HUD. The player's tank is painted over in the
/// Company's (see `Tank::company`).
pub const TANK_PAINT: Vec3 = Vec3::ONE;
/// Freshly spawned tanks can't be hurt (and bots ignore them) for this long.
pub const SPAWN_SHIELD: f32 = 2.0;
/// Imperium cannon shots land the moment they're fired (a raycast); this is
/// only how fast the tracer they leave is drawn flying to where they landed, m/s.
pub const TRACER_SPEED: f32 = 1500.0;
/// How far an Imperium shot reaches: corner to corner of the biggest map, m.
pub const CANNON_RANGE: f32 = 500.0;
/// Length of that tracer's streak, m: about a frame's flight.
const TRACER_STREAK: f32 = 22.0;
/// ...and how long it lingers, fading, once it's reached where the shot
/// landed, s (at close range the flight itself is shorter than a frame).
const TRACER_FADE: f32 = 0.08;
/// Aim assist: a tank this close (horizontally, radians) to the gun line gets it.
const ASSIST_CONE: f32 = 0.09;
/// ...and the most it bends the gun to the side to hit it (1 degree).
const ASSIST_NUDGE: f32 = 0.017_453_3;
/// How far inside a tank's edge a gun just missing it is put on, m.
const ASSIST_INSET: f32 = 0.25;
const ASSIST_RANGE: f32 = 150.0;
pub const FEED_TIME: f32 = 6.0;
/// Knocked off the edge this soon after a hit: the hit gets the kill, s.
const FALL_CREDIT: f32 = 6.0;
/// A broken Vigil keeps running: at full strength for this long, s...
pub const HUSK_STRONG: f32 = 2.0;
/// ...then its speed and firepower fade out over this long, s.
pub const HUSK_FADE: f32 = 3.0;
/// A husk's cracked bell tolls this often while it runs, s.
pub const HUSK_TOLL: f32 = 1.25;
/// Renown with your employer for each enemy the player kills, paid the moment it dies.
pub const KILL_RENOWN: u32 = 10;
/// How long a renown popup stays on screen, seconds.
pub const RENOWN_POP_TIME: f32 = 2.0;
/// How long a scrap popup stays up: a little longer, it has more to read.
pub const SCRAP_POP_TIME: f32 = 2.6;

/// Weapon numbers per turret.
#[derive(Clone, Copy)]
pub struct Gun {
    /// Per shot; for a beam, per second of contact.
    pub damage: f32,
    /// Seconds between shots (0 for a beam). For a spin-up gun, at full spin.
    pub reload: f32,
    /// Spin-up guns: seconds of holding the trigger from still to full spin.
    /// They fire from the first moment, but slowly (`SPOOL_FLOOR`). 0: none.
    pub spool: f32,
    /// Charge guns: seconds of holding the trigger before the shot goes,
    /// which it does by itself. Letting go first cancels it. 0: none.
    pub charge: f32,
    pub action: Action,
}

/// A spin-up gun's fire rate when it's barely turning, as a fraction of full.
pub const SPOOL_FLOOR: f32 = 0.3;

/// A cancelled charge drains away over this long, s (the bell exhales)...
pub const CHARGE_DRAIN: f32 = 0.4;
/// ...and the gun can't start another for this long, s.
pub const CHARGE_LOCK: f32 = 0.5;
/// While a charge builds, the tank braces: drive and traverse are cut to
/// this share.
pub const CHARGE_BRACE: f32 = 0.4;
/// What a Knell's toll hands the tank it lands on, N·s: more than it kicks
/// its own hull back with (`TurretKind::recoil`).
pub const KNELL_KNOCK: f32 = 200_000.0;
/// ...thrown up as well as away: this much lift per unit of shove.
const KNELL_LIFT: f32 = 0.3;
/// A toll strikes any tank this close to its path, m: it's a wide ring of
/// sound and light, not a slug.
const TOLL_RADIUS: f32 = 1.4;

#[derive(Clone, Copy)]
pub enum Action {
    /// Fires projectiles.
    Shell(ShellSpec),
    /// A hitscan beam for as long as the trigger is held, until it overheats.
    /// Firing makes one unit of heat a second; the tank holds as much as its
    /// hull's and turret's thermal mass together (`heat_capacity`), and sheds
    /// it at the flat `COOL_RATE`. Once overheated the beam stays locked until
    /// it has cooled all the way.
    Beam {
        range: f32,
        /// The turret's share of the heat capacity: seconds of fire.
        thermal_mass: f32,
    },
}

#[derive(Clone, Copy)]
pub struct ShellSpec {
    /// Muzzle speed, m/s.
    pub speed: f32,
    /// Seconds before it fizzles out.
    pub life: f32,
    /// Multiple of real gravity (negative rises, like flame).
    pub gravity: f32,
    /// Times it ricochets off walls and ground before it's spent.
    pub bounces: u8,
    /// Random aim jitter per shot, radians.
    pub spread: f32,
    pub look: Look,
    /// Lands the instant it's fired, along a straight line out to its range
    /// (`speed * life`): no travel time to lead, nothing to dodge. What flies
    /// afterwards is only its tracer, which hits nothing.
    pub instant: bool,
}

/// How a projectile is drawn, and how hard it lands.
#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    /// Orange cannon tracer streak.
    Tracer,
    /// A ball of plasma, `size` m across, held in its own skin.
    Plasma { size: f32 },
    /// A dart of plasma, `size` m long.
    Bolt { size: f32 },
    /// A puff of crystal fire that swells as it flies.
    Flame,
    /// A Knell's toll: a ring of crystal light and sound, `TOLL_RADIUS` wide.
    Toll,
}

/// How big a flame puff is drawn (its scale, m) at `f` of its life: small
/// at the nozzle, swelling, then guttering out.
fn flame_size(f: f32) -> f32 {
    (0.3 + f * 2.6) * (1.0 - f * f * f).max(0.0).sqrt()
}

/// A puff is drawn as a billow of flame `FLAME_PUFF` `flame_size` across
/// (see `glow_particles`), whose lumps thin out at about 0.88 of that, so
/// the fire it shows reaches about this far.
const FLAME_BODY: f32 = 0.7;
const FLAME_PUFF: f32 = FLAME_BODY / 0.88;

/// How far from its centre a flame puff burns: the fire it shows.
fn flame_reach(s: &Shell) -> f32 {
    FLAME_BODY * flame_size(s.age / s.spec.life)
}

/// Crystal fire hottest at the nozzle: a fierce, still-blue white.
const FLAME_HOT: Vec3 = Vec3::new(0.5, 0.78, 1.0);
/// Crystal fire at its fullest: a deep, saturated blue, richer than the
/// crystal's own light so the stream holds its colour against bright sand.
const FLAME_BODY_BLUE: Vec3 = Vec3::new(0.12, 0.36, 1.0);
/// Crystal fire dying out: deep violet.
const FLAME_DYING: Vec3 = Vec3::new(0.32, 0.14, 0.95);

/// The colour of a Hymn puff `f` of the way through its life: white-blue
/// off the nozzle, deep crystal blue through its body, violet as it goes out.
fn flame_color(f: f32) -> Vec3 {
    if f < 0.3 {
        FLAME_HOT.lerp(FLAME_BODY_BLUE, f / 0.3)
    } else {
        FLAME_BODY_BLUE.lerp(FLAME_DYING, ((f - 0.3) / 0.7).min(1.0).powf(1.5))
    }
}

/// One puff of a Hymn's stream, drawn at `p` flying along `d`, faded in by
/// `born`. Holy fire, not a gas jet: a fierce self-lit billow that holds its
/// blue to the end, a white-hot heart through its first half, a wide aura
/// of crystal light round it, and sparks of shard that rise off it like
/// embers off a censer. The billows stay round: the stream bends as the
/// turret swings, but each puff flies straight, so one drawn out along its
/// flight would cut across the tongue.
fn crystal_flame(s: &Shell, p: Vec3, d: Vec3, born: f32, out: &mut Vec<Particle>) {
    let f = (s.age / s.spec.life).min(1.0);
    let size = flame_size(f) * FLAME_PUFF;
    // Burns at full strength most of its life, then goes out quickly.
    let heat = (1.0 - f * f).max(0.0).powf(0.7);
    // Its lumps roll over as it flies, so the tongue writhes.
    let churn = s.seed + s.age * 0.35;
    let flicker = 0.88 + 0.12 * (s.age * 31.0 + s.seed * 17.0).sin();
    out.push(Particle::fire(
        p,
        size,
        flame_color(f),
        2.3 * heat * flicker * born,
        Vec3::ZERO,
        churn,
    ));
    // A second, tighter billow inside it, turned the other way: the fire
    // is thick, not a single veil.
    out.push(Particle::fire(
        p,
        size * 0.62,
        flame_color(f * 0.7),
        1.8 * heat * born,
        Vec3::ZERO,
        churn + 0.5,
    ));
    // The white-hot heart, carried well down the stream.
    if f < 0.6 {
        let hot = 1.0 - f / 0.6;
        out.push(Particle::glow(
            p,
            (size * 0.4).max(0.25),
            CRYSTAL_HOT,
            2.2 * hot * born,
            Vec3::ZERO,
        ));
    }
    // An aura of crystal light round it: the fire lights the air.
    out.push(Particle::glow(
        p,
        size * 1.5,
        CRYSTAL,
        0.35 * heat * born,
        Vec3::ZERO,
    ));
    // Sparks of shard: two in most puffs, rising off the fire and
    // twinkling as they tumble.
    for k in 0..2 {
        let pick = (s.seed * (7.31 + k as f32 * 3.17)).fract();
        if pick > 0.7 || f < 0.08 {
            continue;
        }
        let a = s.seed * 40.0 + k as f32 * 2.4 + s.age * 5.0;
        let side = d.any_orthonormal_vector();
        let out_dir = Quat::from_axis_angle(d, a) * side;
        let rise = Vec3::Y * s.age * (1.5 + pick * 2.0);
        let twinkle = 0.4 + 0.6 * (s.age * 23.0 + s.seed * 50.0 + k as f32).sin().max(0.0);
        out.push(Particle::glow(
            p + out_dir * size * (0.5 + 0.4 * pick) + rise,
            0.08,
            CRYSTAL_HOT,
            5.0 * twinkle * (1.0 - f),
            (Vec3::Y + out_dir * 0.5).normalize_or_zero() * 2.5,
        ));
    }
}

/// An Ammeth orb shrinks a little at every skip.
/// A plasma orb's solid heart, as a radius per unit of its `size`: drawn as
/// a sphere `size * 0.26` across (see `effect_instances`), and it hits as one.
const HEART: f32 = 0.13;

fn plasma_shrink(s: &Shell) -> f32 {
    let spent = 1.0 - s.bounces as f32 / s.spec.bounces.max(1) as f32;
    1.0 - 0.18 * spent
}

/// Ithessar plasma.
const PLASMA: Vec3 = crate::tank::ithessar::PLASMA;
const PLASMA_HOT: Vec3 = crate::tank::ithessar::PLASMA_HOT;
/// Resonant crystal light (husks, their burst).
const CRYSTAL: Vec3 = crate::tank::resonant::CRYSTAL_LIGHT;
const CRYSTAL_HOT: Vec3 = crate::tank::resonant::CRYSTAL_LIGHT_HOT;
/// Uthenn laser green.
const LASER: Vec3 = crate::tank::uthenn::LASER_LIGHT;
/// Heat a beam sheds per second, the same for every tank.
pub const COOL_RATE: f32 = 1.35;
/// A beam does full damage out to this fraction of its range...
const BEAM_FULL: f32 = 0.4;
/// ...and this fraction of it at full range.
const BEAM_FAR: f32 = 0.6;
/// A beam bends onto an enemy this close (radians) to where it's aimed.
const BEAM_ASSIST: f32 = 0.035;

/// How fast Ithessar plasma flies, orbs and darts alike, m/s.
const PLASMA_SPEED: f32 = 85.5;

impl Gun {
    pub fn dps(&self) -> f32 {
        match self.action {
            Action::Beam { .. } => self.damage,
            Action::Shell(_) => self.damage / self.reload,
        }
    }

    pub fn range(&self) -> f32 {
        match self.action {
            Action::Beam { range, .. } => range,
            Action::Shell(s) => s.speed * s.life,
        }
    }

    /// Projectile speed for leading a target (beams and instant shots land
    /// at once).
    pub fn speed(&self) -> f32 {
        match self.action {
            Action::Beam { .. } => f32::INFINITY,
            Action::Shell(s) if s.instant => f32::INFINITY,
            Action::Shell(s) => s.speed,
        }
    }

    /// Projectile drop, m/s².
    pub fn gravity(&self) -> f32 {
        match self.action {
            Action::Beam { .. } => 0.0,
            Action::Shell(s) if s.instant => 0.0,
            Action::Shell(s) => s.gravity * GRAVITY,
        }
    }
}

pub fn gun(kind: TurretKind) -> Gun {
    let cannon = ShellSpec {
        speed: TRACER_SPEED,
        life: CANNON_RANGE / TRACER_SPEED,
        gravity: 0.0,
        bounces: 0,
        spread: 0.0,
        look: Look::Tracer,
        instant: true,
    };
    match kind {
        // Imperium long rail cannon: hits hard, slow to reload, lands instantly.
        TurretKind::Kontos => Gun {
            damage: 38.0,
            reload: 1.4,
            spool: 0.0,
            charge: 0.0,
            action: Action::Shell(cannon),
        },
        // Imperium twin short guns: light hits, alternating barrels, fast;
        // land instantly too.
        TurretKind::Pelekys => Gun {
            damage: 15.0,
            reload: 0.5,
            spool: 0.0,
            charge: 0.0,
            action: Action::Shell(cannon),
        },
        // Ithessar: an orb of plasma charged in a crystal cradle. It skips
        // off walls and ground, a little weaker each time. Slow enough to
        // dodge at range, so each one that lands hits hard. It flies about
        // 129 m before it fades.
        TurretKind::Ammeth => Gun {
            damage: 48.0,
            reload: 1.2,
            spool: 0.0,
            charge: 0.0,
            action: Action::Shell(ShellSpec {
                speed: PLASMA_SPEED,
                life: 129.2 / PLASMA_SPEED,
                gravity: 0.0,
                bounces: 3,
                spread: 0.0,
                look: Look::Plasma { size: 1.3 },
                instant: false,
            }),
        },
        // Ithessar: three crystal needles spinning up into a stream of darts.
        TurretKind::Ossrin => Gun {
            damage: 6.0,
            reload: 0.11,
            spool: 1.1,
            charge: 0.0,
            action: Action::Shell(ShellSpec {
                speed: PLASMA_SPEED,
                life: 95.2 / PLASMA_SPEED,
                gravity: 0.0,
                bounces: 0,
                spread: 0.014,
                look: Look::Bolt { size: 1.0 },
                instant: false,
            }),
        },
        // Uthenn: a laser that burns while held, then overheats.
        TurretKind::Lumen => Gun {
            damage: 34.0,
            reload: 0.0,
            spool: 0.0,
            charge: 0.0,
            action: Action::Beam {
                range: 160.0,
                thermal_mass: 1.6,
            },
        },
        // Resonant: a short gout of crystal fire; deadly up close, nothing at range.
        TurretKind::Hymn => Gun {
            damage: 1.5,
            reload: 1.0 / 60.0,
            spool: 0.0,
            charge: 0.0,
            action: Action::Shell(ShellSpec {
                speed: 24.0,
                life: 0.65,
                gravity: -0.3,
                bounces: 0,
                spread: 0.11,
                look: Look::Flame,
                instant: false,
            }),
        },
        // Resonant siege bell: hold to ring it up; at full it tolls by
        // itself, one shot that throws whatever it strikes (and its own
        // hull back). Let go early and the rite is broken.
        TurretKind::Knell => Gun {
            damage: 85.0,
            reload: 3.0,
            spool: 0.0,
            charge: 1.8,
            action: Action::Shell(ShellSpec {
                speed: 120.0,
                life: 0.95,
                gravity: 0.0,
                bounces: 0,
                spread: 0.0,
                look: Look::Toll,
                instant: false,
            }),
        },
    }
}

/// How far round (yaw, radians) a gun has to lead a point `to` from it, aimed
/// along `aim` instead.
fn lead_angle(to: Vec3, aim: Vec3) -> f32 {
    let yaw = |v: Vec3| yaw_of(Vec2::new(v.x, v.z));
    wrap_angle(yaw(aim) - yaw(to))
}

/// Seconds of beam fire a hull's bulk soaks up before it overheats (the
/// turret adds its own `thermal_mass`).
pub fn thermal_mass(kind: HullKind) -> f32 {
    match kind {
        HullKind::Kataphrakt => 1.4,
        HullKind::Kastron => 2.2,
        HullKind::Sethuun => 1.0,
        HullKind::Vigil => 1.1,
        HullKind::Gravis => 3.6,
    }
}

/// Heat a tank can hold before its beam overheats: hull plus turret.
pub fn heat_capacity(hull: HullKind, turret_mass: f32) -> f32 {
    thermal_mass(hull) + turret_mass
}

/// How close to the ground under it a tank that went over the edge has to
/// be to count as having hit the floor, m (a hover hull rides ~1 m up).
const LANDED_CLEARANCE: f32 = 2.5;

/// A tank past the fall line has hit bottom: it's down near the ground under
/// it, or sitting still on something (a rock, another wreck). Not while it's
/// still dropping past the cliff face, so the fall plays out to the floor.
fn landed(map: &Map, t: &Tank) -> bool {
    let clearance = t.pos.y - map.ground_height(t.pos.x, t.pos.z);
    clearance < LANDED_CLEARANCE || (t.grounded() && t.vel.y > -1.0)
}

/// Some part of the tank (its hull, the turret on it) is in the beam.
pub fn in_beam(b: &crate::map::Beam, t: &Tank) -> bool {
    let c = t.chassis;
    // A quick miss: nowhere near the beam's line.
    if b.distance(t.pos) > b.radius + 6.0 {
        return false;
    }
    let inv = t.rot.inverse();
    let len = b.from.distance(b.to);
    let steps = (len / 0.25).ceil().max(1.0) as usize;
    let r = b.radius;
    (0..=steps).any(|k| {
        let p = b.from.lerp(b.to, k as f32 / steps as f32);
        let l = inv * (p - t.pos);
        l.x.abs() < c.hull_half_x + r
            && l.y > -r
            && l.y < c.hull_top + 1.0 + r
            && l.z > c.hull_z.0 - 0.3 - r
            && l.z < c.hull_z.1 + 0.4 + r
    })
}

/// A tank out of the arena has come down on the ground out there (or on
/// anything, or has dropped well below it: it never falls for long).
fn landed_out(map: &Map, t: &Tank) -> bool {
    let clearance = t.pos.y - map.ground_beyond(t.pos.x, t.pos.z);
    clearance < LANDED_CLEARANCE || t.grounded()
}

/// A beam's damage multiplier at distance `d` out of `range`.
pub fn beam_falloff(d: f32, range: f32) -> f32 {
    let x = ((d / range - BEAM_FULL) / (1.0 - BEAM_FULL)).clamp(0.0, 1.0);
    1.0 + (BEAM_FAR - 1.0) * x
}

pub fn max_health(kind: HullKind) -> f32 {
    match kind {
        HullKind::Kataphrakt => 110.0,
        HullKind::Kastron => 160.0,
        // Light: speed is its armor.
        HullKind::Sethuun => 90.0,
        // Light: the crystal is its armor (it keeps running once broken).
        HullKind::Vigil => 85.0,
        // Heavy: the most armor, and the most thermal mass.
        HullKind::Gravis => 210.0,
    }
}

/// One pilot, one scoreboard row (#389): a seat's merc or the realm's own
/// who took it over, never both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pilot {
    /// The tank they drive (or drove).
    pub seat: usize,
    pub team: usize,
    /// One of the Company's mercs (you're one, on a contract).
    pub company: bool,
    pub kills: u32,
    pub deaths: u32,
    /// Seconds on the site while their side held it (Hold).
    pub held: f32,
    /// Their kit: now, or the last they drove.
    pub hull: HullKind,
    pub turret: TurretKind,
    /// Still in the fight: in a tank, or coming back in one. Not when
    /// their hulls are spent, or they've left their seat.
    pub active: bool,
}

pub struct Fighter {
    /// Side 0 (the player's) or 1.
    pub team: usize,
    pub health: f32,
    pub alive: bool,
    /// Seconds until respawn while dead.
    pub respawn_in: f32,
    /// Seconds of spawn protection left.
    pub shield: f32,
    /// Seconds since this tank last spawned or respawned (drives its
    /// side's arrival, which is only looks: see `arrival`).
    pub arrived: f32,
    /// Seconds until the gun can fire again.
    pub reload_in: f32,
    pub kills: u32,
    pub deaths: u32,
    /// Who killed this tank last (for the death screen).
    pub killed_by: Option<usize>,
    /// Seconds since this tank last took a hit, and who hit it.
    pub since_hit: f32,
    pub hit_by: Option<usize>,
    /// Seconds since this tank last landed a hit on someone.
    pub since_dealt: f32,
    /// Kit to fit at the next respawn (picked in the garage).
    pub next_kit: Option<(HullKind, TurretKind)>,
    /// Seconds since this tank last picked up a repair crate, and how much it mended.
    pub since_repair: f32,
    pub repaired: f32,
    /// Beam weapons: heat 0..1, and whether it overheated and is locked until cool.
    pub heat: f32,
    pub overheated: bool,
    /// Charge guns: how far the shot has built up, 0..1, and whether it's
    /// building (the trigger held since it started).
    pub charge: f32,
    pub charging: bool,
    /// Where this tank's beam ends this step, while it's firing one.
    pub beam: Option<Vec3>,
    /// What that beam is burning (for the sound of it).
    pub burning: Burn,
    /// Burning in a plasma river: its surface's height there.
    pub in_plasma: Option<f32>,
    /// Sunk under a plasma river's surface (a wreck too): it has splashed.
    pub sunk: bool,
    /// A plasma river burned it down, the last time it died.
    pub burned: bool,
    /// Part upgrade levels (bots stay at M0), and new levels to fit at the next respawn.
    pub levels: Levels,
    pub next_levels: Option<Levels>,
    /// Hull points of damage this tank has dealt to others this round.
    pub damage_dealt: f32,
    /// Seconds a broken Vigil has left to run; 0 while whole. A husk is
    /// already counted dead (the kill is paid) and can't be hurt.
    pub husk: f32,
    /// The wrecks this tank's kills left, to take apart (#438): each part
    /// of each enemy it killed, and the level it was built to.
    pub scrap: Vec<(crate::economy::Part, u8)>,
}

impl Fighter {
    pub fn max_health(&self, t: &Tank) -> f32 {
        self.levels.max_health(t.hull_kind)
    }

    /// Running on, broken (Vigil).
    pub fn is_husk(&self) -> bool {
        self.husk > 0.0
    }

    /// How much of its speed and firepower a tank has: 1, or a husk's
    /// strength fading out to 0.
    pub fn strength(&self) -> f32 {
        if self.is_husk() {
            (self.husk / HUSK_FADE).min(1.0)
        } else {
            1.0
        }
    }
}

pub struct Shell {
    pub pos: Vec3,
    pub prev: Vec3,
    pub vel: Vec3,
    pub owner: usize,
    pub damage: f32,
    pub age: f32,
    pub spec: ShellSpec,
    pub bounces: u8,
    /// Random 0..1 per shot, for visual variety.
    pub seed: f32,
    /// Tanks a flame puff has already poured through (and burnt, if they
    /// were enemies): it passes them by from then on.
    pub passed: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum BlastKind {
    /// Shell hitting a wall or the ground.
    Impact,
    /// Shell hitting a tank.
    Hit,
    /// A tank blowing up.
    Kill,
    /// Smoke puff rising off a wreck.
    Smoke,
    /// Green flash where a repair crate was picked up.
    Repair,
    /// Plasma bursting, `size` m across (Ithessar shots).
    Plasma(f32),
    /// Something `size` m across going into a plasma river.
    Splash(f32),
    /// Crystal light bursting out of a Vigil as it breaks, `size` m across.
    Shatter(f32),
    /// A mote of crystal light leaking off a husk, drifting up.
    Mote,
}

/// Damage an Ithessar orb keeps through each skip.
const BOUNCE_KEEP: f32 = 0.85;
/// An Ithessar shot shoves what it strikes this much harder than its gun
/// kicks back.
const ITHESSAR_KNOCK: f32 = 1.5;

/// The burst a shot makes where it lands (on a tank: `hit`).
fn impact_kind(spec: &ShellSpec, hit: bool) -> BlastKind {
    match spec.look {
        Look::Plasma { size } => BlastKind::Plasma(size * if hit { 1.6 } else { 1.0 }),
        Look::Bolt { size } => BlastKind::Plasma(size * if hit { 0.9 } else { 0.6 }),
        Look::Toll => BlastKind::Shatter(if hit { 2.6 } else { 1.8 }),
        _ if hit => BlastKind::Hit,
        _ => BlastKind::Impact,
    }
}

/// How big a splash a shot makes going into a plasma river, m across (none:
/// fire's only light).
fn shot_splash(s: &Shell) -> Option<f32> {
    match s.spec.look {
        Look::Tracer => Some(0.5 + s.damage / 60.0),
        Look::Plasma { size } => Some(size * 0.9),
        Look::Bolt { size } => Some(size * 0.6),
        Look::Toll => Some(1.6),
        Look::Flame => None,
    }
}

/// How big a splash a tank (or its wreck) of `mass` kg makes going into one
/// at `speed` m/s, m across.
fn tank_splash(mass: f32, speed: f32) -> f32 {
    3.0 * (mass / 18_000.0).cbrt() * (0.8 + 0.04 * speed).min(1.3)
}

/// A tank's in a plasma river once its middle (`HULL_MIDDLE` up from its
/// foot) is this close over its surface, m, and out again at the second:
/// between, a hover hull bobs on it without splashing.
const SUNK: (f32, f32) = (0.2, 0.7);
const HULL_MIDDLE: f32 = 0.8;

pub struct Blast {
    pub pos: Vec3,
    pub kind: BlastKind,
    pub age: f32,
    /// Where it drifts over its life (smoke), m.
    pub drift: Vec3,
}

impl Blast {
    fn new(pos: Vec3, kind: BlastKind) -> Blast {
        Blast {
            pos,
            kind,
            age: 0.0,
            drift: Vec3::ZERO,
        }
    }
}

impl Blast {
    fn life(&self) -> f32 {
        match self.kind {
            // Long enough for the dust or smoke to clear (`fx`).
            BlastKind::Impact | BlastKind::Hit => 1.5,
            BlastKind::Kill => 4.2,
            BlastKind::Smoke => 2.4,
            BlastKind::Repair => 0.7,
            BlastKind::Plasma(size) | BlastKind::Shatter(size) => 0.25 + size * 0.15,
            BlastKind::Splash(size) => fx::splash_life(size),
            BlastKind::Mote => 0.9,
        }
    }
}

pub struct Kill {
    pub killer: usize,
    pub victim: usize,
    pub age: f32,
}

/// What one of your kills taught of a part (#444), for the HUD popup.
pub struct ScrapPop {
    pub scrapped: crate::economy::Scrapped,
    pub age: f32,
}

/// Renown the player just earned, for the HUD popup.
pub struct RenownPop {
    pub amount: u32,
    pub reason: &'static str,
    pub age: f32,
}

/// Something audible that happened this step. The app drains these into the audio.
///
/// A new variant goes next to its family's others (or the event it's most
/// like), not at the end, so sound PRs don't all edit the same lines; see
/// `audio/sounds/mod.rs`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    Shot {
        tank: usize,
        turret: TurretKind,
        at: Vec3,
    },
    /// A round spent on a wall or the ground.
    Impact {
        at: Vec3,
        plasma: bool,
    },
    /// Something about `size` m across going into a plasma river.
    Splash {
        at: Vec3,
        size: f32,
    },
    /// An orb skipping off a wall.
    Bounce {
        at: Vec3,
    },
    /// A round striking a tank.
    Hit {
        at: Vec3,
        victim: usize,
    },
    Kill {
        at: Vec3,
    },
    Repair {
        at: Vec3,
    },
    /// A repair crate released high over its spot, its canopy opening.
    RepairDrop {
        at: Vec3,
    },
    /// A repair crate touched down, ready to pick up.
    RepairLanded {
        at: Vec3,
    },
    /// A beam locked out hot.
    Overheat {
        tank: usize,
        at: Vec3,
    },
    /// An overheated beam has cooled right down: it can fire again.
    BeamReady {
        tank: usize,
        at: Vec3,
    },
    /// A Knell let go before it tolled: the rite broken, the charge
    /// (0..1, how far it got) exhaled.
    ChargeCancel {
        tank: usize,
        at: Vec3,
        charge: f32,
    },
    /// The player's shot made a kill.
    Confirm,
    /// The player's link came back in a fresh chassis.
    Link,
    /// The Hold site changed hands, or paid you for holding it.
    Hold(hold::Cue),
    /// The round starting, its clock running out, and how it ended.
    Round(RoundCue),
    /// A Vigil's crystal shell cracking open: glass, a rush of light, and
    /// its bell struck hard.
    Shatter {
        at: Vec3,
    },
    /// A husk's cracked bell tolling as it runs on, `strength` 1..0.
    Toll {
        at: Vec3,
        strength: f32,
    },
    /// A husk going out: the bell chokes and the crystal falls in.
    Gutter {
        at: Vec3,
    },
    /// A tank's spawn shield ran out: it can be hurt now.
    ShieldDown {
        tank: usize,
        at: Vec3,
    },
    /// A tank ran into a wall or another tank, came down hard, or went over.
    Knock(crate::sim::Knock),
    /// A tank arriving (spawn or respawn), its team's way.
    Arrival {
        tank: usize,
        faction: Faction,
        at: Vec3,
    },
}

/// A moment in the round's flow the player hears, wherever they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundCue {
    /// The first step of a round.
    Start,
    /// The clock passing a whole second in the last `COUNTDOWN`: this many left.
    Count(u8),
    /// The round is over (clock out, or the Hold target reached).
    End,
    /// How it went for the player's side, heard with `End`.
    Won,
    Draw,
    Lost,
}

/// The clock ticks aloud for this many final seconds.
pub const COUNTDOWN: u8 = 10;

/// What a beam's far end is touching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Burn {
    /// Nothing within range: it fades out in the air.
    Air,
    /// A wall, the ground, a crate.
    Surface,
    /// This tank's hull.
    Tank(usize),
}

/// Most sound events kept if nobody drains them (headless runs, tests).
const MAX_SOUNDS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Playing,
    Over,
}

pub struct Match {
    pub world: World,
    pub fighters: Vec<Fighter>,
    bots: Vec<Option<Brain>>,
    pub shells: Vec<Shell>,
    /// Each tank's hull and turret bounding spheres (center, radius) this
    /// step, so a flame can pass over the far ones cheaply. Filled only
    /// while shells fly (the tanks don't move then).
    bounds: Vec<[(Vec3, f32); 2]>,
    pub blasts: Vec<Blast>,
    pub feed: Vec<Kill>,
    /// Renown the player has earned with the Company this match.
    pub renown: u32,
    pub renown_pops: Vec<RenownPop>,
    /// What your kills just taught of their wrecks' parts (#444).
    pub scrap_pops: Vec<ScrapPop>,
    /// Audible events since the app last took them.
    pub sounds: Vec<Sound>,
    pub repairs: Repairs,
    /// Side 0 (the player's) and the rest: two on most maps, more in a
    /// free-for-all.
    pub factions: Vec<Faction>,
    pub time_left: f32,
    pub phase: Phase,
    pub contract: Contract,
    /// The enemy's gear tier, in upgrade steps (#438): what the contract
    /// pays more for (`economy::pay_factor`). 0 outside the galaxy's war.
    pub rating: u8,
    /// What your company pays you, CR: the battle, and a kill (#557). None
    /// outside a job.
    pub wage: Option<(u32, u32)>,
    /// What you'd reverse-engineered of every part when the round started
    /// (#438): for the results screen to say which schematics your wrecks
    /// make yours. None outside the war.
    pub known: Option<crate::economy::Known>,
    /// The site, under the Hold contract.
    pub hold: Option<Hold>,
    /// The flag, its stands and the rounds, under the Raid contract.
    pub raid: Option<Raid>,
    /// Seconds since the round ended (the results screen counts up with it).
    pub over_for: f32,
    /// Under a hull allocation: each side's hulls not yet in play (None:
    /// tanks respawn without end).
    pub hulls: Option<Vec<u32>>,
    /// Each side's merc companies (`set_mercs`), each with its own hulls:
    /// what its tanks come back in (#493). A company's bot that dies with
    /// none of its company's left comes back as its side's own.
    mercs: Vec<Vec<Merc>>,
    /// Each seat's company: an index into its side's `mercs`, or None for
    /// the realm's.
    seat_company: Vec<Option<usize>>,
    /// Of your company's spare hulls, yours alone (#385): its bots can't
    /// come back in them. Your deaths spend them first; once they're gone,
    /// you come back in the company's shared ones like anyone.
    pub own_hulls: u32,
    /// Your own hulls lost this round, for the galaxy to take off yours.
    own_lost: u32,
    /// Each side's company tanks destroyed, each company's (the player's
    /// among them).
    company_deaths: Vec<Vec<u32>>,
    /// Your side, once it's dealt you a seat among its mercs (`set_company`):
    /// then you come back only in their hulls.
    crew_team: Option<usize>,
    /// Your company's hulls are spent and you're down: you're done (#361),
    /// and the match plays out without you (#373).
    crew_out: bool,
    /// You've left the match before its end (#427): a bot has your seat,
    /// and the match plays out without you.
    left: bool,
    /// Your company's name ("IRON TITHE"): its mercs' name on the
    /// scoreboard when there's no galaxy naming them (#350).
    pub crew: Option<String>,
    /// Pilots who've left their seat for good: a merc whose seat went over
    /// to the realm when the company's hulls ran out (#389).
    retired: Vec<Pilot>,
    /// Each seat's kills, deaths and time held when its pilot now took it
    /// (none yet: from the start).
    took_seat: Vec<(u32, u32, f32)>,
    /// Seats closed for the round (`close_seats`): they stay empty.
    closed: Vec<bool>,
    /// Each side's realm pilots standing by, to take over from mercs out of
    /// hulls (`set_reserve`); a side left out has them without end.
    reserve: Vec<Option<u32>>,
    /// Each side's realm's gear (`set_realm_gear`, #481): what a merc's
    /// seat comes back in once it's the realm's.
    realm_gear: Vec<Option<Levels>>,
    /// The round has started: its seats have been fielded (`start`).
    started: bool,
    /// Where you first spawn, on a map without bases: the spawn point you
    /// picked, not one near your side.
    you_start: Option<(Vec2, f32)>,
    nav: NavGrid,
    /// Hover hulls', where there's a plasma river for them to ride.
    hover_nav: Option<NavGrid>,
    rng: Rng,
    /// Blowing sand, drifting dust, trickles, track dust (visual only).
    pub ambience: crate::ambience::Ambience,
}

/// A merc company on a side (#493): its name (None: the Company, or on
/// your side your company), and its hulls not yet in play.
#[derive(Clone, Debug, Default)]
pub struct Merc {
    pub name: Option<String>,
    pub hulls: u32,
}

impl Match {
    /// A fresh round on `map` with `bots` bots, dealt round the sides
    /// starting after the player's (so filling every side but one short by
    /// the player makes even teams). The player
    /// starts at their side's base, or at spawn point `spawn` on maps without
    /// bases.
    pub fn new(map: Map, spawn: usize, bots: usize, seed: u64) -> Match {
        let nav = NavGrid::build(&map);
        let hover_nav = (!map.rivers.is_empty()).then(|| NavGrid::build_hover(&map));
        let repairs = Repairs::new(&map);
        let factions = map.factions.clone();
        let mut world = World::new(map, spawn);
        let mut rng = Rng::new(seed ^ 0xD3A7);
        world.tanks[0].color = TANK_PAINT;
        // You're the Company's, among whoever hired you: in its colors, not theirs.
        world.tanks[0].company = true;
        // On a map without bases you start where you picked (`spawn`).
        let you_start = world.map.bases[0]
            .is_empty()
            .then(|| (flat(world.tanks[0].pos), world.tanks[0].yaw()));
        let mut fighters = vec![fighter(0, max_health(world.tanks[0].hull_kind))];
        let mut brains = vec![None];
        for b in 0..bots {
            let team = (b + 1) % factions.len();
            // Each side drives its own faction's hulls, too.
            let hulls = factions[team].hulls();
            let hull = hulls[(rng.f32() * hulls.len() as f32) as usize % hulls.len()];
            // Each side fields its own faction's guns.
            let guns = factions[team].turrets();
            let turret = guns[rng.index(guns.len())];
            // Parked where you are until it's fielded (`start`).
            let at = flat(world.tanks[0].pos);
            world.spawn_tank(TANK_PAINT, at, 0.0, hull, turret);
            fighters.push(fighter(team, max_health(hull)));
            brains.push(Some(Brain::Bot(Bot::new(
                seed.wrapping_add(b as u64 * 7919),
            ))));
        }
        // Every seat is empty until the round starts: then each is fielded
        // the way a tank respawns, if its side has a hull for it (`start`).
        for i in 0..world.tanks.len() {
            world.set_empty(i, true);
        }
        let ambience = crate::ambience::Ambience::new(&world.map);
        Match {
            ambience,
            world,
            fighters,
            bots: brains,
            shells: Vec::new(),
            bounds: Vec::new(),
            blasts: Vec::new(),
            feed: Vec::new(),
            renown: 0,
            renown_pops: Vec::new(),
            scrap_pops: Vec::new(),
            sounds: Vec::new(),
            repairs,
            factions,
            time_left: ROUND_TIME,
            contract: Contract::Attrition,
            rating: 0,
            wage: None,
            known: None,
            hold: None,
            raid: None,
            phase: Phase::Playing,
            over_for: 0.0,
            hulls: None,
            mercs: Vec::new(),
            seat_company: Vec::new(),
            own_hulls: 0,
            own_lost: 0,
            company_deaths: Vec::new(),
            crew_team: None,
            crew_out: false,
            left: false,
            crew: None,
            retired: Vec::new(),
            took_seat: Vec::new(),
            closed: Vec::new(),
            reserve: Vec::new(),
            realm_gear: Vec::new(),
            started: false,
            you_start,
            nav,
            hover_nav,
            rng,
        }
    }

    /// Start the round (after all its setup: allocation, mercs, kits): field
    /// every seat, the player's first, the way a tank respawns (`field`).
    /// A seat its side has no hull for stays empty. Once; the first step
    /// starts it if nothing has.
    pub fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        for i in 0..self.fighters.len() {
            self.field(i);
        }
    }

    /// Hand tank 0 to a bot as well, in a kit of its side's own like the
    /// rest (for bot-only matches: `--arena`).
    pub fn bots_only(&mut self, seed: u64) {
        let faction = self.factions[self.fighters[0].team];
        let hulls = faction.hulls();
        let hull = hulls[self.rng.index(hulls.len())];
        let guns = faction.turrets();
        let turret = guns[self.rng.index(guns.len())];
        self.world.tanks[0].turret_kind = turret;
        self.world.set_hull(0, hull);
        self.fighters[0].health = self.fighters[0].levels.max_health(hull);
        self.fit_hull(0);
        self.bots[0] = Some(Brain::Bot(Bot::new(seed ^ 0x5EED)));
    }

    /// Refit tank `i` with `hull` and `turret` at full health, under the
    /// current bot brain or the baseline one (duels: `--duel`).
    pub fn refit_bot(
        &mut self,
        i: usize,
        hull: HullKind,
        turret: TurretKind,
        current: bool,
        seed: u64,
    ) {
        self.world.tanks[i].turret_kind = turret;
        self.world.set_hull(i, hull);
        self.fighters[i].health = self.fighters[i].levels.max_health(hull);
        self.fit_hull(i);
        self.bots[i] = Some(if current {
            Brain::Bot(Bot::new(seed))
        } else {
            Brain::Baseline(ai::baseline::Bot::new(seed))
        });
    }

    /// Leave tank `i` without a brain: it sits still (tests).
    #[cfg(test)]
    pub fn idle(&mut self, i: usize) {
        self.bots[i] = None;
    }

    /// Put the player's tank in the middle of the nearest plasma river, its
    /// spawn shield down (`--screen burning`). False if there's none here.
    pub fn sink_player(&mut self) -> bool {
        let p = self.world.tanks[0].pos;
        let rivers = self.world.map.rivers.clone();
        let near = rivers.iter().flat_map(|r| &r.points).min_by(|a, b| {
            let d = |q: &Vec3| flat(*q).distance_squared(flat(p));
            d(a).total_cmp(&d(b))
        });
        let Some(&at) = near else {
            return false;
        };
        let yaw = self.world.tanks[0].yaw();
        self.world.teleport(0, flat(at), yaw);
        self.fighters[0].shield = 0.0;
        true
    }

    /// Destroy the player now, credited to the nearest enemy (death-screen
    /// shots: `--screen dead`).
    pub fn destroy_player(&mut self) {
        let me = self.fighters[0].team;
        let p = self.world.tanks[0].pos;
        let killer = (1..self.fighters.len())
            .filter(|&j| self.fighters[j].team != me)
            .min_by(|&a, &b| {
                let d = |j: usize| self.world.tanks[j].pos.distance(p);
                d(a).total_cmp(&d(b))
            })
            .unwrap_or(0);
        self.fighters[0].health = 0.0;
        self.kill(killer, 0);
    }

    /// The player destroys the nearest enemy now (scrap-popup shots:
    /// `--screen kill`). None if there's no enemy in play.
    pub fn kill_nearest_enemy(&mut self) -> Option<usize> {
        let me = self.fighters[0].team;
        let p = self.world.tanks[0].pos;
        let victim = (1..self.fighters.len())
            .filter(|&j| self.fighters[j].team != me && self.fighters[j].alive)
            .min_by(|&a, &b| {
                let d = |j: usize| self.world.tanks[j].pos.distance(p);
                d(a).total_cmp(&d(b))
            })?;
        self.fighters[victim].health = 0.0;
        self.kill(0, victim);
        Some(victim)
    }

    /// Swap side `team`'s bots for the frozen baseline brain (`ai::baseline`).
    pub fn baseline_side(&mut self, team: usize, seed: u64) {
        for i in 0..self.fighters.len() {
            if self.fighters[i].team == team && self.bots[i].is_some() {
                let s = seed.wrapping_add(i as u64 * 7919);
                self.bots[i] = Some(Brain::Baseline(ai::baseline::Bot::new(s)));
            }
        }
    }

    pub fn player(&self) -> &Fighter {
        &self.fighters[0]
    }

    /// Fight on a hull allocation (before the round starts): side `t` has
    /// `allocation[t]` hulls all told, its first tanks among them (a side
    /// left out gets one for each of its seats).
    pub fn set_allocation(&mut self, allocation: &[u32]) {
        let hulls = (0..self.factions.len())
            .map(|t| allocation.get(t).copied().unwrap_or(self.seats(t) as u32))
            .collect();
        self.hulls = Some(hulls);
    }

    /// Close `n` of side `team`'s seats for the round (before it starts):
    /// its last ones, never the player's. They stay empty,
    /// so it fights with fewer tanks in play at once (under a shield, #426).
    pub fn close_seats(&mut self, team: usize, n: usize) {
        self.closed.resize(self.fighters.len(), false);
        let mut left = n;
        for i in (1..self.fighters.len()).rev() {
            if left == 0 {
                break;
            }
            if self.fighters[i].team == team && !self.closed[i] {
                self.closed[i] = true;
                left -= 1;
            }
        }
    }

    /// Side `team`'s realm has `n` pilots standing by (before the round
    /// starts): a seat whose merc's company is out of hulls is theirs, while
    /// any are left, and then it's empty.
    pub fn set_reserve(&mut self, team: usize, n: u32) {
        if self.reserve.len() <= team {
            self.reserve.resize(team + 1, None);
        }
        self.reserve[team] = Some(n);
    }

    /// Side `team`'s seats open this round: tanks it can have in play at once.
    pub fn seats(&self, team: usize) -> usize {
        (0..self.fighters.len())
            .filter(|&i| self.fighters[i].team == team && !self.is_closed(i))
            .count()
    }

    fn is_closed(&self, i: usize) -> bool {
        self.closed.get(i).copied().unwrap_or(false)
    }

    /// Side `team`'s hulls not yet in play, under an allocation.
    pub fn hulls_left(&self, team: usize) -> Option<u32> {
        self.hulls.as_ref().map(|h| h[team])
    }

    /// Side `team` can't field a tank: no tank in play, and no hulls left or
    /// no seats to fly them.
    pub fn spent(&self, team: usize) -> bool {
        // (your seat's nobody's once you're out)
        let yours = self.crew_out && self.fighters[0].team == team && !self.is_closed(0);
        let open = self.seats(team) - (yours && self.bots[0].is_none()) as usize;
        (self.hulls_left(team) == Some(0) || open == 0)
            && !self.fighters.iter().any(|f| f.team == team && f.alive)
    }

    /// Your company has run out of hulls with you down (#361): you're done.
    /// The match isn't: your side fights on in the realm's hulls, and it
    /// ends however that goes (#373; see `fast_forward`).
    pub fn crew_out(&self) -> bool {
        self.crew_out
    }

    /// You're down for good with the round still on: your company's out of
    /// hulls, or your whole side's allocation is spent, while others still
    /// fight. There's nothing left for you to do but see how it ends.
    pub fn sitting_out(&self) -> bool {
        let me = &self.fighters[0];
        self.phase == Phase::Playing
            && !me.alive
            && (self.crew_out || self.hulls_left(me.team) == Some(0))
            && self.bots[0].is_none()
    }

    /// Leave the match before its end (#427): you're out of it, and a bot
    /// takes your seat, so your company's tank fights on with the rest.
    /// Nothing more you'd have done earns renown.
    pub fn leave(&mut self) {
        if self.phase != Phase::Playing || self.left {
            return;
        }
        self.left = true;
        if self.bots[0].is_none() {
            let seed = self.rng.next_u64();
            self.bots[0] = Some(Brain::Bot(Bot::new(seed ^ 0x1EF7)));
        }
    }

    /// The match is playing out without you: you've left it, or you're
    /// out for good (`sitting_out`). Then it's fast-forwarded to its end.
    pub fn playing_out(&self) -> bool {
        self.phase == Phase::Playing && (self.left || self.sitting_out())
    }

    /// How far through the round the match is, 0 to 1 (1 once it's over),
    /// for a fast-forward's progress bar.
    pub fn progress(&self) -> f32 {
        if self.phase != Phase::Playing {
            return 1.0;
        }
        (1.0 - self.time_left / self.round_time()).clamp(0.0, 1.0)
    }

    /// Play up to `steps` more steps of the match without you (#373), as
    /// fast as the sim runs, until it's over. Their sounds are dropped (all
    /// but the round's end), so a fast-forward is quiet.
    pub fn fast_forward(&mut self, steps: usize) {
        for _ in 0..steps {
            if self.phase != Phase::Playing {
                break;
            }
            let before = self.sounds.len();
            self.step(Command::default(), false);
            if self.phase == Phase::Playing {
                self.sounds.truncate(before);
            }
        }
    }

    /// The sides still in the fight (all of them, without an allocation).
    pub fn contenders(&self) -> Vec<usize> {
        (0..self.factions.len())
            .filter(|&t| !self.spent(t))
            .collect()
    }

    /// Side `team` has one merc company (before the round starts): `seats`
    /// of its tanks are its, in its colors, and `hulls` of its allocation
    /// (see `set_mercs`).
    #[cfg(test)]
    pub fn set_company(&mut self, team: usize, seats: usize, hulls: u32) {
        self.set_mercs(team, vec![(None, seats, hulls)]);
    }

    /// Side `team`'s merc companies (before the round starts), each
    /// (name, seats, hulls): that many of its tanks are the company's, in
    /// its colors, and that many of its allocation are its hulls, its first
    /// tanks among them (#493). Every company's tanks come back in its own
    /// hulls, the same way. The player, on their side, is the first
    /// company's first seat (with no company, the realm's); the rest are
    /// bots, dealt in order.
    pub fn set_mercs(&mut self, team: usize, companies: Vec<(Option<String>, usize, u32)>) {
        let sides = self.factions.len().max(team + 1);
        if self.mercs.len() < sides {
            self.mercs.resize(sides, Vec::new());
        }
        self.seat_company.resize(self.fighters.len(), None);
        let mut deal = companies
            .iter()
            .enumerate()
            .flat_map(|(k, c)| std::iter::repeat_n(k, c.1));
        for i in 0..self.fighters.len() {
            if self.fighters[i].team != team {
                continue;
            }
            let k = deal.next();
            if i == 0 && k.is_some() {
                self.crew_team = Some(team);
            }
            self.seat_company[i] = k;
            self.world.tanks[i].company = k.is_some();
        }
        self.mercs[team] = companies
            .into_iter()
            .map(|(name, _, hulls)| Merc { name, hulls })
            .collect();
    }

    /// Side `team`'s hulls left under an allocation, split (#423): the
    /// realm's own, then each merc company's, by name. The hulls in play
    /// count along with those in reserve, so a side with tanks on the field
    /// never shows fewer hulls than tanks, and 0 is the last one gone. A
    /// hull is gone the moment its tank is destroyed (#448), a Vigil's husk
    /// too; coming back in the next one changes nothing.
    pub fn hull_summary(&self, team: usize) -> Option<(u32, Vec<(String, u32)>)> {
        let (left, pools) = self.standing_hulls(team)?;
        let mercs = self.mercs.get(team).map_or(&[][..], |m| &m[..]);
        let companies = mercs
            .iter()
            .zip(&pools)
            .enumerate()
            .map(|(k, (c, &n))| {
                // Unnamed (no galaxy behind the match): the Company's, or
                // your company on your side.
                let name = c.name.clone().unwrap_or_else(|| {
                    self.crew
                        .clone()
                        .filter(|_| k == 0 && self.crew_team == Some(team))
                        .unwrap_or_else(|| "COMPANY".to_string())
                });
                (name, n)
            })
            .collect();
        let theirs: u32 = pools.iter().sum();
        Some((left.saturating_sub(theirs), companies))
    }

    /// Side `team`'s hulls not destroyed, all told, and each of its
    /// companies' of them, under an allocation: in reserve and in play.
    fn standing_hulls(&self, team: usize) -> Option<(u32, Vec<u32>)> {
        let mut left = self.hulls_left(team)?;
        let mut pools: Vec<u32> = self
            .mercs
            .get(team)
            .map_or(Vec::new(), |m| m.iter().map(|c| c.hulls).collect());
        for (i, f) in self.fighters.iter().enumerate() {
            if f.team != team || !f.alive || f.is_husk() {
                continue;
            }
            left += 1;
            if let Some(k) = self.seat_pool(i) {
                pools[k] += 1;
            }
        }
        Some((left, pools))
    }

    /// Seat `i`'s company, while it has a pool to come back in: under an
    /// allocation, once its side's mercs are dealt (`set_mercs`). Till then
    /// there's no pool, and its tank comes back in its side's hulls like any.
    fn seat_pool(&self, i: usize) -> Option<usize> {
        self.hulls.as_ref()?;
        let k = self.seat_company.get(i).copied().flatten()?;
        let team = self.fighters[i].team;
        self.mercs.get(team).and_then(|m| m.get(k)).map(|_| k)
    }

    /// Seat `i` is you, among your company's.
    fn is_crew(&self, i: usize) -> bool {
        i == 0 && self.crew_team == Some(self.fighters[i].team)
    }

    /// Of company `k`'s hulls, how many seat `i` can't come back in: your
    /// own (#385), for your company's bots.
    fn held_for(&self, i: usize, k: usize) -> u32 {
        let yours = k == 0 && self.crew_team == Some(self.fighters[i].team);
        if yours && !self.is_crew(i) {
            self.own_hulls
        } else {
            0
        }
    }

    /// Company `k` of side `team`'s hulls not yet in play.
    pub fn company_hulls(&self, team: usize, k: usize) -> u32 {
        self.mercs
            .get(team)
            .and_then(|m| m.get(k))
            .map_or(0, |c| c.hulls)
    }

    /// Company `k` of side `team` has `n` hulls not yet in play (shots).
    pub fn set_company_hulls(&mut self, team: usize, k: usize, n: u32) {
        if let Some(c) = self.mercs.get_mut(team).and_then(|m| m.get_mut(k)) {
            c.hulls = n;
        }
    }

    /// Seat `i`'s company (an index into its side's companies, as dealt by
    /// `set_mercs`), or None for the realm's.
    pub fn seat_company(&self, i: usize) -> Option<usize> {
        self.seat_company.get(i).copied().flatten()
    }

    /// Set aside up to `n` of your company's hulls as yours alone (after
    /// `set_mercs`): your own hulls left on its contract, as many as this
    /// battle brings. None without a seat among your side's mercs.
    pub fn set_own_hulls(&mut self, n: u32) {
        let brought = self.crew_team.map_or(0, |t| self.company_hulls(t, 0));
        self.own_hulls = n.min(brought);
    }

    /// Your own hulls lost this round.
    pub fn own_lost(&self) -> u32 {
        self.own_lost
    }

    /// The company tanks on side `team`, now (the player's among them, on theirs).
    #[cfg(test)]
    pub fn company_seats(&self, team: usize) -> usize {
        (0..self.fighters.len())
            .filter(|&i| self.fighters[i].team == team && self.world.tanks[i].company)
            .count()
    }

    /// Hulls each side has lost in each of its companies' tanks (the
    /// player's among them), by company as dealt (`set_mercs`).
    pub fn company_lost(&self) -> Vec<Vec<u32>> {
        (0..self.factions.len())
            .map(|t| {
                let n = self.mercs.get(t).map_or(0, |m| m.len());
                let deaths = self.company_deaths.get(t);
                (0..n)
                    .map(|k| deaths.and_then(|d| d.get(k)).copied().unwrap_or(0))
                    .collect()
            })
            .collect()
    }

    /// Hulls each side has lost: its tanks destroyed.
    pub fn lost(&self) -> Vec<u32> {
        (0..self.factions.len())
            .map(|t| {
                self.fighters
                    .iter()
                    .filter(|f| f.team == t)
                    .map(|f| f.deaths)
                    .sum()
            })
            .collect()
    }

    /// Switch to `contract` (before the round starts).
    pub fn set_contract(&mut self, contract: Contract) {
        self.contract = contract;
        self.hold =
            (contract == Contract::Hold).then(|| Hold::new(&self.world.map, self.fighters.len()));
        self.raid = (contract == Contract::Raid).then(|| Raid::new(&self.world.map));
        self.time_left = self.round_time();
    }

    /// How long a round's clock runs: five minutes, under every contract.
    pub fn round_time(&self) -> f32 {
        ROUND_TIME
    }

    /// Side `team`'s score: kills under Attrition, whole seconds held under
    /// Hold; under Raid 1 for the side that won it (captured, or held out).
    pub fn score(&self, team: usize) -> u32 {
        if let Some(r) = &self.raid {
            return (r.winner() == Some(team)) as u32;
        }
        match &self.hold {
            Some(h) => h.held[team] as u32,
            None => self
                .fighters
                .iter()
                .filter(|f| f.team == team)
                .map(|f| f.kills)
                .sum(),
        }
    }

    /// Seconds tank `i` has spent on the site while its side held it (0
    /// outside the Hold contract).
    pub fn held(&self, i: usize) -> f32 {
        self.hold.as_ref().map_or(0.0, |h| h.own[i])
    }

    /// The side ahead on score (under Raid, the side that won it, none while
    /// it's on), or None while the lead is shared. A side that's spent
    /// its hulls can't lead; the last side still in leads whatever the score.
    pub fn leader(&self) -> Option<usize> {
        let still = self.contenders();
        if still.len() == 1 {
            return Some(still[0]);
        }
        if let Some(r) = &self.raid {
            return r.winner().filter(|t| still.contains(t));
        }
        let best = still.iter().map(|&t| self.score(t)).max()?;
        let mut top = still.iter().copied().filter(|&t| self.score(t) == best);
        let first = top.next()?;
        top.next().is_none().then_some(first)
    }

    /// Swap the player's hull, keeping health as a fraction of the new maximum.
    pub fn set_player_hull(&mut self, kind: HullKind) {
        let f = &mut self.fighters[0];
        let frac = f.health / f.levels.max_health(self.world.tanks[0].hull_kind);
        self.world.set_hull(0, kind);
        f.health = frac * f.levels.max_health(kind);
        self.fit_hull(0);
    }

    /// Tank `i`'s drive at its fighter's upgrade level.
    fn fit_hull(&mut self, i: usize) {
        let t = &mut self.world.tanks[i];
        t.hull = self.fighters[i].levels.hull(t.hull_kind);
    }

    /// Fit tank `i` with gear built to `levels`, at full health (before a
    /// round starts): a realm's tier, or a merc pilot's own (#438).
    pub fn set_gear(&mut self, i: usize, levels: Levels) {
        let f = &mut self.fighters[i];
        f.levels = levels;
        f.next_levels = None;
        f.health = levels.max_health(self.world.tanks[i].hull_kind);
        self.fit_hull(i);
    }

    /// Fit bot `i` with a kit of its own, `hull` and `turret`, built to
    /// `levels`, at full health (before a round starts): a merc drives its
    /// pilot's own kit, whoever hired them (#481).
    pub fn set_kit(&mut self, i: usize, hull: HullKind, turret: TurretKind, levels: Levels) {
        self.world.tanks[i].turret_kind = turret;
        self.world.set_hull(i, hull);
        self.set_gear(i, levels);
    }

    /// Side `team`'s realm kits its own tanks to `levels` (#481): a merc's
    /// seat that goes over to the realm comes back in its gear.
    pub fn set_realm_gear(&mut self, team: usize, levels: Levels) {
        if self.realm_gear.len() <= team {
            self.realm_gear.resize(team + 1, None);
        }
        self.realm_gear[team] = Some(levels);
    }

    /// Set the player's upgrade levels now, at full health (before a round starts).
    pub fn set_player_levels(&mut self, levels: Levels) {
        let f = &mut self.fighters[0];
        f.levels = levels;
        f.health = levels.max_health(self.world.tanks[0].hull_kind);
        self.fit_hull(0);
    }

    /// One fixed step. `player` drives tank 0; `fire` is the trigger held.
    pub fn step(&mut self, player: Command, fire: bool) {
        self.start();
        if self.sounds.len() > MAX_SOUNDS {
            self.sounds.drain(..self.sounds.len() - MAX_SOUNDS / 2);
        }
        if self.phase == Phase::Playing {
            if self.time_left == self.round_time() {
                self.sounds.push(Sound::Round(RoundCue::Start));
            }
            let before = self.time_left;
            self.time_left -= DT;
            // A tick each time the clock (which shows whole seconds, rounded
            // up) turns over to 10, 9 ... 1.
            let left = self.time_left.ceil();
            if left < before.ceil() && left <= COUNTDOWN as f32 && self.time_left > 0.0 {
                self.sounds.push(Sound::Round(RoundCue::Count(left as u8)));
            }
            if self.time_left <= 0.0 {
                self.time_left = 0.0;
                // A Raid is ended by the flag's step (the defenders held
                // out).
                if self.raid.is_none() {
                    self.end_round();
                }
            }
        } else {
            self.over_for += DT;
        }
        let playing = self.phase == Phase::Playing;

        let contacts: Vec<Contact> = self
            .fighters
            .iter()
            .zip(&self.world.tanks)
            .map(|(f, t)| Contact {
                targetable: f.alive && f.shield <= 0.0 && !f.is_husk(),
                team: f.team,
                health: f.health / f.max_health(t),
            })
            .collect();
        let objectives: Vec<Option<Objective>> = (0..self.fighters.len())
            .map(|i| self.objective(i))
            .collect();
        // Repair crates anyone can see: coming down under their canopies, or down.
        let crates: Vec<Vec2> = self
            .repairs
            .drops
            .iter()
            .filter_map(|d| d.crate_pos().map(|_| d.at))
            .collect();
        let mut cmds = Vec::with_capacity(self.fighters.len());
        let mut triggers = Vec::with_capacity(self.fighters.len());
        for i in 0..self.fighters.len() {
            let (c, f) = match &mut self.bots[i] {
                _ if !self.fighters[i].alive || !playing => (Command::default(), false),
                Some(bot) => bot.think(
                    i,
                    &self.world,
                    &contacts,
                    objectives[i],
                    &crates,
                    match &self.hover_nav {
                        Some(nav) if self.world.tanks[i].chassis.hover => nav,
                        _ => &self.nav,
                    },
                    DT,
                ),
                None => (player, fire),
            };
            // A husk's drive fades with it; a tank ringing up a charge braces.
            let s = self.fighters[i].strength();
            let brace = if self.fighters[i].charging {
                CHARGE_BRACE
            } else {
                1.0
            };
            // The flag weighs its carrier down.
            let laden = if self.raid.as_ref().and_then(|r| r.carrier()) == Some(i) {
                raid::CARRIER_THROTTLE
            } else {
                1.0
            };
            cmds.push(Command {
                throttle: c.throttle * s * brace * laden,
                steer: c.steer * s.sqrt() * brace,
                turret: c.turret * brace,
                ..c
            });
            triggers.push(f);
        }

        self.world.step(&cmds);
        self.sounds
            .extend(self.world.knocks.iter().map(|&k| Sound::Knock(k)));
        self.falls();
        self.outs();
        self.beams();
        self.rivers();
        self.splashes();
        self.husks();
        self.aim_assist();

        for (i, &trigger) in triggers.iter().enumerate() {
            let f = &mut self.fighters[i];
            f.reload_in -= DT;
            let shielded = f.shield > 0.0;
            f.shield -= DT;
            if shielded && f.shield <= 0.0 && f.alive {
                self.sounds.push(Sound::ShieldDown {
                    tank: i,
                    at: self.world.tanks[i].pos,
                });
            }
            if f.alive && f.arrived == 0.0 {
                self.sounds.push(Sound::Arrival {
                    tank: i,
                    faction: self.factions[f.team],
                    at: self.world.tanks[i].pos,
                });
            }
            f.arrived += DT;
            f.since_hit += DT;
            f.since_dealt += DT;
            f.since_repair += DT;
            f.beam = None;
            f.burning = Burn::Air;
            match f.levels.gun(self.world.tanks[i].turret_kind).action {
                Action::Beam {
                    range,
                    thermal_mass,
                } => {
                    let capacity = heat_capacity(self.world.tanks[i].hull_kind, thermal_mass);
                    if trigger && f.alive && !f.overheated {
                        f.heat += DT / capacity;
                        if f.heat >= 1.0 {
                            f.heat = 1.0;
                            f.overheated = true;
                            self.sounds.push(Sound::Overheat {
                                tank: i,
                                at: muzzle(&self.world.tanks[i]),
                            });
                        }
                        self.beam(i, range);
                    } else {
                        f.heat = (f.heat - COOL_RATE * DT / capacity).max(0.0);
                        if f.heat == 0.0 && f.overheated {
                            f.overheated = false;
                            if f.alive {
                                self.sounds.push(Sound::BeamReady {
                                    tank: i,
                                    at: muzzle(&self.world.tanks[i]),
                                });
                            }
                        }
                    }
                }
                Action::Shell(_) => {
                    let g = gun(self.world.tanks[i].turret_kind);
                    if g.spool > 0.0 {
                        // Spin up while the trigger is held; run down slower.
                        let t = &mut self.world.tanks[i];
                        t.spool = if trigger && f.alive {
                            (t.spool + DT / g.spool).min(1.0)
                        } else {
                            (t.spool - DT / (g.spool * 1.6)).max(0.0)
                        };
                        t.spin += DT * (1.5 + 26.0 * t.spool);
                    }
                    if g.charge > 0.0 {
                        self.charge(i, trigger, g.charge);
                    } else if trigger && f.alive && f.reload_in <= 0.0 {
                        self.shoot(i);
                    }
                }
            }
        }

        for (t, f) in self.world.tanks.iter_mut().zip(&self.fighters) {
            t.heat = f.heat;
            t.overheated = f.overheated;
            t.charge = f.charge;
            t.beaming = f.beam.is_some();
        }

        self.fly_shells();
        self.respawns();
        if playing && self.hulls.is_some() && self.contenders().len() <= 1 {
            // A side (or all but one) out of hulls: the fight's over.
            self.end_round();
        }
        let tanks: Vec<(&crate::sim::Tank, bool)> = self
            .world
            .tanks
            .iter()
            .zip(&self.fighters)
            .map(|(t, f)| (t, f.alive))
            .collect();
        self.ambience.step(&self.world.map, self.world.time, &tanks);
        if playing {
            self.pick_up_repairs();
            self.hold_site();
            self.raid_flag();
        }

        for b in &mut self.blasts {
            b.age += DT;
        }
        self.blasts.retain(|b| b.age < b.life());
        for k in &mut self.feed {
            k.age += DT;
        }
        self.feed.retain(|k| k.age < FEED_TIME);
        for x in &mut self.renown_pops {
            x.age += DT;
        }
        self.renown_pops.retain(|x| x.age < RENOWN_POP_TIME);
        for x in &mut self.scrap_pops {
            x.age += DT;
        }
        self.scrap_pops.retain(|x| x.age < SCRAP_POP_TIME);
    }

    /// Aim assist (Tanki-style, but gentle): bend each gun as little as it
    /// takes to hit a tank near its line of fire. Down the turret's heading,
    /// held level, the gun's line either strikes a tank already (then it's
    /// left alone, only lifted for the shot's drop) or passes it by; then it
    /// swings onto the nearest point of the tank (hull or turret), a little
    /// way in, up or down within the usual elevation range, and at most
    /// [`ASSIST_NUDGE`] to the side. Where on the tank the shot lands is the
    /// player's to choose: aim at its left side to spin it one way, its right
    /// the other, its turret to rock it. Far off, the nudge covers most of a
    /// tank, as aiming is little more than luck there anyway.
    ///
    /// A shot that takes time to land is judged by the path it really takes:
    /// with the motion it carries from the gun, against where the tank will
    /// be by then. The same limits hold: past them the turret has to lead.
    fn aim_assist(&mut self) {
        let n = self.world.tanks.len();
        for i in 0..n {
            let t = &self.world.tanks[i];
            let eye = t.turret_frame().transform_point3(t.turret_kind.trunnion());
            let yaw = t.turret_yaw();
            let g = self.fighters[i].levels.gun(t.turret_kind);
            let sight = self.world.map.atmosphere.sight();
            let range = g.range().min(ASSIST_RANGE).min(sight);
            // The nearest enemy in the cone that the gun can see. Nearest
            // first, so the costly checks stop at the first that passes.
            let mut candidates: Vec<(f32, usize)> = (0..n)
                .filter(|&j| {
                    j != i
                        && self.fighters[j].alive
                        && !self.fighters[j].is_husk()
                        && self.fighters[j].team != self.fighters[i].team
                })
                .filter_map(|j| {
                    let o = &self.world.tanks[j];
                    let centre = o.pos + o.up() * (o.chassis.hull_top * 0.7);
                    let to = centre - eye;
                    let flat = Vec2::new(to.x, to.z);
                    let d = flat.length();
                    if !(2.0..=range).contains(&d) {
                        return None;
                    }
                    // In the cone: as the shot will meet it.
                    let aim = self.intercept(i, j, to).0;
                    (wrap_angle(yaw_of(Vec2::new(aim.x, aim.z)) - yaw).abs() <= ASSIST_CONE)
                        .then_some((d, j))
                })
                .collect();
            // Stable: equally near ones keep their order, as before.
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            // Which way its shots really go, carrying its motion.
            let path = if g.speed().is_finite() {
                let v = Vec2::new(yaw.sin(), yaw.cos()) * g.speed();
                yaw_of(v + Vec2::new(t.vel.x, t.vel.z))
            } else {
                yaw
            };
            // A friend anywhere ahead within reach: only then is it worth
            // flying the shot out to see that it won't land on them.
            let allies_near = (0..n).any(|j| {
                if j == i
                    || !self.fighters[j].alive
                    || self.fighters[j].team != self.fighters[i].team
                {
                    return false;
                }
                let to = self.world.tanks[j].pos - eye;
                let flat = Vec2::new(to.x, to.z);
                flat.length() <= g.range() + 10.0
                    && (flat.length() < 8.0 || wrap_angle(yaw_of(flat) - path).abs() <= 0.5)
            });
            let mut best: Option<(f32, f32)> = None;
            for (_, j) in candidates {
                // Only where the gun can see: walls and hills still hide,
                // and so does a teammate (the shot would only stop on them).
                let clear = |aim: Vec3| {
                    let to = aim - eye;
                    let len = to.length();
                    self.world.raycast(eye, to / len, len) >= len - 0.3
                        && !self.ally_in_way(i, eye, aim)
                };
                // Both where it is now and where the shot will meet it.
                let seen = |aim: Vec3| {
                    let ahead = self.world.tanks[j].vel * self.intercept(i, j, aim - eye).1;
                    clear(aim) && (ahead.length() < 0.1 || clear(aim + ahead))
                };
                // The point nearest the line of fire, or, if that's hidden
                // (a tank up on a ledge shows only its turret over the lip,
                // not its underside), the middle of the turret, then its
                // crown, then the hull's upper half.
                let o = &self.world.tanks[j];
                let turret = self
                    .world
                    .physics
                    .colliders
                    .get(o.turret_hitbox)
                    .map(|c| c.compute_aabb());
                let middle = turret.map(|b| b.center());
                let crown = turret.map(|b| {
                    let c = b.center();
                    Vec3::new(c.x, c.y + b.half_extents().y * 0.6, c.z)
                });
                let hull = o.pos + o.up() * (o.chassis.hull_top * 0.7);
                // The line of fire as the tank meets it: the turret's, less
                // what it has to lead by.
                let lead = lead_angle(hull - eye, self.intercept(i, j, hull - eye).0);
                let line = yaw - lead;
                let near = self.aim_point(eye, Vec3::new(line.sin(), 0.0, line.cos()), j);
                let aim = [near, middle, crown, Some(hull)]
                    .into_iter()
                    .flatten()
                    .find(|&p| seen(p));
                let Some(aim) = aim else { continue };
                let to = self.intercept(i, j, aim - eye).0;
                // Never zero: the aim point can sit right over or under the
                // gun (a tank pressed up against it), and the lift would be NaN.
                let flat = Vec2::new(to.x, to.z).length().max(0.5);
                let lift = (to.y / flat).atan();
                let hull_pitch = t.turret_dir().y.clamp(-1.0, 1.0).asin();
                let side = wrap_angle(yaw_of(Vec2::new(to.x, to.z)) - yaw);
                let lay = (
                    (lift - hull_pitch).clamp(-0.15, 0.3),
                    side.clamp(-ASSIST_NUDGE, ASSIST_NUDGE),
                );
                // Laid there, the shot must not land on a friend: the gun
                // may only bend part way (the nudge is small), or the shot
                // may graze past the enemy, onto a friend beside or beyond.
                if allies_near && self.lands_on_ally(i, lay.0, lay.1) {
                    continue;
                }
                best = Some(lay);
                break;
            }
            let (pitch, side) = best.unwrap_or((0.0, 0.0));
            let t = &mut self.world.tanks[i];
            let k = 1.0 - (-DT * 12.0).exp();
            t.gun_pitch += (pitch - t.gun_pitch) * k;
            t.gun_yaw += (side - t.gun_yaw) * k;
            // Easing from one lay to the next can sweep the gun across a
            // friend: then it straightens at once, unless it would be on
            // them straight too (the turret itself points at them).
            let (p, s) = (t.gun_pitch, t.gun_yaw);
            if allies_near
                && (p != 0.0 || s != 0.0)
                && self.lands_on_ally(i, p, s)
                && !self.lands_on_ally(i, 0.0, 0.0)
            {
                let t = &mut self.world.tanks[i];
                t.gun_pitch = 0.0;
                t.gun_yaw = 0.0;
            }
        }
    }

    /// One step of tank `i`'s charge gun, which takes `secs` of holding the
    /// trigger to ring up. Full, it fires by itself; let go first and the
    /// charge drains away, and the gun is locked for a moment.
    fn charge(&mut self, i: usize, trigger: bool, secs: f32) {
        let f = &mut self.fighters[i];
        if trigger && f.alive && (f.charging || f.reload_in <= 0.0) {
            f.charging = true;
            f.charge = (f.charge + DT / secs).min(1.0);
            if f.charge >= 1.0 {
                f.charge = 0.0;
                f.charging = false;
                self.shoot(i);
            }
            return;
        }
        if f.charging {
            f.charging = false;
            f.reload_in = f.reload_in.max(CHARGE_LOCK);
            if f.alive {
                self.sounds.push(Sound::ChargeCancel {
                    tank: i,
                    at: muzzle(&self.world.tanks[i]),
                    charge: f.charge,
                });
            }
        }
        let f = &mut self.fighters[i];
        f.charge = (f.charge - DT / CHARGE_DRAIN).max(0.0);
    }

    /// Which way tank `i`'s gun must point, as a vector from its trunnion, for
    /// its shot to meet a point now `to` from the trunnion and moving with
    /// tank `j`, and the shot's flight time, s. Counts the motion the shot
    /// takes from tank `i`, and its drop.
    fn intercept(&self, i: usize, j: usize, to: Vec3) -> (Vec3, f32) {
        let t = &self.world.tanks[i];
        let g = self.fighters[i].levels.gun(t.turret_kind);
        let speed = g.speed();
        if !speed.is_finite() {
            return (to, 0.0);
        }
        let rel = self.world.tanks[j].vel - t.vel;
        // The shot sets off from the muzzle, `reach` along the gun:
        // |to + rel * time| = reach + speed * time.
        let reach = t.turret_kind.reach();
        let a = speed * speed - rel.length_squared();
        let b = reach * speed - to.dot(rel);
        let c = to.length_squared() - reach * reach;
        // Too fast to be sure of catching: as good as it gets is the plain
        // flight time.
        let time = if a > 1.0 {
            ((b * b + a * c).max(0.0).sqrt() - b) / a
        } else {
            (to.length() - reach) / speed
        }
        .clamp(0.0, g.range() / speed);
        let drop = Vec3::Y * (0.5 * g.gravity() * time * time);
        (to + rel * time + drop, time)
    }

    /// Where a gun at `eye`, aimed level along `dir`, should put its shot on
    /// tank `j` for the least correction: where that line strikes the tank's
    /// hull or turret, or, missing, the point of them nearest the line, moved
    /// [`ASSIST_INSET`] in so the shot lands on it, not grazing past.
    fn aim_point(&self, eye: Vec3, dir: Vec3, j: usize) -> Option<Vec3> {
        let o = &self.world.tanks[j];
        let parts: Vec<&Collider> = [o.collider, o.turret_hitbox]
            .iter()
            .filter_map(|&c| self.world.physics.colliders.get(c))
            .collect();
        let ray = Ray::new(eye, dir);
        let struck = parts
            .iter()
            .filter_map(|c| {
                c.shape()
                    .cast_ray(c.position(), &ray, ASSIST_RANGE * 2.0, true)
            })
            .min_by(f32::total_cmp);
        if let Some(toi) = struck {
            return Some(eye + dir * toi);
        }
        // Nearest points of a line and a convex shape: hop between the two a
        // few times (each hop only gets closer).
        let on_line = |p: Vec3| eye + dir * (p - eye).dot(dir).max(0.0);
        let mut p = on_line(o.pos);
        let mut near = None;
        for _ in 0..6 {
            let (q, c) = parts
                .iter()
                .map(|c| (c.shape().project_point(c.position(), p, true).point, *c))
                .min_by(|a, b| a.0.distance(p).total_cmp(&b.0.distance(p)))?;
            near = Some((q, c));
            p = on_line(q);
        }
        let (q, c) = near?;
        let inward = (c.compute_aabb().center() - q).normalize_or_zero();
        Some(q + inward * ASSIST_INSET)
    }

    fn shoot(&mut self, i: usize) {
        let t = &self.world.tanks[i];
        let g = self.fighters[i].levels.gun(t.turret_kind);
        let Action::Shell(spec) = g.action else {
            return;
        };
        let mut dir = t.gun_dir();
        if spec.spread > 0.0 {
            let jitter = Vec3::new(
                self.rng.range(-1.0, 1.0),
                self.rng.range(-0.5, 0.5),
                self.rng.range(-1.0, 1.0),
            );
            dir = (dir + jitter * spec.spread).normalize();
        }
        let from = self.clear_muzzle(t);
        self.sounds.push(Sound::Shot {
            tank: i,
            turret: t.turret_kind,
            at: from,
        });
        let mut shell = Shell {
            pos: from,
            prev: from,
            // An instant shot goes exactly where the gun points.
            vel: dir * spec.speed + if spec.instant { Vec3::ZERO } else { t.vel },
            owner: i,
            damage: g.damage * self.fighters[i].strength(),
            age: 0.0,
            spec,
            bounces: spec.bounces,
            seed: self.rng.f32(),
            passed: Vec::new(),
        };
        if spec.instant {
            // Land it now, then send off a tracer that stops where it landed.
            let reach = spec.speed * spec.life;
            self.travel(&mut shell, dir * reach);
            shell.spec.life = shell.pos.distance(from) / spec.speed;
            shell.pos = from;
            shell.prev = from;
        }
        self.shells.push(shell);
        // Carry the leftover fraction of a step so fast guns keep their exact rate.
        let reload = if g.spool > 0.0 {
            let spool = self.world.tanks[i].spool;
            g.reload / (SPOOL_FLOOR + (1.0 - SPOOL_FLOOR) * spool)
        } else {
            g.reload
        };
        let f = &mut self.fighters[i];
        f.reload_in = f.reload_in.max(-DT) + reload;
        if spec.look != Look::Flame {
            self.world.fire(i);
        } else {
            // A flamethrower pours: each puff pushes back, but no muzzle flash.
            self.world.recoil(i);
        }
        if let Some(b) = &mut self.bots[i] {
            b.fired();
        }
    }

    /// One step of tank `i`'s beam: burn whatever it touches first, harder
    /// up close. It bends onto an enemy just off its line.
    fn beam(&mut self, i: usize, range: f32) {
        let t = &self.world.tanks[i];
        let from = self.clear_muzzle(t);
        let dir = self.beam_assist(i, from, t.gun_dir(), range);
        let t = &self.world.tanks[i];
        let hit = self.world.physics.cast_ray(
            &Ray::new(from, dir),
            range,
            true,
            QueryFilter::default().exclude_rigid_body(t.body),
        );
        let (end, victim, d) = match hit {
            Some((c, toi)) => (from + dir * toi, self.world.tank_of(c), toi),
            None => (from + dir * range, None, range),
        };
        self.fighters[i].beam = Some(end);
        self.fighters[i].burning = match (hit, victim) {
            (_, Some(j)) => Burn::Tank(j),
            (Some(_), None) => Burn::Surface,
            (None, None) => Burn::Air,
        };
        let dmg = self.fighters[i]
            .levels
            .gun(self.world.tanks[i].turret_kind)
            .damage
            * self.fighters[i].strength()
            * beam_falloff(d, range)
            * DT;
        match victim {
            Some(j) => self.damage(i, j, dmg),
            // Bots correct their aim after a miss.
            None => {
                if let Some(b) = &mut self.bots[i] {
                    b.fired();
                }
            }
        }
    }

    /// Where `t`'s shots start: its muzzle, or, if the barrel is poking
    /// into something, just short of where it goes in, so a gun shoved
    /// against a wall can't shoot through it.
    fn clear_muzzle(&self, t: &Tank) -> Vec3 {
        let (breech, muzzle) = (t.breech(), t.muzzle());
        let to = muzzle - breech;
        let len = to.length();
        match self.world.physics.cast_ray(
            &Ray::new(breech, to / len),
            len,
            true,
            QueryFilter::default().exclude_rigid_body(t.body),
        ) {
            Some((_, toi)) => breech + to / len * (toi - 0.05).max(0.0),
            None => muzzle,
        }
    }

    /// Whether one of tank `i`'s teammates stands on the line from `from` to
    /// `to`: the assist never lays a gun on an enemy through a friend.
    fn ally_in_way(&self, i: usize, from: Vec3, to: Vec3) -> bool {
        let d = to - from;
        let len = d.length();
        if len < 1e-3 {
            return false;
        }
        let team = self.fighters[i].team;
        let ally = |c: ColliderHandle, _: &Collider| {
            self.world
                .tank_of(c)
                .is_some_and(|k| k != i && self.fighters[k].team == team)
        };
        self.world
            .physics
            .cast_ray(
                &Ray::new(from, d / len),
                len,
                true,
                QueryFilter::default().predicate(&ally),
            )
            .is_some()
    }

    /// Where tank `i`'s beam goes: `dir`, or straight onto the visible enemy
    /// closest (by angle, within `BEAM_ASSIST`) to it.
    fn beam_assist(&self, i: usize, from: Vec3, dir: Vec3, range: f32) -> Vec3 {
        let mut best: Option<(f32, Vec3)> = None;
        for (j, o) in self.world.tanks.iter().enumerate() {
            let f = &self.fighters[j];
            if j == i || !f.alive || f.is_husk() || f.team == self.fighters[i].team {
                continue;
            }
            let to = o.pos + o.up() * (o.chassis.hull_top * 0.6) - from;
            let d = to.length();
            if !(2.0..=range).contains(&d) {
                continue;
            }
            let off = dir.angle_between(to / d);
            if off > BEAM_ASSIST || best.is_some_and(|(b, _)| off >= b) {
                continue;
            }
            if ai::can_see(&self.world, from, o) && !self.ally_in_way(i, from, from + to) {
                best = Some((off, to / d));
            }
        }
        best.map_or(dir, |(_, d)| d)
    }

    /// Tank `j`'s hull and turret bounding spheres (center, radius).
    fn spheres(&self, j: usize) -> [(Vec3, f32); 2] {
        let t = &self.world.tanks[j];
        [t.collider, t.turret_hitbox].map(|c| {
            let col = self.world.physics.colliders.get(c);
            col.map_or((Vec3::ZERO, -1.0), |col| {
                let b = col.shape().compute_bounding_sphere(col.position());
                (b.center, b.radius)
            })
        })
    }

    fn fly_shells(&mut self) {
        // Only flames and tolls look at them.
        let reaching = |s: &Shell| matches!(s.spec.look, Look::Flame | Look::Toll);
        self.bounds = if self.shells.iter().any(reaching) {
            (0..self.world.tanks.len())
                .map(|j| self.spheres(j))
                .collect()
        } else {
            Vec::new()
        };
        let mut shells = std::mem::take(&mut self.shells);
        shells.retain_mut(|s| {
            s.age += DT;
            // An instant shot's tracer lingers a moment where it landed.
            let fade = if s.spec.instant { TRACER_FADE } else { 0.0 };
            if s.age > s.spec.life + fade {
                return false;
            }
            s.vel.y -= s.spec.gravity * GRAVITY * DT;
            s.prev = s.pos;
            let step = s.vel * DT;
            if s.spec.instant {
                // Already landed: only its tracer is still flying, and it
                // stops where the shot landed.
                let left = (s.spec.life - (s.age - DT)) / DT;
                s.pos += step * left.clamp(0.0, 1.0);
                return true;
            }
            let alive = self.travel(s, step);
            if alive && s.spec.look == Look::Flame {
                self.engulf(s);
            }
            if alive && s.spec.look == Look::Toll {
                return !self.strike(s);
            }
            alive
        });
        self.shells = shells;
        // Only good while the tanks stand still: `within` elsewhere does
        // without.
        self.bounds.clear();
    }

    /// Move shell `s` by `step`, or until it hits something on the way: a
    /// tank takes the hit, a wall stops it or (if it has bounces left) turns
    /// it. A flame pours on through tanks, burning each enemy once, and only
    /// walls stop it. False once it's spent.
    fn travel(&mut self, s: &mut Shell, mut step: Vec3) -> bool {
        // A surface the shot was found touching while already moving away
        // from it (an orb just skipped off it): passed through for the rest
        // of this step, or it would skip again on the spot.
        let mut leaving: Option<ColliderHandle> = None;
        loop {
            let len = step.length();
            if len < 1e-6 {
                return true;
            }
            let owner = self.world.tanks[s.owner].body;
            let world = &self.world;
            let skip = |c: ColliderHandle, _: &Collider| {
                leaving != Some(c) && world.tank_of(c).is_none_or(|j| !s.passed.contains(&j))
            };
            let filter = QueryFilter::default()
                .exclude_rigid_body(owner)
                .predicate(&skip);
            // A plasma orb is as big as its white-hot heart: it sweeps that
            // ball along, so it strikes whatever the heart touches. Everything
            // else is a point.
            let heart = match s.spec.look {
                Look::Plasma { size } => size * plasma_shrink(s) * HEART,
                _ => 0.0,
            };
            let hit = if heart > 0.0 {
                self.world
                    .physics
                    .cast_shape(
                        &Pose::from_translation(s.pos),
                        step / len,
                        &Ball::new(heart),
                        ShapeCastOptions::with_max_time_of_impact(len),
                        filter,
                    )
                    // The struck collider comes first: `normal1` is its outward normal.
                    .map(|(c, h)| (c, h.time_of_impact, h.normal1))
            } else {
                self.world
                    .physics
                    .cast_ray_and_get_normal(&Ray::new(s.pos, step / len), len, true, filter)
                    .map(|(c, ri)| (c, ri.time_of_impact, ri.normal))
            };
            let Some((c, toi, normal)) = hit else {
                self.shot_in(s, s.pos, s.pos + step);
                s.pos += step;
                return true;
            };
            // Where it struck: the heart's surface, against what it touched.
            let at = s.pos + step / len * toi - normal * heart;
            let tank = self.world.tank_of(c);
            if tank.is_none() && step.dot(normal) >= 0.0 && leaving.is_none() {
                leaving = Some(c);
                continue;
            }
            match tank {
                Some(j) if s.spec.look == Look::Flame => {
                    self.hit(s, j, at);
                    s.passed.push(j);
                    // Carry on from where it touched, with the rest of the step.
                    step -= at - s.pos;
                    s.pos = at;
                }
                _ => {
                    self.shot_in(s, s.pos, at);
                    return self.land(s, c, at, normal, heart);
                }
            }
        }
    }

    /// Flame puff `s` burns every tank inside the fire it shows (not just
    /// those its centre passes through), each once, unless a wall stands
    /// between its centre and the tank.
    fn engulf(&mut self, s: &mut Shell) {
        let reach = flame_reach(s);
        for j in 0..self.world.tanks.len() {
            if j == s.owner || s.passed.contains(&j) {
                continue;
            }
            if let Some(near) = self.within(s.pos, j, reach) {
                self.hit(s, j, near);
                s.passed.push(j);
            }
        }
    }

    /// A toll `s` strikes the nearest enemy within `TOLL_RADIUS` of it (a
    /// wall between them shields it; a teammate it passes by is left be,
    /// though one it runs straight into still stops it, as any shot). True
    /// if it struck one, and is spent.
    fn strike(&mut self, s: &mut Shell) -> bool {
        let team = self.fighters[s.owner].team;
        let near = (0..self.world.tanks.len())
            .filter(|&j| self.fighters[j].team != team)
            .filter_map(|j| self.within(s.pos, j, TOLL_RADIUS).map(|p| (j, p)))
            .min_by(|a, b| a.1.distance(s.pos).total_cmp(&b.1.distance(s.pos)));
        let Some((j, at)) = near else {
            return false;
        };
        s.pos = at;
        self.hit(s, j, at);
        true
    }

    /// The nearest point of tank `j`'s hull or turret to `from`, if it's
    /// within `reach` and no wall (or the ground) stands between them.
    fn within(&self, from: Vec3, j: usize, reach: f32) -> Option<Vec3> {
        let t = &self.world.tanks[j];
        // Out of reach of its bounding sphere is out of reach of the shape:
        // skips the exact (and costly) projection for the far tanks.
        let near_enough = |k: usize| {
            self.bounds
                .get(j)
                .is_none_or(|b| b[k].0.distance(from) - b[k].1 <= reach)
        };
        let (near, d) = [t.collider, t.turret_hitbox]
            .iter()
            .enumerate()
            .filter(|&(k, _)| near_enough(k))
            .filter_map(|(_, &c)| self.world.physics.colliders.get(c))
            .map(|col| {
                let p = col.shape().project_point(col.position(), from, true).point;
                (p, p.distance(from))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        if d > reach {
            return None;
        }
        // Walls (and the ground) still stop it: only tanks are see-through.
        let world = &self.world;
        let tank = |c: ColliderHandle, _: &Collider| world.tank_of(c).is_none();
        let blocked = d > 1e-3
            && self
                .world
                .physics
                .cast_ray(
                    &Ray::new(from, (near - from) / d),
                    d,
                    true,
                    QueryFilter::default().predicate(&tank),
                )
                .is_some();
        (!blocked).then_some(near)
    }

    /// Shell `s` ran into collider `c` at `at` (surface normal `n`).
    /// A shell of radius `r` (0 for a point) is kept that far off the surface.
    fn land(&mut self, s: &mut Shell, c: ColliderHandle, at: Vec3, n: Vec3, r: f32) -> bool {
        s.pos = at;
        match self.world.tank_of(c) {
            Some(j) => {
                self.hit(s, j, at);
                false
            }
            None if s.bounces > 0 => {
                // Ricochet: mirror off the surface and carry on.
                s.vel -= 2.0 * s.vel.dot(n) * n;
                s.pos = at + n * (r + 0.05);
                s.bounces -= 1;
                // The skin sheds plasma at every skip.
                s.damage *= BOUNCE_KEEP;
                self.blasts
                    .push(Blast::new(at, impact_kind(&s.spec, false)));
                self.sounds.push(Sound::Bounce { at });
                true
            }
            None => {
                // (On a river's bed there's nothing to see: it splashed.)
                if s.spec.look != Look::Flame && !self.in_river(at) {
                    self.blasts
                        .push(Blast::new(at, impact_kind(&s.spec, false)));
                    self.sounds.push(Sound::Impact {
                        at,
                        plasma: matches!(s.spec.look, Look::Plasma { .. } | Look::Bolt { .. }),
                    });
                }
                false
            }
        }
    }

    fn hit(&mut self, s: &Shell, j: usize, at: Vec3) {
        // No friendly fire: an ally just stops the shot (a flame pours on
        // past it unharmed), though the shot still shoves it.
        if self.fighters[j].team == self.fighters[s.owner].team {
            if s.spec.look != Look::Flame {
                self.blasts
                    .push(Blast::new(at, impact_kind(&s.spec, false)));
                self.sounds.push(Sound::Hit { at, victim: j });
                self.knock(s, j, at);
            }
            return;
        }
        self.knock(s, j, at);
        if s.spec.look != Look::Flame {
            self.blasts.push(Blast::new(at, impact_kind(&s.spec, true)));
            self.sounds.push(if self.fighters[j].alive {
                Sound::Hit { at, victim: j }
            } else {
                Sound::Impact {
                    at,
                    plasma: matches!(s.spec.look, Look::Plasma { .. } | Look::Bolt { .. }),
                }
            });
        }
        self.damage(s.owner, j, s.damage);
    }

    /// Shot `s` landing on tank `j` at `at` hands it the momentum its gun
    /// kicked back with (less what it shed skipping off walls), along its
    /// flight, where it lands: a hit off-centre slews the hull round, one
    /// high on the turret rocks it hard, one low near its centre of mass
    /// barely tips it. A Knell's toll hands it far more, and throws it up
    /// as well.
    fn knock(&mut self, s: &Shell, j: usize, at: Vec3) {
        let d = s.vel.normalize_or_zero();
        if s.spec.look == Look::Toll {
            // Up and away from right where it struck: a high hit bowls it over.
            self.world
                .push(j, (d + Vec3::Y * KNELL_LIFT) * KNELL_KNOCK, at);
            return;
        }
        let kind = self.world.tanks[s.owner].turret_kind;
        let skips = s.spec.bounces.saturating_sub(s.bounces) as i32;
        // Plasma and crystal darts hit harder than they kick: they land
        // with more shove than the gun takes back.
        let hits_harder = if kind.maker() == Faction::Ithessar {
            ITHESSAR_KNOCK
        } else {
            1.0
        };
        let momentum = kind.recoil() * hits_harder * BOUNCE_KEEP.powi(skips);
        self.world.push(j, d * momentum, at);
    }

    /// `owner` deals `amount` to tank `j` (spawn shields and the round's end permitting).
    fn damage(&mut self, owner: usize, j: usize, amount: f32) {
        // No friendly fire (beams land here directly).
        if owner != j && self.fighters[owner].team == self.fighters[j].team {
            return;
        }
        let v = &mut self.fighters[j];
        if !v.alive || v.shield > 0.0 || v.is_husk() || self.phase != Phase::Playing {
            return;
        }
        let dealt = amount.min(v.health);
        v.health -= amount;
        v.since_hit = 0.0;
        if owner != j {
            v.hit_by = Some(owner);
        }
        let o = &mut self.fighters[owner];
        o.since_dealt = 0.0;
        if owner != j {
            o.damage_dealt += dealt;
        }
        if self.fighters[j].health <= 0.0 {
            self.kill(owner, j);
        }
    }

    /// `victim` is destroyed: the kill is paid now. A Vigil doesn't go down
    /// yet; it runs on as a husk and is wrecked when that runs out.
    fn kill(&mut self, killer: usize, victim: usize) {
        let v = &mut self.fighters[victim];
        v.health = 0.0;
        v.burned = false;
        v.deaths += 1;
        if let Some(k) = self.seat_company.get(victim).copied().flatten() {
            let team = v.team;
            if self.company_deaths.len() <= team {
                self.company_deaths.resize(team + 1, Vec::new());
            }
            let deaths = &mut self.company_deaths[team];
            if deaths.len() <= k {
                deaths.resize(k + 1, 0);
            }
            deaths[k] += 1;
            // Yours: one of your own hulls, while you have any.
            if victim == 0 && self.crew_team == Some(team) && self.own_hulls > 0 {
                self.own_hulls -= 1;
                self.own_lost += 1;
            }
        }
        v.killed_by = Some(killer);
        if killer != victim {
            // The wreck's parts, to reverse-engineer (#438): an enemy's only.
            if self.fighters[killer].team != self.fighters[victim].team {
                use crate::economy::Part;
                let (t, l) = (&self.world.tanks[victim], self.fighters[victim].levels);
                let hull = Part::Hull(t.hull_kind);
                let turret = Part::Turret(t.turret_kind);
                let wreck = [(hull, l.of(hull)), (turret, l.of(turret))];
                let had = self.fighters[killer].scrap.len();
                self.fighters[killer].scrap.extend(wreck);
                if killer == 0 && !self.left {
                    self.pop_scrap(had);
                }
            }
            self.fighters[killer].kills += 1;
            if killer == 0 {
                self.award(KILL_RENOWN, "KILL");
                self.sounds.push(Sound::Confirm);
            }
        }
        self.feed.push(Kill {
            killer,
            victim,
            age: 0.0,
        });
        let t = &self.world.tanks[victim];
        if t.hull_kind == HullKind::Vigil {
            // The crystal won't let it stop: its shell cracks and the light
            // pours out, but it keeps going.
            let at = t.pos + t.up() * 1.3;
            self.fighters[victim].husk = HUSK_STRONG + HUSK_FADE;
            self.world.tanks[victim].husk = Some(1.0);
            self.blasts.push(Blast::new(at, BlastKind::Shatter(3.0)));
            self.sounds.push(Sound::Shatter { at });
            return;
        }
        self.wreck(victim);
    }

    /// `victim` goes down for good: a wreck until it respawns.
    fn wreck(&mut self, victim: usize) {
        let v = &mut self.fighters[victim];
        v.alive = false;
        v.husk = 0.0;
        v.respawn_in = RESPAWN_TIME;
        self.world.tanks[victim].dead = true;
        self.world.tanks[victim].husk = None;
        let t = &self.world.tanks[victim];
        let (pos, mass) = (t.pos, t.chassis.mass);
        if t.hull_kind == HullKind::Vigil {
            // The last of the light goes out.
            let at = pos + t.up() * 1.3;
            self.blasts.push(Blast::new(at, BlastKind::Shatter(1.5)));
            self.sounds.push(Sound::Gutter { at });
        } else {
            self.blasts
                .push(Blast::new(pos + Vec3::Y * 1.2, BlastKind::Kill));
            self.sounds.push(Sound::Kill {
                at: pos + Vec3::Y * 1.2,
            });
        }
        if t.chassis.hover {
            // The field lets go: its plasma bursts out of the split spine.
            self.blasts
                .push(Blast::new(pos + t.up() * 1.3, BlastKind::Plasma(3.5)));
        }
        // Pop the wreck up and give it a lazy tumble.
        let off = Vec3::new(self.rng.range(-0.6, 0.6), 0.0, self.rng.range(-0.6, 0.6));
        self.world.push(victim, Vec3::Y * mass * 4.5, pos + off);
        self.world.spin(
            victim,
            Vec3::new(self.rng.range(-1.0, 1.0), 0.0, self.rng.range(-1.0, 1.0)) * mass * 1.2,
        );
        if let Some(b) = &mut self.bots[victim] {
            b.reset();
        }
    }

    /// Over the edge (a mesa map): dead on impact, once it hits the floor
    /// (`landed`), not as it drops past the fall line. Whoever hit it last in
    /// the last few seconds knocked it off and gets the kill.
    fn falls(&mut self) {
        let Some(fall_y) = self.world.map.fall_y else {
            return;
        };
        for i in 0..self.fighters.len() {
            let f = &self.fighters[i];
            let t = &self.world.tanks[i];
            if !f.alive || f.is_husk() || t.pos.y > fall_y || !landed(&self.world.map, t) {
                continue;
            }
            let killer = f.hit_by.filter(|_| f.since_hit < FALL_CREDIT).unwrap_or(i);
            self.kill(killer, i);
        }
    }

    /// Out of the arena (knocked over the edge wall by a hard shot, say):
    /// dead as soon as it comes down on the ground out there, a Vigil
    /// included, husk and all. Whoever hit it last knocked it out and gets
    /// the kill, as for a fall.
    fn outs(&mut self) {
        let map = &self.world.map;
        let out: Vec<usize> = (0..self.fighters.len())
            .filter(|&i| {
                let t = &self.world.tanks[i];
                let f = &self.fighters[i];
                f.alive && map.is_out(t.pos) && (f.is_husk() || landed_out(map, t))
            })
            .collect();
        for i in out {
            self.destroy_outright(i);
        }
    }

    /// Tank `i` goes down for good now, a Vigil husk and all. Whoever hit it
    /// last in the last few seconds gets the kill, as for a fall.
    fn destroy_outright(&mut self, i: usize) {
        let f = &self.fighters[i];
        if !f.is_husk() {
            let killer = f.hit_by.filter(|_| f.since_hit < FALL_CREDIT).unwrap_or(i);
            self.kill(killer, i);
        }
        if self.fighters[i].alive {
            self.wreck(i);
        }
    }

    /// The player blows up their own tank, spawn shield or not. It's a death
    /// like any other: the hull is spent, and a recent hit still gets the kill.
    pub fn self_destruct(&mut self) {
        if self.phase == Phase::Playing && self.fighters[0].alive {
            self.destroy_outright(0);
        }
    }

    /// Into a borer's beam (see `Map::beams`): destroyed outright, a Vigil
    /// husk and all. Whoever hit it last in the last few seconds drove it
    /// in and gets the kill, as for a fall.
    fn beams(&mut self) {
        if self.world.map.beams.is_empty() {
            return;
        }
        let map = &self.world.map;
        let hit: Vec<usize> = (0..self.fighters.len())
            .filter(|&i| {
                self.fighters[i].alive && map.beams.iter().any(|b| in_beam(b, &self.world.tanks[i]))
            })
            .collect();
        for i in hit {
            self.destroy_outright(i);
        }
    }

    /// Any tank that's sunk in a plasma river (not riding on it) burns;
    /// whoever knocked it in gets the kill.
    fn rivers(&mut self) {
        if self.world.map.rivers.is_empty() {
            return;
        }
        let map = &self.world.map;
        let tanks = &self.world.tanks;
        let burning: Vec<Option<f32>> = (0..self.fighters.len())
            .map(|i| {
                let f = &self.fighters[i];
                let t = &tanks[i];
                if !f.alive || f.is_husk() || f.shield > 0.0 || t.chassis.hover {
                    return None;
                }
                map.rivers
                    .iter()
                    .filter_map(|r| r.surface(Vec2::new(t.pos.x, t.pos.z), 0.0))
                    .find(|y| t.pos.y < y + 0.5)
            })
            .collect();
        let time = self.world.time;
        for (i, surface) in burning.into_iter().enumerate() {
            self.fighters[i].in_plasma = surface;
            let Some(y) = surface else {
                continue;
            };
            // Smoke rolls up off it. (Scattered by a hash: it's only looks,
            // so it leaves the match's rng alone.)
            if (time / 0.09).floor() != ((time - DT) / 0.09).floor() {
                let t = &self.world.tanks[i];
                let k = fx::seed_at(Vec3::new(i as f32, time, 0.0));
                let h = |n: f32| fx::seed_at(Vec3::new(k * 91.0, n, k * 37.0));
                let off = Vec3::new(h(1.0) * 2.0 - 1.0, 0.0, h(2.0) * 2.0 - 1.0);
                let mut p = t.pos + off * 1.4;
                p.y = fx::fire_base(t.pos.y, y);
                self.blasts.push(Blast {
                    drift: off * 1.5 + Vec3::Y * (4.0 + 2.5 * h(3.0)),
                    ..Blast::new(p, BlastKind::Smoke)
                });
            }
            let f = &self.fighters[i];
            let killer = f.hit_by.filter(|_| f.since_hit < FALL_CREDIT).unwrap_or(i);
            // (Its own damage, so a shove's credit runs out as it would.)
            let burn = max_health(self.world.tanks[i].hull_kind) / crate::map::river::BURN * DT;
            let f = &mut self.fighters[i];
            f.health -= burn;
            if f.health <= 0.0 {
                f.in_plasma = None;
                self.kill(killer, i);
                self.fighters[i].burned = true;
                if self.fighters[i].alive {
                    self.wreck(i);
                }
            }
        }
    }

    /// A tank or wreck that's just sunk under a plasma river's surface
    /// splashes.
    fn splashes(&mut self) {
        if self.world.map.rivers.is_empty() {
            return;
        }
        for i in 0..self.fighters.len() {
            let t = &self.world.tanks[i];
            let at = t.pos + t.up() * HULL_MIDDLE;
            let over = self
                .world
                .map
                .rivers
                .iter()
                .find_map(|r| r.surface(flat(at), 0.0));
            let was = self.fighters[i].sunk;
            let line = if was { SUNK.1 } else { SUNK.0 };
            let sunk = over.is_some_and(|y| at.y < y + line);
            self.fighters[i].sunk = sunk;
            if let Some(y) = over
                && sunk
                && !was
            {
                let size = tank_splash(t.chassis.mass, t.vel.length());
                self.splash(Vec3::new(at.x, y, at.z), size);
            }
        }
    }

    /// Shot `s` splashes where it goes into a plasma river on its way
    /// straight from `from` to `to`.
    fn shot_in(&mut self, s: &Shell, from: Vec3, to: Vec3) {
        let Some(size) = shot_splash(s) else {
            return;
        };
        let rivers = &self.world.map.rivers;
        if let Some(at) = rivers.iter().find_map(|r| r.entry(from, to)) {
            self.splash(at, size);
        }
    }

    fn splash(&mut self, at: Vec3, size: f32) {
        self.blasts.push(Blast::new(at, BlastKind::Splash(size)));
        self.sounds.push(Sound::Splash { at, size });
    }

    /// Under a plasma river's surface.
    fn in_river(&self, p: Vec3) -> bool {
        self.world
            .map
            .rivers
            .iter()
            .any(|r| r.surface(flat(p), 0.0).is_some_and(|y| p.y < y))
    }

    /// Run down every husk's time: light leaks out of its cracks, and when
    /// the time is up it's wrecked.
    fn husks(&mut self) {
        for i in 0..self.fighters.len() {
            if !self.fighters[i].is_husk() {
                continue;
            }
            let before = self.fighters[i].husk;
            self.fighters[i].husk -= DT;
            let s = self.fighters[i].strength();
            self.world.tanks[i].husk = Some(s);
            // Its bell tolls as it goes, each a little weaker; the last is
            // the one it goes out on (`wreck`).
            let run = HUSK_STRONG + HUSK_FADE;
            let (was, now) = (run - before, run - self.fighters[i].husk);
            if (was / HUSK_TOLL).floor() != (now / HUSK_TOLL).floor()
                && self.fighters[i].husk > HUSK_TOLL * 0.5
            {
                let t = &self.world.tanks[i];
                self.sounds.push(Sound::Toll {
                    at: t.pos + t.up() * 1.3,
                    strength: s,
                });
            }
            // Motes of light leak out, fewer as it fades.
            let every = 0.06 / s.max(0.25);
            if (before / every).floor() != (self.fighters[i].husk / every).floor() {
                let t = &self.world.tanks[i];
                let off = t.rot
                    * Vec3::new(
                        self.rng.range(-1.4, 1.4),
                        self.rng.range(0.6, 1.6),
                        self.rng.range(-2.0, 2.0),
                    );
                let drift = off.normalize_or_zero() * self.rng.range(0.5, 1.5)
                    + Vec3::Y * self.rng.range(1.5, 3.5);
                self.blasts.push(Blast {
                    drift,
                    ..Blast::new(t.pos + off, BlastKind::Mote)
                });
            }
            if self.fighters[i].husk <= 0.0 {
                self.wreck(i);
            }
        }
    }

    /// Pop up what the wreck just added to your scrap (from `had` on) taught,
    /// on top of what the round's earlier ones did (#444). Outside the war
    /// (nothing known to learn on) there's nothing to show.
    fn pop_scrap(&mut self, had: usize) {
        let Some(before) = self.known else { return };
        let scrap = &self.fighters[0].scrap;
        let mut k = before;
        for &(part, level) in &scrap[..had] {
            k.scrap(part, level);
        }
        for s in crate::economy::scrapped(k, &scrap[had..]) {
            self.scrap_pops.push(ScrapPop {
                scrapped: s,
                age: 0.0,
            });
        }
    }

    fn award(&mut self, amount: u32, reason: &'static str) {
        // Left (#427): whoever has your seat now earns you nothing.
        if self.left {
            return;
        }
        self.renown += amount;
        self.renown_pops.push(RenownPop {
            amount,
            reason,
            age: 0.0,
        });
    }

    /// Bank time for the side holding the site; pay the player renown for their
    /// own time on it, and end the round when a side reaches the target.
    fn hold_site(&mut self) {
        let Some(h) = &mut self.hold else { return };
        let fighters = &self.fighters;
        let before = h.own[0];
        h.step(DT, &self.world.tanks, |i| {
            fighters[i].alive.then_some(fighters[i].team)
        });
        let paid = (h.own[0] / hold::RENOWN_EVERY).floor() > (before / hold::RENOWN_EVERY).floor();
        let won = h.winner().is_some();
        if let Some(cue) = h.cue() {
            self.sounds.push(Sound::Hold(cue));
        }
        if paid {
            self.sounds.push(Sound::Hold(hold::Cue::Paid));
            self.award(hold::HOLD_RENOWN, "HOLDING");
        }
        if won {
            self.end_round();
        }
    }

    /// Where bot `i` is sent, if anywhere: the Hold site; under Raid, the
    /// flag (to take it, or to send it home), its carrier (to escort it or
    /// hunt it down), the stand it's on (to guard it), or, carrying it, home.
    fn objective(&self, i: usize) -> Option<Objective> {
        if let Some(h) = &self.hold {
            // A side's tanks go round the sites in turn.
            let team = self.fighters[i].team;
            let k = self.fighters[..i].iter().filter(|f| f.team == team).count();
            let site = &h.sites[k % h.sites.len()];
            return Some(Objective::ring(site.at, hold::RADIUS));
        }
        let r = self.raid.as_ref()?;
        let on = |p: Vec3, radius: f32, fight: bool| {
            Some(Objective {
                at: flat(p),
                radius,
                level: p.y,
                fight,
            })
        };
        let flag = r.flag_at(&self.world.tanks);
        let attacking = self.fighters[i].team == r.attackers();
        match (attacking, r.flag) {
            (true, raid::Flag::Carried(c)) if c == i => on(r.capture_point(), 3.0, false),
            (true, raid::Flag::Carried(_)) => on(flag, 14.0, true),
            (true, _) => on(flag, 2.5, true),
            (false, raid::Flag::Home) => on(flag, 16.0, true),
            (false, raid::Flag::Carried(_)) => on(flag, 6.0, true),
            (false, raid::Flag::Dropped { .. }) => on(flag, 2.5, true),
        }
    }

    /// Step the Raid's flag: picked up, carried, dropped, sent home,
    /// captured. The player hears each from their side's point of view and
    /// is paid for capturing and for sending it home. A capture, or the
    /// clock running out, is the match over.
    fn raid_flag(&mut self) {
        let Some(r) = &mut self.raid else { return };
        let fighters = &self.fighters;
        let ended = r.step(DT, self.time_left, &self.world.tanks, |i| {
            (fighters[i].alive && !fighters[i].is_husk()).then_some(fighters[i].team)
        });
        let att = r.attackers();
        let events = std::mem::take(&mut r.events);
        let mine = self.fighters[0].team;
        let good = |yes: bool| {
            Sound::Hold(if yes {
                hold::Cue::Taken
            } else {
                hold::Cue::Lost
            })
        };
        for e in events {
            let sound = match e {
                raid::Event::Taken { by } => good(self.fighters[by].team == mine),
                raid::Event::Dropped { .. } => Sound::Hold(hold::Cue::Contested),
                raid::Event::Returned { by } => {
                    if by == Some(0) {
                        self.award(raid::RETURN_RENOWN, "RETURNED");
                    }
                    good(att != mine)
                }
                raid::Event::Captured { by } => {
                    if by == 0 {
                        self.award(raid::CAPTURE_RENOWN, "CAPTURED");
                    }
                    good(att == mine)
                }
                raid::Event::HeldOut => good(att != mine),
            };
            self.sounds.push(sound);
        }
        if ended {
            self.end_round();
        }
    }

    /// The round is over: stop the fight and say how it went.
    fn end_round(&mut self) {
        self.phase = Phase::Over;
        self.shells.clear();
        self.sounds.push(Sound::Round(RoundCue::End));
        self.sounds.push(Sound::Round(
            match crate::economy::Payout::of(self).outcome {
                crate::economy::Outcome::Won => RoundCue::Won,
                crate::economy::Outcome::Draw => RoundCue::Draw,
                crate::economy::Outcome::Lost => RoundCue::Lost,
            },
        ));
    }

    fn pick_up_repairs(&mut self) {
        let (fighters, tanks) = (&self.fighters, &self.world.tanks);
        let picked = self.repairs.step(DT, tanks, |i| {
            fighters[i].alive
                && !fighters[i].is_husk()
                && fighters[i].health < fighters[i].max_health(&tanks[i])
        });
        for (i, at) in picked {
            let max = self.fighters[i].max_health(&self.world.tanks[i]);
            let f = &mut self.fighters[i];
            let before = f.health;
            f.health = (f.health + max * crate::repair::HEAL_FRACTION).min(max);
            f.repaired = f.health - before;
            f.since_repair = 0.0;
            self.blasts.push(Blast::new(at, BlastKind::Repair));
            self.sounds.push(Sound::Repair { at });
        }
        for (m, at) in self.repairs.moments.drain(..) {
            self.sounds.push(match m {
                crate::repair::Moment::Released => Sound::RepairDrop { at },
                crate::repair::Moment::Landed => Sound::RepairLanded { at },
            });
        }
    }

    fn respawns(&mut self) {
        for i in 0..self.fighters.len() {
            if self.fighters[i].alive {
                continue;
            }
            let empty = self.world.tanks[i].empty;
            let f = &mut self.fighters[i];
            let before = f.respawn_in;
            f.respawn_in -= DT;
            // Wrecks burn: puffs of flame off the hull that roll up and
            // apart as smoke.
            // Every 0.25 s a puff draws on the match's rng (as it always has,
            // so the fight plays out the same); the ones in between are
            // scattered by a hash, which leaves the rng alone.
            let tick = |dt: f32| (before / dt).floor() != (f.respawn_in / dt).floor();
            let (from_rng, between) = (tick(0.25), tick(0.1));
            // (An empty seat has no wreck.)
            if !empty && (from_rng || between) {
                let (x, z, up) = if from_rng {
                    (
                        self.rng.range(-1.0, 1.0),
                        self.rng.range(-1.0, 1.0),
                        self.rng.range(3.5, 5.5),
                    )
                } else {
                    let k = fx::seed_at(Vec3::new(i as f32, f.respawn_in, 0.0));
                    let h = |n: f32| fx::seed_at(Vec3::new(k * 91.0, n, k * 37.0));
                    (h(1.0) * 2.0 - 1.0, h(2.0) * 2.0 - 1.0, 3.5 + 2.0 * h(3.0))
                };
                let off = Vec3::new(x, 0.0, z);
                let p = self.world.tanks[i].pos + Vec3::Y * 1.2 + off;
                let drift = off * 1.5 + Vec3::Y * up;
                self.blasts.push(Blast {
                    drift,
                    ..Blast::new(p, BlastKind::Smoke)
                });
            }
            if f.respawn_in > 0.0 || self.phase != Phase::Playing {
                continue;
            }
            if !self.field(i) {
                // The side's allocation is spent (or your company's): this
                // tank stays a wreck, or its seat empty.
                self.fighters[i].respawn_in = 0.0;
            }
        }
    }

    /// Put a tank in seat `i`, at the round's start or coming back: in a
    /// hull its side has left (`rehull`), at its base (`revive`). The one way
    /// any tank comes into the fight. False if there's no hull for it.
    fn field(&mut self, i: usize) -> bool {
        if self.is_closed(i) || !self.rehull(i) {
            return false;
        }
        let living: Vec<(usize, Vec2)> = (0..self.fighters.len())
            .filter(|&j| j != i && self.fighters[j].alive)
            .map(|j| (self.fighters[j].team, flat(self.world.tanks[j].pos)))
            .collect();
        self.revive(i, &living);
        true
    }

    /// Tank `i` is coming back: take it a hull, if its side has one left.
    /// Under an allocation, a company's tank comes back in one of its
    /// company's hulls while there are any but yours (`own_hulls`); then a
    /// bot's seat is the realm's. You come back only in your company's:
    /// when they're spent, you're out (`crew_out`).
    fn rehull(&mut self, i: usize) -> bool {
        let team = self.fighters[i].team;
        let k = self.seat_pool(i);
        if self.is_crew(i) && k.is_some_and(|k| self.company_hulls(team, k) == 0) {
            self.crew_out = true;
            return false;
        }
        // A merc out of hulls is done; with nobody of the realm's to take
        // over, so is the seat.
        let done = k.is_some_and(|k| self.mercs[team][k].hulls <= self.held_for(i, k));
        if done && self.reserve.get(team).copied().flatten() == Some(0) {
            self.closed.resize(self.fighters.len(), false);
            self.closed[i] = true;
            return false;
        }
        if !self.take_hull(team) {
            return false;
        }
        if let Some(k) = k {
            let held = self.held_for(i, k);
            match &mut self.mercs[team][k].hulls {
                h if *h > held => *h -= 1,
                _ => {
                    if let Some(Some(n)) = self.reserve.get_mut(team) {
                        *n -= 1;
                    }
                    self.hand_over(i);
                }
            }
        }
        true
    }

    /// Seat `i`'s merc is done, the company's hulls spent: the seat is the
    /// realm's now, under a new pilot of its own (#389). The merc keeps
    /// their row, with what they did in it.
    fn hand_over(&mut self, i: usize) {
        let mut merc = self.pilot(i);
        merc.active = false;
        self.retired.push(merc);
        if self.took_seat.len() < self.fighters.len() {
            self.took_seat.resize(self.fighters.len(), (0, 0, 0.0));
        }
        let f = &self.fighters[i];
        self.took_seat[i] = (f.kills, f.deaths, self.held(i));
        self.world.tanks[i].company = false;
        self.seat_company[i] = None;
        // The realm's pilot comes in the realm's own kit, not the merc's
        // (#481), any of its hulls and guns, dealt at random like the seats
        // at the start: not by seat number, which on a two-sided field is
        // even for every seat of a side and gave it one gun only (#492).
        // (You keep yours: you're never handed over.)
        let team = self.fighters[i].team;
        if i != 0 {
            let faction = self.factions[team];
            let hulls = faction.hulls();
            let guns = faction.turrets();
            if !hulls.is_empty() && !guns.is_empty() {
                let hull = hulls[self.rng.index(hulls.len())];
                let gun = guns[self.rng.index(guns.len())];
                self.fighters[i].next_kit = Some((hull, gun));
            }
            if let Some(Some(levels)) = self.realm_gear.get(team).copied() {
                self.fighters[i].next_levels = Some(levels);
            }
        }
    }

    /// Whoever's in seat `i` now, with what they've done since taking it.
    fn pilot(&self, i: usize) -> Pilot {
        let (k, d, h) = self.took_seat.get(i).copied().unwrap_or((0, 0, 0.0));
        let f = &self.fighters[i];
        let t = &self.world.tanks[i];
        let company = t.company;
        // Down and not coming back: the side's hulls are spent, or a
        // merc's company's are (then the seat goes to the realm).
        let out = !f.alive
            && (self.hulls_left(f.team) == Some(0)
                || self.is_closed(i)
                || self
                    .seat_pool(i)
                    .is_some_and(|k| self.company_hulls(f.team, k) == 0));
        Pilot {
            seat: i,
            team: f.team,
            company,
            kills: f.kills - k,
            deaths: f.deaths - d,
            held: self.held(i) - h,
            hull: t.hull_kind,
            turret: t.turret_kind,
            // An empty seat's pilot never got a tank.
            active: !out && !t.empty,
        }
    }

    /// Every pilot in the match, one per scoreboard row (#389): each seat's
    /// pilot now, and the mercs who've left theirs. In standing order, those
    /// still in the fight first: most time on the site (under Hold), then
    /// most kills, then fewest deaths.
    pub fn pilots(&self) -> Vec<Pilot> {
        let mut all: Vec<Pilot> = (0..self.fighters.len())
            .map(|i| self.pilot(i))
            .chain(self.retired.iter().copied())
            .collect();
        all.sort_by_key(|p| {
            (
                !p.active,
                std::cmp::Reverse(p.held as u32),
                std::cmp::Reverse(p.kills),
                p.deaths,
                p.seat,
            )
        });
        all
    }

    /// Put one of side `team`'s hulls in play, if it has one left (always,
    /// without an allocation).
    fn take_hull(&mut self, team: usize) -> bool {
        match &mut self.hulls {
            None => true,
            Some(h) if h[team] > 0 => {
                h[team] -= 1;
                true
            }
            Some(_) => false,
        }
    }

    /// Bring tank `i` back at its base in its next kit, whole and shielded,
    /// away from the tanks in `others` (side, position).
    fn revive(&mut self, i: usize, others: &[(usize, Vec2)]) {
        if let Some((hull, turret)) = self.fighters[i].next_kit.take() {
            self.world.set_hull(i, hull);
            self.world.tanks[i].turret_kind = turret;
        }
        if let Some(levels) = self.fighters[i].next_levels.take() {
            self.fighters[i].levels = levels;
        }
        self.fit_hull(i);
        let team = self.fighters[i].team;
        let first = if i == 0 { self.you_start.take() } else { None };
        let (at, yaw) =
            first.unwrap_or_else(|| spawn_point(&self.world, &mut self.rng, team, others));
        self.world.set_empty(i, false);
        self.world.teleport(i, at, yaw);
        self.world.tanks[i].dead = false;
        self.world.tanks[i].husk = None;
        if let Some(b) = &mut self.bots[i] {
            b.reset();
        }
        let f = &mut self.fighters[i];
        f.alive = true;
        f.husk = 0.0;
        f.respawn_in = 0.0;
        f.health = f.levels.max_health(self.world.tanks[i].hull_kind);
        f.shield = SPAWN_SHIELD;
        f.arrived = 0.0;
        f.hit_by = None;
        f.reload_in = 0.5;
        f.heat = 0.0;
        f.overheated = false;
        f.charge = 0.0;
        f.charging = false;
        if i == 0 {
            self.sounds.push(Sound::Link);
        }
    }

    /// The arrivals playing: tanks that spawned or respawned in the last
    /// `ARRIVAL_TIME`, each arriving its team's way.
    fn arrivals(&self) -> impl Iterator<Item = (usize, Arrival<'_>)> {
        self.fighters
            .iter()
            .enumerate()
            .filter(|(_, f)| f.alive && f.arrived < ARRIVAL_TIME)
            .map(|(i, f)| {
                let tank = &self.world.tanks[i];
                let arrival = Arrival {
                    faction: self.factions[f.team],
                    t: f.arrived,
                    tank,
                    ground: self.world.map.ground_height(tank.pos.x, tank.pos.z),
                    seed: (i as f32 * 0.618_034).fract(),
                };
                (i, arrival)
            })
    }

    /// Tank `i` interpolated, where it really is: what the camera follows
    /// (an arrival can draw the tank elsewhere for a moment).
    pub fn camera_tank(&self, i: usize, alpha: f32) -> Tank {
        self.world.tanks[i].interpolated(alpha)
    }

    /// Where a shot from `t` would land if it fired now and every tank kept
    /// its course (on a moving tank: that spot on it, where it is now, so the
    /// crosshair sits on the tank it'll strike), down the gun as the
    /// aim assist has laid it: the first thing along its line (a beam's, or
    /// a shell's arc as it drops), or the end of its reach. What the
    /// crosshair marks. `t` is the player's tank (it reaches as far as their
    /// upgrades).
    pub fn aim_landing(&self, t: &Tank) -> Vec3 {
        self.landing(0, t).0
    }

    /// Where a shot from tank `i`'s gun, laid as `t` (tank `i` itself, or a
    /// copy of it with the gun laid another way), would land if it fired
    /// now, as [`Match::aim_landing`] has it, and the tank it would strike
    /// there, if any.
    fn landing(&self, i: usize, t: &Tank) -> (Vec3, Option<usize>) {
        let from = self.clear_muzzle(t);
        let ray = |from: Vec3, dir: Vec3, len: f32| {
            self.world
                .physics
                .cast_ray(
                    &Ray::new(from, dir),
                    len,
                    true,
                    QueryFilter::default().exclude_rigid_body(t.body),
                )
                .map(|(c, toi)| (from + dir * toi, self.world.tank_of(c)))
        };
        let spec = match self.fighters[i].levels.gun(t.turret_kind).action {
            Action::Beam { range, .. } => {
                let dir = self.beam_assist(i, from, t.gun_dir(), range);
                return ray(from, dir, range).unwrap_or((from + dir * range, None));
            }
            Action::Shell(spec) => spec,
        };
        if spec.instant {
            let reach = spec.speed * spec.life;
            return ray(from, t.gun_dir(), reach).unwrap_or((from + t.gun_dir() * reach, None));
        }
        // The tanks it might strike, and their bounding spheres: only those
        // near the shot get the exact (and costly) checks.
        let tanks: Vec<(usize, [(Vec3, f32); 2])> = (0..self.world.tanks.len())
            .filter(|&j| j != i)
            .map(|j| (j, self.spheres(j)))
            .collect();
        // Who a toll strikes passing close by.
        let tolled = |j: usize| {
            spec.look == Look::Toll
                && self.fighters[j].alive
                && self.fighters[j].team != self.fighters[i].team
        };
        let scenery = |c: ColliderHandle, _: &Collider| self.world.tank_of(c).is_none();
        // Fly it as `fly_shells` would, a step at a time, the tanks moving on
        // as it goes: in tank `j`'s own frame the shot is at `pos` less how
        // far the tank has gone.
        let (mut pos, mut vel) = (from, t.gun_dir() * spec.speed + t.vel);
        for n in 0..(spec.life / DT).ceil() as usize {
            vel.y -= spec.gravity * GRAVITY * DT;
            let step = vel * DT;
            let len = step.length();
            if len < 1e-6 {
                continue;
            }
            let wall = self
                .world
                .physics
                .cast_ray(
                    &Ray::new(pos, step / len),
                    len,
                    true,
                    QueryFilter::default()
                        .exclude_rigid_body(t.body)
                        .predicate(&scenery),
                )
                .map(|(_, toi)| toi);
            let mut first = wall.map(|toi| (toi, pos + step / len * toi, None));
            for (j, spheres) in &tanks {
                let o = &self.world.tanks[*j];
                let at = pos - o.vel * (n as f32 * DT);
                let rel = step - o.vel * DT;
                let rel_len = rel.length();
                if rel_len < 1e-6
                    || spheres
                        .iter()
                        .all(|&(c, r)| c.distance(at) > r + rel_len + 0.1)
                {
                    continue;
                }
                let ray = Ray::new(at, rel / rel_len);
                for c in [o.collider, o.turret_hitbox] {
                    let Some(c) = self.world.physics.colliders.get(c) else {
                        continue;
                    };
                    if !c.is_enabled() {
                        continue;
                    }
                    let Some(toi) = c.shape().cast_ray(c.position(), &ray, rel_len, true) else {
                        continue;
                    };
                    let along = toi / rel_len * len;
                    if first.is_none_or(|f| along < f.0) {
                        first = Some((along, at + ray.dir * toi, Some(*j)));
                    }
                }
            }
            if let Some((_, at, tank)) = first {
                return (at, tank);
            }
            pos += step;
            // A toll strikes whatever enemy it passes close to.
            let gone = (n + 1) as f32 * DT;
            if let Some(at) = tanks.iter().filter(|(j, _)| tolled(*j)).find_map(|(j, b)| {
                let at = pos - self.world.tanks[*j].vel * gone;
                if b.iter().all(|b| b.0.distance(at) - b.1 > TOLL_RADIUS) {
                    return None;
                }
                self.within(at, *j, TOLL_RADIUS).map(|at| (at, Some(*j)))
            }) {
                return at;
            }
        }
        (pos, None)
    }

    /// Whether tank `i`'s shot, with its gun bent `pitch` and `side` in its
    /// mantlet, would land on a teammate first.
    fn lands_on_ally(&self, i: usize, pitch: f32, side: f32) -> bool {
        let mut t = self.world.tanks[i].clone();
        t.gun_pitch = pitch;
        t.gun_yaw = side;
        self.landing(i, &t)
            .1
            .is_some_and(|k| k != i && self.fighters[k].team == self.fighters[i].team)
    }

    /// The tanks to draw this frame: interpolated, with wrecks charred and
    /// arrivals still bringing tanks in.
    pub fn display_tanks(&self, alpha: f32) -> Vec<Tank> {
        let mut tanks: Vec<Tank> = self
            .world
            .tanks
            .iter()
            .zip(&self.fighters)
            .map(|(t, f)| {
                let mut t = t.interpolated(alpha);
                if !f.alive {
                    t.color *= 0.12;
                    t.since_fire = 10.0;
                } else if f.is_husk() {
                    // Cracked and dark, lit only by what leaks out of it.
                    t.color *= 0.3;
                }
                t
            })
            .collect();
        for (i, a) in self.arrivals() {
            a.pose(&mut tanks[i]);
        }
        tanks
    }

    /// Plasma's light: soft additive glow for shells in flight and the
    /// bursts they leave, drawn in the particle pass.
    pub fn glow_particles(&self, alpha: f32, out: &mut Vec<Particle>) {
        let glow = Particle::glow;
        for c in &self.world.map.cores {
            core_glow(c, self.world.time, out);
        }
        for b in &self.world.map.beams {
            beam_glow(b, self.world.time, out);
        }
        for (_, a) in self.arrivals() {
            a.glow(out);
        }
        for s in &self.shells {
            let p = s.prev.lerp(s.pos, alpha);
            let d = s.vel.normalize_or_zero();
            // Fades in over the first few hundredths so it leaves the muzzle
            // rather than appearing in front of it.
            let born = (s.age / 0.04).min(1.0);
            match s.spec.look {
                // An orb held in its own skin: a halo that shivers, a white
                // heart, a comet tail of shed plasma behind it, and two motes
                // circling. It shrinks a little at every skip.
                Look::Plasma { size } => {
                    let size = size * plasma_shrink(s);
                    let shiver = 1.0 + 0.12 * (s.age * 38.0 + s.seed * 6.0).sin();
                    out.push(glow(p, size * 2.2 * shiver, PLASMA, 1.6 * born, Vec3::ZERO));
                    out.push(glow(p, size * 0.9, PLASMA_HOT, 2.4 * born, Vec3::ZERO));
                    // The tail, stretched along the flight path.
                    out.push(glow(
                        p - d * size * 1.6,
                        size * 0.7,
                        PLASMA,
                        1.1 * born,
                        d * 2.5,
                    ));
                    for k in 1..5 {
                        let k = k as f32;
                        let flick = 0.8 + 0.2 * (s.age * 27.0 + k * 2.3 + s.seed * 9.0).sin();
                        out.push(glow(
                            p - d * size * 0.8 * k,
                            size * (1.1 - 0.18 * k),
                            PLASMA,
                            (1.2 - 0.25 * k) * flick * born,
                            Vec3::ZERO,
                        ));
                    }
                    let side = d.any_orthonormal_vector();
                    for k in 0..2 {
                        let a = s.age * 14.0 + s.seed * 6.0 + k as f32 * std::f32::consts::PI;
                        let off = Quat::from_axis_angle(d, a) * side * size * 0.9;
                        out.push(glow(
                            p + off,
                            size * 0.3,
                            PLASMA_HOT,
                            1.8 * born,
                            Vec3::ZERO,
                        ));
                    }
                }
                // A dart: a long rose streak around a hot head.
                Look::Bolt { size } => {
                    out.push(glow(
                        p - d * size * 1.6,
                        size * 0.38,
                        PLASMA,
                        2.4 * born,
                        d * 6.0,
                    ));
                    out.push(glow(
                        p - d * size * 0.5,
                        size * 0.16,
                        PLASMA_HOT,
                        2.6 * born,
                        d * 5.0,
                    ));
                    out.push(glow(p, size * 0.5, PLASMA, 1.6 * born, Vec3::ZERO));
                }
                // Crystal fire: a jet of white-blue light out of the nozzle
                // that blooms into licking blue flame, cools to violet and
                // goes out, with a glint of shard in some of it.
                Look::Flame => crystal_flame(s, p, d, born, out),
                // The toll: a great bloom of crystal light, trailing.
                Look::Toll => {
                    out.push(glow(p, TOLL_RADIUS * 2.6, CRYSTAL, 1.8 * born, Vec3::ZERO));
                    out.push(glow(
                        p,
                        TOLL_RADIUS * 1.1,
                        CRYSTAL_HOT,
                        2.2 * born,
                        Vec3::ZERO,
                    ));
                    for k in 1..4 {
                        let k = k as f32;
                        out.push(glow(
                            p - d * k * 1.6,
                            TOLL_RADIUS * (1.8 - 0.35 * k),
                            CRYSTAL,
                            (1.2 - 0.3 * k) * born,
                            Vec3::ZERO,
                        ));
                    }
                }
                _ => {}
            }
        }
        // Tanks on fire in a plasma river.
        for (t, f) in self.world.tanks.iter().zip(&self.fighters) {
            if let Some(y) = f.in_plasma {
                let at = t.interpolated(alpha).pos;
                let at = Vec3::new(at.x, fx::fire_base(at.y, y), at.z);
                fx::plasma_fire(at, t.rot, self.world.time + alpha * DT, out);
            }
        }
        // Shell strikes, exploding tanks and burning wrecks.
        for b in &self.blasts {
            match b.kind {
                BlastKind::Impact => fx::impact(b.pos, false, b.age, out),
                BlastKind::Hit => fx::impact(b.pos, true, b.age, out),
                BlastKind::Kill => fx::kill(b.pos, b.age, out),
                BlastKind::Splash(size) => fx::splash(b.pos, size, b.age, out),
                BlastKind::Smoke => fx::wreck_puff(b.pos, b.drift, b.age / b.life(), out),
                _ => {}
            }
        }
        // Where plasma bursts: the skin pops in a flash of light that swells
        // and fades, throwing droplets out in a ring that arc and wink out.
        for b in &self.blasts {
            let BlastKind::Plasma(size) = b.kind else {
                continue;
            };
            let f = b.age / b.life();
            let fade = (1.0 - f) * (1.0 - f);
            out.push(glow(
                b.pos,
                size * (1.6 + 2.4 * f),
                PLASMA,
                2.5 * fade,
                Vec3::ZERO,
            ));
            out.push(glow(
                b.pos,
                size * (0.8 + 0.6 * f),
                PLASMA_HOT,
                3.0 * fade,
                Vec3::ZERO,
            ));
            let seed = (b.pos.x * 12.9898 + b.pos.z * 78.233).sin() * 43758.5;
            let spin = seed.fract() * std::f32::consts::TAU;
            let n = 7;
            for k in 0..n {
                let a = spin + k as f32 / n as f32 * std::f32::consts::TAU;
                let dir = Vec3::new(a.cos(), 0.6 + 0.4 * (a * 3.0).sin(), a.sin()).normalize();
                let travel = size * 2.2 * (1.0 - (1.0 - f).powi(2));
                let at = b.pos + dir * travel - Vec3::Y * f * f * size * 1.5;
                out.push(glow(
                    at,
                    size * 0.18,
                    PLASMA_HOT,
                    2.5 * (1.0 - f),
                    dir * 2.0,
                ));
            }
        }
    }

    /// The light the effects throw on what's round them.
    pub fn effect_lights(&self, out: &mut Vec<PointLight>) {
        out.extend(self.blasts.iter().filter_map(|b| match b.kind {
            BlastKind::Splash(size) => fx::splash_light(b.pos, size, b.age),
            _ => None,
        }));
    }

    /// Shells, impacts, explosions and smoke as render instances.
    pub fn effect_instances(&self, alpha: f32, out: &mut Vec<(MeshId, Instance)>) {
        self.repairs.instances(self.world.time, out);
        for (_, a) in self.arrivals() {
            a.instances(out);
        }
        for c in &self.world.map.cores {
            core_instances(c, self.world.time, out);
        }
        for b in &self.world.map.beams {
            beam_instances(b, self.world.time, out);
        }
        if let Some(h) = &self.hold {
            let paint: Vec<Vec3> = self.factions.iter().map(|f| f.paint()).collect();
            h.instances(self.world.time, &paint, out);
        }
        if let Some(r) = &self.raid {
            let paint: Vec<Vec3> = self.factions.iter().map(|f| f.paint()).collect();
            let tanks = &self.world.tanks;
            r.instances(
                self.world.time,
                &paint,
                |i| tanks[i].interpolated(alpha),
                out,
            );
        }
        let tracer = Vec4::new(1.0, 0.72, 0.3, 3.0);
        for s in &self.shells {
            let p = s.prev.lerp(s.pos, alpha);
            let d = s.vel.normalize_or_zero();
            let q = Quat::from_rotation_arc(Vec3::Y, d);
            let streak = |w: f32, len: f32, color: Vec4| {
                (
                    MeshId::GEM,
                    Instance::new(
                        Mat4::from_scale_rotation_translation(
                            Vec3::new(w, len, w),
                            q,
                            p - d * len * 0.5,
                        ),
                        color,
                    ),
                )
            };
            let ball = |at: Vec3, size: f32, color: Vec4| {
                (
                    MeshId::SPHERE,
                    Instance::new(
                        Mat4::from_scale_rotation_translation(
                            Vec3::splat(size),
                            Quat::IDENTITY,
                            at,
                        ),
                        color,
                    ),
                )
            };
            match s.spec.look {
                // An instant shot's tracer covers a frame's flight in a long
                // streak, never trailing back past the muzzle; once it's
                // where the shot landed it lingers there, thinning out.
                Look::Tracer if s.spec.instant => {
                    let age = s.age - (1.0 - alpha) * DT;
                    let flown = age.clamp(0.0, s.spec.life) * s.spec.speed;
                    let fade = 1.0 - ((age - s.spec.life) / TRACER_FADE).clamp(0.0, 1.0);
                    out.push(streak(0.2 * fade, flown.min(TRACER_STREAK), tracer));
                }
                // A streak trailing back from the shell.
                Look::Tracer => out.push(streak(0.22, 3.2, tracer)),
                // Plasma is mostly light (see `glow_particles`); only its
                // white-hot heart is solid.
                Look::Plasma { size } => {
                    out.push(ball(
                        p,
                        size * plasma_shrink(s) * 0.26,
                        PLASMA_HOT.extend(6.0),
                    ));
                }
                Look::Bolt { size } => {
                    out.push(streak(0.06 * size, 1.4 * size, PLASMA_HOT.extend(6.0)));
                }
                // Crystal fire is all light: see `glow_particles`.
                Look::Flame => {}
                // A ring of crystal shards round the flight path, widening
                // from the bell's lip as it goes, turning, with a pale
                // ripple of the sound itself inside it.
                Look::Toll => {
                    let f = (s.age / s.spec.life).min(1.0);
                    let r = TOLL_RADIUS * (0.65 + 0.35 * f.sqrt());
                    let side = d.any_orthonormal_vector();
                    let n = 12;
                    for k in 0..n {
                        let a = k as f32 / n as f32 * std::f32::consts::TAU + s.age * 6.0;
                        let out_dir = Quat::from_axis_angle(d, a) * side;
                        let tangent = d.cross(out_dir);
                        out.push((
                            MeshId::GEM,
                            Instance::new(
                                Mat4::from_scale_rotation_translation(
                                    Vec3::new(0.12, 0.7, 0.12),
                                    Quat::from_rotation_arc(Vec3::Y, tangent),
                                    p + out_dir * r,
                                ),
                                CRYSTAL_HOT.extend(5.0),
                            ),
                        ));
                    }
                    for (back, w) in [(0.0, 0.5), (1.2, 0.35), (2.4, 0.2)] {
                        out.push(ball(
                            p - d * back,
                            r * w,
                            CRYSTAL.extend(1.5 * (1.0 - back / 3.0)),
                        ));
                    }
                }
            }
        }
        // Laser beams: a hot core inside a wider green glow, and a burn spot where it lands.
        for (f, t) in self.fighters.iter().zip(&self.world.tanks) {
            let Some(end) = f.beam else { continue };
            // From the muzzle as it's drawn this frame.
            let from = muzzle(&t.interpolated(alpha));
            let to = end - from;
            let len = to.length();
            if len < 0.1 {
                continue;
            }
            let q = Quat::from_rotation_arc(Vec3::Y, to / len);
            let flicker = 1.0 + 0.15 * (self.world.time * 70.0).sin();
            for (w, c) in [
                (0.32 * flicker, LASER.extend(2.2)),
                (0.1, Vec4::new(0.75, 1.0, 0.8, 4.5)),
            ] {
                out.push((
                    MeshId::CYLINDER,
                    Instance::new(
                        Mat4::from_scale_rotation_translation(
                            Vec3::new(w, len, w),
                            q,
                            from + to * 0.5,
                        ),
                        c,
                    ),
                ));
            }
            out.push((
                MeshId::SPHERE,
                Instance::new(
                    Mat4::from_scale_rotation_translation(
                        Vec3::splat(0.7 * flicker),
                        Quat::IDENTITY,
                        end,
                    ),
                    Vec4::new(0.4, 1.0, 0.5, 4.0),
                ),
            ));
        }
        for b in &self.blasts {
            let f = b.age / b.life();
            let (mesh, size, color) = match b.kind {
                // Fire, smoke and dust are particles (`glow_particles`);
                // only a tank's flung debris is solid.
                BlastKind::Impact | BlastKind::Hit | BlastKind::Smoke => continue,
                BlastKind::Kill => {
                    fx::kill_debris(b.pos, b.age, out);
                    continue;
                }
                BlastKind::Repair => (
                    MeshId::SPHERE,
                    1.0 + f * 4.0,
                    Vec4::new(0.35, 1.0, 0.5, 2.5 * (1.0 - f)),
                ),
                // Plasma bursts are all light (`glow_particles`).
                BlastKind::Plasma(_) | BlastKind::Splash(_) => continue,
                BlastKind::Shatter(size) => {
                    let (cool, hot) = (CRYSTAL, CRYSTAL_HOT);
                    // The skin bursts: a flash that swells and thins out, and
                    // droplets thrown out in a ring that arc and wink out.
                    let seed = (b.pos.x * 12.9898 + b.pos.z * 78.233).sin() * 43758.5;
                    let spin = seed.fract() * std::f32::consts::TAU;
                    let n = 7;
                    for k in 0..n {
                        let a = spin + k as f32 / n as f32 * std::f32::consts::TAU;
                        let out_dir = Vec3::new(a.cos(), 0.6 + 0.4 * (a * 3.0).sin(), a.sin());
                        let travel = size * 2.2 * (1.0 - (1.0 - f).powi(2));
                        let p = b.pos + out_dir * travel - Vec3::Y * f * f * size * 1.5;
                        let q = Quat::from_rotation_arc(Vec3::Y, out_dir.normalize());
                        out.push((
                            MeshId::GEM,
                            Instance::new(
                                Mat4::from_scale_rotation_translation(
                                    Vec3::new(0.12, 0.6, 0.12) * size * (1.0 - f),
                                    q,
                                    p,
                                ),
                                hot.extend(4.0),
                            ),
                        ));
                    }
                    out.push((
                        MeshId::SPHERE,
                        Instance::new(
                            Mat4::from_scale_rotation_translation(
                                Vec3::splat(size * 0.7 * (1.0 - f)),
                                Quat::IDENTITY,
                                b.pos,
                            ),
                            hot.extend(5.0),
                        ),
                    ));
                    (
                        MeshId::SPHERE,
                        size * (0.6 + f * 1.6) * (1.0 - f * f),
                        cool.extend(1.0 + 2.0 * (1.0 - f)),
                    )
                }
                BlastKind::Mote => {
                    let p = b.pos + b.drift * f;
                    let s = 0.18 * (1.0 - f);
                    out.push((
                        MeshId::GEM,
                        Instance::new(
                            Mat4::from_scale_rotation_translation(
                                Vec3::new(s, s * 2.5, s),
                                Quat::from_rotation_y(f * 6.0),
                                p,
                            ),
                            CRYSTAL_HOT.extend(4.0 * (1.0 - f)),
                        ),
                    ));
                    continue;
                }
            };
            out.push((
                mesh,
                Instance::new(
                    Mat4::from_scale_rotation_translation(Vec3::splat(size), Quat::IDENTITY, b.pos),
                    color,
                ),
            ));
        }
    }
}

/// An Ithessar core's light: a breathing ball of plasma with a white-hot
/// heart, and motes circling it on tilted orbits.
fn core_glow(c: &crate::map::Core, time: f32, out: &mut Vec<Particle>) {
    let breathe = 1.0 + 0.05 * (time * 1.7).sin() + 0.02 * (time * 5.3).sin();
    let r = c.radius;
    out.push(Particle::glow(
        c.at,
        1.9 * r * breathe,
        PLASMA,
        0.8,
        Vec3::ZERO,
    ));
    out.push(Particle::glow(
        c.at,
        0.9 * r * breathe,
        PLASMA_HOT,
        1.0,
        Vec3::ZERO,
    ));
    for k in 0..9 {
        let k = k as f32;
        let tilt = Quat::from_rotation_x(0.5 + k * 0.7) * Quat::from_rotation_z(k * 1.3);
        let a = time * (0.6 + 0.07 * k) + k * 2.4;
        let p = c.at + tilt * Vec3::new(a.cos(), 0.0, a.sin()) * r * (1.45 + 0.1 * (k % 3.0));
        out.push(Particle::glow(
            p,
            0.35 + 0.1 * (k % 2.0),
            PLASMA_HOT,
            1.3,
            Vec3::ZERO,
        ));
    }
}

/// An Ithessar core: a ball of plasma that breathes, motes circling it on
/// tilted orbits, and arcs jumping to it from the monoliths that hold it.
pub fn core_instances(c: &crate::map::Core, time: f32, out: &mut Vec<(MeshId, Instance)>) {
    let breathe = 1.0 + 0.05 * (time * 1.7).sin() + 0.02 * (time * 5.3).sin();
    let r = c.radius;
    let ball = |at: Vec3, d: f32, color: Vec4| {
        (
            MeshId::SPHERE,
            Instance::new(
                Mat4::from_scale_rotation_translation(Vec3::splat(d), Quat::IDENTITY, at),
                color,
            ),
        )
    };
    // The ball and its motes are light (`core_glow`); only the white heart is solid.
    out.push(ball(c.at, 0.45 * r * breathe, PLASMA_HOT.extend(6.0)));
    for (k, &tip) in c.prongs.iter().enumerate() {
        let beat = (time * 6.0 + k as f32 * 1.9).sin() + (time * 13.0 + k as f32).sin() * 0.5;
        if beat < 0.6 {
            continue;
        }
        let to = c.at - tip;
        let len = to.length() - r * 0.9;
        let dir = to / to.length();
        let q = Quat::from_rotation_arc(Vec3::Y, dir);
        // Two strokes, a little apart: a crooked arc.
        let bend = q * Vec3::X * 0.4 * (time * 31.0 + k as f32).sin();
        for (from, l, w) in [
            (tip, len * 0.55, 0.22),
            (tip + dir * len * 0.5 + bend, len * 0.5, 0.18),
        ] {
            out.push((
                MeshId::GEM,
                Instance::new(
                    Mat4::from_scale_rotation_translation(
                        Vec3::new(w, l, w),
                        q,
                        from + dir * l * 0.5,
                    ),
                    PLASMA_HOT.extend(4.0),
                ),
            ));
        }
    }
}

/// A borer's beam as light: a halo down its length that crawls toward the
/// rock, pulses running along it, a blaze where it strikes, and sparks
/// and molten drops thrown back off the face.
fn beam_glow(b: &crate::map::Beam, time: f32, out: &mut Vec<Particle>) {
    let d = b.to - b.from;
    let len = d.length();
    let dir = d / len;
    let r = b.radius;
    let n = (len / 0.7).ceil() as usize;
    for k in 0..=n {
        let t = k as f32 / n as f32;
        let p = b.from + d * t;
        let flicker = 1.0 + 0.15 * (time * 41.0 + k as f32 * 1.7).sin();
        out.push(Particle::glow(
            p,
            r * 3.2 * flicker,
            b.color,
            0.7,
            dir * 0.6,
        ));
        out.push(Particle::glow(p, r * 1.3, b.hot, 1.4, dir * 0.6));
    }
    // Pulses running down it into the rock.
    for k in 0..4 {
        let t = (time * 1.6 + k as f32 * 0.25).fract();
        out.push(Particle::glow(
            b.from + d * t,
            r * 4.5,
            b.hot,
            1.2,
            dir * 1.2,
        ));
    }
    // The emitter's mouth, and the blaze on the face.
    out.push(Particle::glow(b.from, r * 4.0, b.hot, 1.6, Vec3::ZERO));
    let blaze = 1.0 + 0.12 * (time * 23.0).sin() + 0.08 * (time * 57.0).sin();
    out.push(Particle::glow(b.to, 5.5 * blaze, b.color, 1.2, Vec3::ZERO));
    out.push(Particle::glow(b.to, 2.2 * blaze, b.hot, 2.2, Vec3::ZERO));
    // Sparks and drops, back off the face, falling.
    let side = dir.any_orthonormal_vector();
    let up = dir.cross(side);
    for k in 0..28 {
        let kf = k as f32;
        let age = (time * (0.9 + 0.013 * kf) + kf * 0.618).fract();
        let a = kf * 2.39996;
        let spread = 0.4 + 0.6 * ((kf * 0.37).sin() * 0.5 + 0.5);
        let v = -dir * (5.0 + 3.0 * spread) + (side * a.cos() + up * a.sin()) * 4.5 * spread;
        let fly = 0.9 * age;
        let p = b.to + v * fly - Vec3::Y * 4.9 * fly * fly;
        let vel = v - Vec3::Y * 9.8 * fly;
        out.push(Particle::glow(
            p,
            0.16 + 0.1 * (k % 3) as f32,
            b.hot,
            2.2 * (1.0 - age),
            vel * 0.03,
        ));
    }
}

/// A borer's beam, solid: its white-hot core, a sheath round it that
/// shivers, and the white blaze where it strikes the rock.
pub fn beam_instances(b: &crate::map::Beam, time: f32, out: &mut Vec<(MeshId, Instance)>) {
    let d = b.to - b.from;
    let len = d.length();
    let q = Quat::from_rotation_arc(Vec3::Y, d / len);
    let mid = (b.from + b.to) * 0.5;
    let rod = |w: f32, color: Vec4| {
        (
            MeshId::CYLINDER,
            Instance::new(
                Mat4::from_scale_rotation_translation(Vec3::new(w, len, w), q, mid),
                color,
            ),
        )
    };
    let shiver = 1.0 + 0.08 * (time * 37.0).sin() + 0.05 * (time * 91.0).sin();
    out.push(rod(b.radius * 0.7, b.hot.extend(8.0)));
    out.push(rod(b.radius * 1.5 * shiver, b.color.extend(3.0)));
    let blaze = 1.0 + 0.1 * (time * 23.0).sin();
    out.push((
        MeshId::SPHERE,
        Instance::new(
            Mat4::from_scale_rotation_translation(Vec3::splat(1.6 * blaze), Quat::IDENTITY, b.to),
            b.hot.extend(7.0),
        ),
    ));
}

fn fighter(team: usize, health: f32) -> Fighter {
    Fighter {
        team,
        health,
        // Not in the fight until fielded (`Match::start`).
        alive: false,
        respawn_in: 0.0,
        shield: 0.0,
        arrived: 0.0,
        reload_in: 0.5,
        kills: 0,
        deaths: 0,
        killed_by: None,
        since_hit: 10.0,
        hit_by: None,
        since_dealt: 10.0,
        next_kit: None,
        since_repair: 10.0,
        repaired: 0.0,
        heat: 0.0,
        overheated: false,
        charge: 0.0,
        charging: false,
        beam: None,
        burning: Burn::Air,
        in_plasma: None,
        sunk: false,
        burned: false,
        levels: Levels::default(),
        next_levels: None,
        damage_dealt: 0.0,
        husk: 0.0,
        scrap: Vec::new(),
    }
}

/// Where tank `t`'s shots leave the gun: the muzzle that's drawn.
pub(crate) fn muzzle(t: &Tank) -> Vec3 {
    t.muzzle()
}

fn flat(p: Vec3) -> Vec2 {
    Vec2::new(p.x, p.z)
}

/// A spawn spot for side `team`: at its base if the map has bases (else
/// anywhere open), well away from `others` (side, position), with enemies
/// counting as twice as close. Picked at random among the safest few, facing
/// the enemy base (or the map center).
fn spawn_point(world: &World, rng: &mut Rng, team: usize, others: &[(usize, Vec2)]) -> (Vec2, f32) {
    let map = &world.map;
    let spots = match &map.bases[team] {
        base if !base.is_empty() => base,
        _ => &map.open_spots,
    };
    let mut scored: Vec<(f32, Vec2)> = spots
        .iter()
        .map(|&s| {
            let room = others
                .iter()
                .map(|&(side, o)| o.distance(s) * if side == team { 1.0 } else { 0.5 })
                .fold(f32::INFINITY, f32::min);
            (room, s)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let pick = scored[rng.index(scored.len().min(4))].1;
    // Face the enemy base on a two-sided map; with more sides (or no
    // bases), the middle.
    let enemy_base = match map.bases.len() {
        2 => &map.bases[1 - team],
        _ => &Vec::new(),
    };
    let look = if enemy_base.is_empty() {
        map.center()
    } else {
        enemy_base.iter().sum::<Vec2>() / enemy_base.len() as f32
    };
    let to = look - pick;
    let yaw = if to.length_squared() > 1.0 {
        yaw_of(to)
    } else {
        rng.range(0.0, std::f32::consts::TAU)
    };
    (pick, yaw)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fighter already in the fight: for a tank a test sets down itself
    /// (`World::spawn_tank`) after the round's start, where it stands.
    fn standing(team: usize, health: f32) -> Fighter {
        Fighter {
            alive: true,
            ..fighter(team, health)
        }
    }
    use crate::sim::dir2;
    use rapier3d::prelude::{ColliderBuilder, Pose};
    use std::f32::consts::{FRAC_PI_2, PI};

    /// A real map with room for a full match.
    fn arena(bots: usize) -> Match {
        Match::new(Map::reservoir(0), 0, bots, 21)
    }

    /// A match on flat ground with a river over it, its surface 2 m up, and
    /// tank 1 (a `hull`) put down in it.
    fn in_the_river(hull: HullKind) -> Match {
        let mut map = Map::yard(200.0);
        map.rivers = std::sync::Arc::new(vec![crate::map::river::River {
            points: vec![Vec3::new(20.0, 2.0, 100.0), Vec3::new(180.0, 2.0, 100.0)],
            half: 12.0,
            bank: 0.0,
        }]);
        let mut m = Match::new(map, 0, 1, 3);
        m.start();
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        m.world.set_hull(1, hull);
        m.world.teleport(0, Vec2::new(100.0, 170.0), 0.0);
        m.world.teleport(1, Vec2::new(100.0, 100.0), 0.0);
        m
    }

    #[test]
    fn a_tracked_tank_burns_in_a_plasma_river() {
        let mut m = in_the_river(HullKind::Kataphrakt);
        let was = m.fighters[1].health;
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[1].alive, "it doesn't die at once");
        assert!(m.fighters[1].health < was * 0.8);
        // It's seen to burn, smoke and all, and nobody else is.
        assert!(m.fighters[1].in_plasma.is_some());
        assert!(m.fighters[0].in_plasma.is_none());
        assert!(m.blasts.iter().any(|b| b.kind == BlastKind::Smoke));
        let fire = |m: &Match| {
            let mut out = Vec::new();
            m.glow_particles(1.0, &mut out);
            out.iter()
                .filter(|p| p.glow > 0.0 && p.billow > 0.0)
                .count()
        };
        assert!(fire(&m) > 8, "{}", fire(&m));
        // Out of it, it stops.
        m.world.teleport(1, Vec2::new(100.0, 150.0), 0.0);
        m.step(Command::default(), false);
        assert!(m.fighters[1].in_plasma.is_none());
        m.world.teleport(1, Vec2::new(100.0, 100.0), 0.0);
        m.step(Command::default(), false);
        assert!(m.fighters[1].in_plasma.is_some());
        // Whoever knocked it in gets the kill.
        m.fighters[1].hit_by = Some(0);
        m.fighters[1].since_hit = 0.0;
        let kills = m.fighters[0].kills;
        for _ in 0..(3.0 / DT) as usize {
            m.step(Command::default(), false);
            if m.fighters[0].kills > kills {
                assert!(m.fighters[1].burned && m.fighters[1].in_plasma.is_none());
                return;
            }
        }
        panic!("never burned out");
    }

    /// The sizes of the splashes since last asked.
    fn splashed(m: &mut Match) -> Vec<f32> {
        let sounds = std::mem::take(&mut m.sounds);
        let sizes = sounds.iter().filter_map(|s| match s {
            Sound::Splash { size, .. } => Some(*size),
            _ => None,
        });
        sizes.collect()
    }

    fn drop_in(m: &mut Match, y: f32) {
        let b = &mut m.world.physics.bodies[m.world.tanks[1].body];
        b.set_translation(Vec3::new(100.0, y, 100.0), true);
        b.set_linvel(Vec3::ZERO, true);
    }

    fn run(m: &mut Match, secs: f32) {
        for _ in 0..(secs / DT) as usize {
            m.step(Command::default(), false);
        }
    }

    #[test]
    fn tanks_and_wrecks_splash_once_going_in() {
        let mut m = in_the_river(HullKind::Kataphrakt);
        drop_in(&mut m, 5.0);
        m.step(Command::default(), false);
        assert!(splashed(&mut m).is_empty(), "still in the air");
        run(&mut m, 2.0);
        let tank = splashed(&mut m);
        assert_eq!(tank.len(), 1, "{tank:?}");
        let mut lights = Vec::new();
        drop_in(&mut m, 5.0);
        m.fighters[1].health = 0.0;
        m.kill(0, 1);
        assert!(!m.fighters[1].alive);
        // Lit as it goes in.
        for _ in 0..(3.0 / DT) as usize {
            m.step(Command::default(), false);
            m.effect_lights(&mut lights);
        }
        assert_eq!(splashed(&mut m).len(), 1);
        assert!(!lights.is_empty());
    }

    #[test]
    fn a_hover_tank_on_a_river_splashes_only_as_a_wreck() {
        let mut m = in_the_river(HullKind::Sethuun);
        drop_in(&mut m, 3.5);
        for n in 0..240 {
            m.step(Command::default(), false);
            let y = m.world.tanks[1].pos.y;
            assert!(splashed(&mut m).is_empty(), "step {n}, at {y}");
        }
        m.fighters[1].health = 0.0;
        m.kill(0, 1);
        run(&mut m, 3.0);
        assert_eq!(splashed(&mut m).len(), 1);
    }

    #[test]
    fn shells_splash_where_they_go_in() {
        let into = |turret: TurretKind| {
            let mut m = in_the_river(HullKind::Kataphrakt);
            m.world.teleport(1, Vec2::new(30.0, 30.0), 0.0);
            m.world.tanks[0].turret_kind = turret;
            run(&mut m, 0.1);
            splashed(&mut m);
            let Action::Shell(spec) = gun(turret).action else {
                unreachable!()
            };
            let mut s = Shell {
                pos: Vec3::new(100.0, 6.0, 120.0),
                prev: Vec3::ZERO,
                vel: Vec3::ZERO,
                owner: 0,
                damage: gun(turret).damage,
                age: 0.0,
                spec,
                bounces: spec.bounces,
                seed: 0.0,
                passed: Vec::new(),
            };
            m.blasts.clear();
            m.travel(&mut s, Vec3::new(0.0, -10.0, -40.0));
            let hits = |b: &&Blast| b.kind == BlastKind::Impact;
            assert_eq!(m.blasts.iter().filter(hits).count(), 0, "{turret:?}");
            if let Some(b) = m.blasts.first() {
                assert!((b.pos.y - 2.0).abs() < 0.01, "{}", b.pos);
            }
            splashed(&mut m)
        };
        let [big, small] = [TurretKind::Kontos, TurretKind::Pelekys].map(into);
        assert_eq!((big.len(), small.len()), (1, 1));
        assert!(big[0] > small[0]);
        for t in [TurretKind::Ammeth, TurretKind::Ossrin, TurretKind::Knell] {
            assert_eq!(into(t).len(), 1, "{t:?}");
        }
        assert!(into(TurretKind::Hymn).is_empty());
        // Any tank's is bigger than any shell's.
        assert!(tank_splash(13_000.0, 0.0) > 1.6);
    }

    #[test]
    fn a_hover_tank_rides_on_a_plasma_river() {
        let mut m = in_the_river(HullKind::Sethuun);
        let b = &mut m.world.physics.bodies[m.world.tanks[1].body];
        b.set_translation(Vec3::new(100.0, 3.5, 100.0), true);
        let was = m.fighters[1].health;
        for _ in 0..(2.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.world.tanks[1].pos.y > 2.0, "{}", m.world.tanks[1].pos);
        assert_eq!(m.fighters[1].health, was);
    }

    /// A free-for-all: all four factions, in an imperial city.
    fn four_sides(bots: usize) -> Match {
        let map = Map::four_way_city(0);
        Match::new(map, 0, bots, 21)
    }

    #[test]
    fn four_sides_deal_even_teams_and_need_a_sole_leader() {
        let mut m = four_sides(15);
        m.start();
        for t in 0..4 {
            assert_eq!(m.fighters.iter().filter(|f| f.team == t).count(), 4);
        }
        assert_eq!(m.leader(), None);
        let by_team = |m: &Match, t: usize| {
            (0..m.fighters.len())
                .find(|&i| m.fighters[i].team == t)
                .unwrap()
        };
        let (a, b) = (by_team(&m, 2), by_team(&m, 3));
        m.fighters[a].kills = 3;
        assert_eq!(m.leader(), Some(2));
        m.fighters[b].kills = 3;
        assert_eq!(m.leader(), None, "a shared lead is no leader");
        // The player's side trails the tie: a loss, not a draw.
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Lost
        );
    }

    #[test]
    fn spawns_player_and_bots_apart() {
        let mut m = arena(11);
        m.start();
        assert_eq!(m.world.tanks.len(), 12);
        for i in 0..12 {
            for j in i + 1..12 {
                let d = m.world.tanks[i].pos.distance(m.world.tanks[j].pos);
                assert!(d > 8.0, "tanks {i} and {j} spawned {d:.1} m apart");
            }
        }
    }

    #[test]
    fn shell_hits_and_kills_a_tank_in_front() {
        let mut m = Match::new(Map::yard(200.0), 0, 0, 1);
        m.start();
        // A dummy straight ahead of the player.
        let t = &m.world.tanks[0];
        let ahead = Vec2::new(t.pos.x, t.pos.z) + dir2(t.yaw()) * 25.0;
        m.world.spawn_tank(
            Vec3::ONE,
            ahead,
            0.0,
            HullKind::Kataphrakt,
            TurretKind::Kontos,
        );
        m.fighters
            .push(standing(1, max_health(HullKind::Kataphrakt)));
        m.bots.push(None);
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        // Settle, then hold the trigger.
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        for _ in 0..(6.0 / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(
            m.fighters[1].deaths >= 1,
            "dummy has {} hp left",
            m.fighters[1].health
        );
        assert_eq!(m.fighters[0].kills, m.fighters[1].deaths);
        // Damage counted as dealt, capped at what the target had left.
        let dealt = m.fighters[0].damage_dealt;
        assert!(
            dealt > 0.0
                && dealt <= (m.fighters[1].deaths + 1) as f32 * max_health(HullKind::Kataphrakt)
        );
        assert!(m.feed.iter().any(|k| k.killer == 0 && k.victim == 1));
        // Paid per kill, on the spot.
        assert_eq!(m.renown, m.fighters[0].kills * KILL_RENOWN);
    }

    /// The player with `turret` and a dummy `dist` m straight ahead, shields
    /// down, settled. The dummy never fires (with no bot, it would pull the
    /// player's trigger).
    fn duel(turret: TurretKind, dist: f32) -> Match {
        let mut m = Match::new(Map::yard(200.0), 0, 0, 1);
        m.start();
        m.world.tanks[0].turret_kind = turret;
        let t = &m.world.tanks[0];
        let ahead = Vec2::new(t.pos.x, t.pos.z) + dir2(t.yaw()) * dist;
        m.world.spawn_tank(
            Vec3::ONE,
            ahead,
            0.0,
            HullKind::Kataphrakt,
            TurretKind::Kontos,
        );
        m.fighters
            .push(standing(1, max_health(HullKind::Kataphrakt)));
        m.bots.push(None);
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        m.fighters[1].reload_in = f32::INFINITY;
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        m
    }

    /// A kill of yours whose wreck teaches something pops up what it taught
    /// (#444), on top of what the round's earlier kills did; one that
    /// teaches nothing, or outside the war, pops nothing.
    #[test]
    fn kills_pop_up_the_scrap_they_teach() {
        use crate::economy::{Known, Levels, Part};
        let kontos = Part::Turret(TurretKind::Kontos);
        let hull = Part::Hull(HullKind::Kataphrakt);
        // Outside the war: nothing known to learn on.
        let mut m = duel(TurretKind::Kontos, 25.0);
        m.fighters[1].levels = Levels::all(20);
        assert_eq!(m.kill_nearest_enemy(), Some(1));
        assert!(m.scrap_pops.is_empty());
        // In it: the wreck's hull and turret, each by how far it's past yours.
        let mut m = duel(TurretKind::Kontos, 25.0);
        let mut known = Known::default();
        known.set(hull, 20.0);
        // The earlier wreck's share is in where it stands.
        let mut after = known;
        after.scrap(kontos, 20);
        let gained = after.scrap(kontos, 20);
        m.known = Some(known);
        m.fighters[1].levels = Levels::all(20);
        m.fighters[0].scrap.push((kontos, 20));
        m.kill_nearest_enemy();
        let pops: Vec<_> = m.scrap_pops.iter().map(|x| x.scrapped).collect();
        assert_eq!(pops.len(), 2);
        let pop = |part| *pops.iter().find(|s| s.part == part).unwrap();
        assert!((pop(kontos).gained - gained).abs() < 1e-3);
        assert!((pop(kontos).known - after.of(kontos)).abs() < 1e-3);
        // The hull's no better than what's known: it teaches a little.
        assert!(pop(hull).gained > 0.0 && pop(hull).gained < pop(kontos).gained);
        // They fade.
        for _ in 0..(SCRAP_POP_TIME / DT) as usize + 2 {
            m.step(Command::default(), false);
        }
        assert!(m.scrap_pops.is_empty());
    }

    /// Every tank's arrival is heard once, its team's way: all of them at the
    /// round start, and a tank again when it respawns.
    #[test]
    fn arrivals_sound_once_per_spawn() {
        let mut m = four_sides(7);
        m.start();
        let n = m.fighters.len();
        let mut heard = vec![0; n];
        let mut count = |m: &mut Match, heard: &mut Vec<usize>| {
            for s in m.sounds.drain(..) {
                if let Sound::Arrival { tank, faction, .. } = s {
                    assert_eq!(faction, m.factions[m.fighters[tank].team]);
                    heard[tank] += 1;
                }
            }
        };
        for _ in 0..30 {
            m.step(Command::default(), false);
            count(&mut m, &mut heard);
        }
        assert!(heard.iter().all(|&h| h == 1), "{heard:?}");
        for side in Faction::ALL {
            assert!(m.fighters.iter().any(|f| m.factions[f.team] == side));
        }
        m.kill(1, 0);
        for _ in 0..((RESPAWN_TIME + 0.2) / DT) as usize {
            m.step(Command::default(), false);
            count(&mut m, &mut heard);
        }
        assert_eq!(heard[0], 2, "{heard:?}");
    }

    /// Holding the trigger keeps a shell gun firing at its reload rate.
    #[test]
    fn held_trigger_keeps_firing() {
        for turret in [
            TurretKind::Kontos,
            TurretKind::Pelekys,
            TurretKind::Ammeth,
            TurretKind::Ossrin,
            TurretKind::Hymn,
        ] {
            let mut m = duel(turret, 200.0);
            let reload = gun(turret).reload.max(DT);
            let secs = 6.0;
            let mut shots = 0;
            for _ in 0..(secs / DT) as usize {
                m.step(Command::default(), true);
                shots += m
                    .sounds
                    .drain(..)
                    .filter(|s| matches!(s, Sound::Shot { tank: 0, .. }))
                    .count();
            }
            let most = (secs / reload) as usize + 1;
            assert!(
                shots >= 3 && shots <= most,
                "{turret:?}: {shots} shots in {secs}s (reload {reload})"
            );
        }
    }

    /// Every faction's turret can kill a tank in front of it at close range.
    #[test]
    fn every_turret_kills_at_close_range() {
        // The Knell's kill is two tolls, or the fall after one: its own
        // tests below.
        for &k in TurretKind::ALL.iter().filter(|&&k| k != TurretKind::Knell) {
            let mut m = duel(k, 11.0);
            for _ in 0..(8.0 / DT) as usize {
                m.step(Command::default(), true);
            }
            assert!(
                m.fighters[1].deaths >= 1,
                "{k:?}: dummy has {} hp left",
                m.fighters[1].health
            );
        }
    }

    /// Imperium guns land on the step they fire, however far the target
    /// is, and leave a tracer that stops where they landed.
    #[test]
    fn imperium_shots_land_the_moment_they_fire() {
        for turret in [TurretKind::Kontos, TurretKind::Pelekys] {
            let mut m = duel(turret, 90.0);
            let hp = m.fighters[1].health;
            m.step(Command::default(), true);
            assert!(
                m.fighters[1].health < hp,
                "{turret:?}: a target 90 m off wasn't hit on the shot's own step"
            );
            let mine: Vec<&Shell> = m.shells.iter().filter(|s| s.owner == 0).collect();
            assert_eq!(mine.len(), 1, "{turret:?}: the shot leaves a tracer");
            let s = mine[0];
            let reach = s.spec.speed * s.spec.life;
            assert!(
                (80.0..90.0).contains(&reach),
                "{turret:?}: tracer flies {reach:.1} m, not to the target"
            );
            // The tracer is only a picture: it's gone soon and hurts no one.
            let after = m.fighters[1].health;
            for _ in 0..(0.2 / DT) as usize {
                m.step(Command::default(), false);
            }
            assert!(m.shells.is_empty());
            assert_eq!(m.fighters[1].health, after);
        }
    }

    /// Every action has an equal and opposite reaction: whatever the gun kicks
    /// its own tank back with, the shot hands the tank it lands on (half as
    /// much again for Ithessar shots, on purpose). Up in the
    /// air, away from the ground's friction, the two cancel exactly.
    /// How much harder a gun's shot lands than it kicks back.
    fn hit_harder(k: TurretKind) -> f32 {
        if k.maker() == Faction::Ithessar {
            ITHESSAR_KNOCK
        } else {
            1.0
        }
    }

    #[test]
    fn a_hit_shoves_the_target_as_hard_as_the_gun_kicks_back() {
        for &k in &TurretKind::ALL {
            // The Knell hands its target more than it kicks back with (its
            // own test below), and has to ring up first.
            if !matches!(gun(k).action, Action::Shell(_)) || k == TurretKind::Knell {
                continue;
            }
            let mut m = duel(k, 10.0);
            for t in &m.world.tanks {
                let b = &mut m.world.physics.bodies[t.body];
                b.set_translation(b.translation() + Vec3::Y * 40.0, true);
                b.set_linvel(Vec3::ZERO, true);
                b.set_angvel(Vec3::ZERO, true);
            }
            let ahead = m.world.tanks[0].turret_dir();
            let flat = |m: &Match, i: usize| {
                let b = &m.world.physics.bodies[m.world.tanks[i].body];
                b.linvel() * Vec3::new(1.0, 0.0, 1.0) * b.mass()
            };
            m.step(Command::default(), true);
            for _ in 0..(0.6 / DT) as usize {
                m.step(Command::default(), false);
            }
            let (kick, shove) = (flat(&m, 0), flat(&m, 1));
            let shot = k.recoil();
            // Ithessar shots land harder than they kick, on purpose.
            let hard = hit_harder(k);
            assert!(
                kick.dot(ahead) < -0.95 * shot,
                "{k:?}: kicked back {:.0} N·s, wants {shot:.0}",
                -kick.dot(ahead)
            );
            assert!(
                shove.dot(ahead) > 0.9 * shot * hard,
                "{k:?}: the target took {:.0} N·s of {:.0}",
                shove.dot(ahead),
                shot * hard
            );
            assert!(
                (kick + shove / hard).length() < 0.1 * shot,
                "{k:?}: momentum not conserved: {kick} vs {shove}"
            );
        }
    }

    /// Shots tank 0 fired in the steps taken by `run`.
    fn shots_by_player(m: &mut Match) -> usize {
        m.sounds
            .drain(..)
            .filter(|s| matches!(s, Sound::Shot { tank: 0, .. }))
            .count()
    }

    /// Holding the trigger rings a Knell up; nothing leaves the bell until
    /// it's full, and then it tolls by itself, once, holding or not.
    #[test]
    fn a_knell_charges_then_tolls_by_itself() {
        let mut m = duel(TurretKind::Knell, 40.0);
        let secs = gun(TurretKind::Knell).charge;
        let mut shots = 0;
        let mut fired_at = None;
        for n in 0..(3.0 / DT) as usize {
            m.step(Command::default(), true);
            let s = shots_by_player(&mut m);
            if s > 0 && fired_at.is_none() {
                fired_at = Some(n as f32 * DT);
            }
            shots += s;
        }
        let at = fired_at.expect("the Knell never tolled");
        assert!(
            (at - secs).abs() < 0.05,
            "tolled after {at:.2} s, wants {secs} s"
        );
        assert_eq!(shots, 1, "one toll, then it reloads");
    }

    /// Letting go before it's full breaks the rite: nothing fires, the
    /// charge drains away, the bell exhales, and it's locked for a moment.
    #[test]
    fn letting_go_cancels_a_knell() {
        let mut m = duel(TurretKind::Knell, 40.0);
        for _ in 0..(1.2 / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(m.fighters[0].charge > 0.5 && m.fighters[0].charging);
        assert!(m.world.tanks[0].charge > 0.5, "the art sees the charge");
        m.sounds.clear();
        m.step(Command::default(), false);
        assert!(
            m.sounds
                .iter()
                .any(|s| matches!(s, Sound::ChargeCancel { tank: 0, .. })),
            "no exhale"
        );
        assert!(!m.fighters[0].charging);
        assert!(m.fighters[0].reload_in > 0.4, "locked after a cancel");
        let mut shots = shots_by_player(&mut m);
        for _ in 0..(CHARGE_DRAIN / DT) as usize + 2 {
            m.step(Command::default(), false);
            shots += shots_by_player(&mut m);
        }
        assert_eq!(m.fighters[0].charge, 0.0, "the charge drained");
        assert_eq!(shots, 0, "a cancelled Knell never fires");
        assert_eq!(m.fighters[1].health, max_health(HullKind::Kataphrakt));
    }

    /// The toll throws its own hull back hard, and its target harder, up as
    /// well as away; and it hurts.
    #[test]
    fn a_knell_throws_both_tanks() {
        let mut m = duel(TurretKind::Knell, 30.0);
        for t in &m.world.tanks {
            let b = &mut m.world.physics.bodies[t.body];
            b.set_translation(b.translation() + Vec3::Y * 40.0, true);
            b.set_linvel(Vec3::ZERO, true);
            b.set_angvel(Vec3::ZERO, true);
        }
        let ahead = m.world.tanks[0].turret_dir();
        let momentum = |m: &Match, i: usize| {
            let b = &m.world.physics.bodies[m.world.tanks[i].body];
            b.linvel() * b.mass()
        };
        let charge = gun(TurretKind::Knell).charge;
        let mut kick = Vec3::ZERO;
        for _ in 0..((charge + 2.0 * DT) / DT) as usize {
            m.step(Command::default(), true);
            kick = momentum(&m, 0);
        }
        // Pin the shooter's kick before the toll has flown to the target.
        let kicked = -(kick * Vec3::new(1.0, 0.0, 1.0)).dot(ahead);
        let recoil = TurretKind::Knell.recoil();
        assert!(
            kicked > 0.9 * recoil,
            "kicked back {kicked:.0} of {recoil:.0} N·s"
        );
        let v0 = momentum(&m, 1);
        for _ in 0..(0.5 / DT) as usize {
            m.step(Command::default(), false);
        }
        // Gravity pulls both down the same; take it out of the target's lift.
        let fall = m.world.physics.bodies[m.world.tanks[1].body].mass() * GRAVITY * 0.5;
        let shove = momentum(&m, 1) - v0;
        assert!(
            shove.dot(ahead) > 0.9 * KNELL_KNOCK,
            "the target took {:.0} of {KNELL_KNOCK:.0} N·s",
            shove.dot(ahead)
        );
        assert!(
            shove.y + fall > 0.3 * KNELL_LIFT * KNELL_KNOCK,
            "thrown up by {:.0} N·s",
            shove.y + fall
        );
        let left = m.fighters[1].health;
        let hurt = max_health(HullKind::Kataphrakt) - left;
        assert!(
            (hurt - gun(TurretKind::Knell).damage).abs() < 1.0,
            "took {hurt}"
        );
    }

    /// The toll is wide: a shot that would pass a tank by a hull's half-width
    /// still strikes it.
    #[test]
    fn a_toll_strikes_what_it_passes_close_to() {
        let mut m = duel(TurretKind::Knell, 30.0);
        // Turn the target's line a little off the gun: the muzzle's line
        // passes about 1 m beside the hull, clear of a plain shot.
        let rot = m.world.tanks[0].rot;
        let side = m.world.tanks[0].turret_dir().cross(Vec3::Y).normalize();
        let t = &m.world.tanks[1];
        let off = side * (t.chassis.track_x + t.chassis.track_width * 0.5 + 0.9);
        let b = &mut m.world.physics.bodies[t.body];
        let p = *b.position();
        b.set_position(Pose::from_parts(p.translation + off, rot), true);
        for _ in 0..(3.0 / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(
            m.fighters[1].health < max_health(HullKind::Kataphrakt),
            "the toll passed it by"
        );
    }

    /// On flat ground, a toll bowls a light tank over: struck high, it
    /// rolls, where a rail cannon only rocks it.
    #[test]
    fn a_toll_rolls_a_light_tank() {
        let mut m = duel(TurretKind::Knell, 25.0);
        // Broadside on.
        let t = &m.world.tanks[1];
        let rot = m.world.tanks[0].rot * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let b = &mut m.world.physics.bodies[t.body];
        let p = *b.position();
        b.set_position(Pose::from_parts(p.translation, rot), true);
        for _ in 0..30 {
            m.step(Command::default(), false);
        }
        let mut tilt = 0.0f32;
        for _ in 0..(4.0 / DT) as usize {
            m.step(Command::default(), true);
            tilt = tilt.max(m.world.tanks[1].up().angle_between(Vec3::Y));
        }
        assert!(tilt > 1.0, "it only tipped {tilt:.2} rad");
    }

    /// Fire from the settled duel `m` (one shot, or holding the trigger for
    /// `hold` s) and watch both tanks for two seconds: how far each tipped
    /// and turned (degrees, at the worst), and how far each moved along the
    /// line of fire (m).
    fn exchange(m: &mut Match, hold: f32) -> ([f32; 2], [f32; 2], [f32; 2]) {
        let ahead = m.world.tanks[0].turret_dir();
        let t0 = [m.world.tanks[0].clone(), m.world.tanks[1].clone()];
        m.step(Command::default(), true);
        let (mut tilt, mut turn) = ([0.0f32; 2], [0.0f32; 2]);
        for n in 0..(2.0 / DT) as usize {
            m.step(Command::default(), (n as f32) * DT < hold);
            for i in 0..2 {
                let t = &m.world.tanks[i];
                tilt[i] = tilt[i].max(t.up().angle_between(t0[i].up()).to_degrees());
                turn[i] = turn[i].max(wrap_angle(t.yaw() - t0[i].yaw()).abs().to_degrees());
            }
        }
        let moved = [0, 1].map(|i| (m.world.tanks[i].pos - t0[i].pos).dot(ahead));
        (tilt, turn, moved)
    }

    /// On the ground, a rail cannon hit is plain to see: the shooter rocks and
    /// slides back, and the target slides away.
    #[test]
    fn a_cannon_hit_visibly_knocks_both_tanks() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        let (tilt, _, moved) = exchange(&mut m, 0.0);
        assert!(moved[0] < -0.3, "shooter slid back only {:.2} m", -moved[0]);
        assert!(moved[1] > 0.3, "target slid away only {:.2} m", moved[1]);
        assert!(tilt[0] > 8.0 && tilt[1] > 8.0, "rocked {tilt:?} deg");
        assert!(m.world.tanks[1].up().y > 0.9, "the hit must not roll it");
    }

    /// Duel `k` at `dist` m with the target turned `turn` from facing the
    /// shooter, settled.
    fn turned_duel(k: TurretKind, dist: f32, turn: f32) -> Match {
        let mut m = duel(k, dist);
        let t = &m.world.tanks[1];
        let (at, yaw) = (Vec2::new(t.pos.x, t.pos.z), t.yaw() + PI + turn);
        m.world.teleport(1, at, yaw);
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        m
    }

    /// Equal and opposite, to the eye: for every gun that fires something, a
    /// hit rocks the tank it lands on about as hard as firing it rocks the
    /// shooter (same hull both ends, face to face so both rock back), and a
    /// hit in the flank rolls it a fair part of that. That's plain physics:
    /// aimed level, the shot lands high on the turret, near the height the
    /// gun kicked its own hull from. (Rolling is the lesser: the tracks grip
    /// a hull pushed sideways part way up it, but one pushed back at the
    /// ground, where they rock it most; see `ANTI_ROLL`.) The light streams
    /// are held a second, as they're fired.
    #[test]
    fn a_hit_rocks_the_target_about_as_hard_as_firing_rocks_the_shooter() {
        for &k in &TurretKind::ALL {
            // The Knell hands its target far more than it kicks back with,
            // on purpose (`a_knell_throws_both_tanks`).
            if k.recoil() == 0.0 || k == TurretKind::Knell {
                continue;
            }
            let stream = matches!(k, TurretKind::Ossrin | TurretKind::Hymn);
            let hold = if stream { 1.0 } else { 0.0 };
            let (tilt, _, _) = exchange(&mut turned_duel(k, 10.0, 0.0), hold);
            let hard = hit_harder(k);
            assert!(
                tilt[1] > 0.75 * hard * tilt[0] && tilt[1] < 1.25 * hard * tilt[0],
                "{k:?} head on: shooter rocked {:.2} deg, target {:.2}",
                tilt[0],
                tilt[1]
            );
            let (tilt, _, _) = exchange(&mut turned_duel(k, 10.0, FRAC_PI_2), hold);
            assert!(
                tilt[1] > 0.4 * tilt[0],
                "{k:?} in the flank: shooter rocked {:.2} deg, target {:.2}",
                tilt[0],
                tilt[1]
            );
        }
    }

    /// A hit off-centre spins the target round; the same shot taken dead
    /// centre leaves it pointing straight.
    #[test]
    fn an_off_centre_hit_spins_the_target() {
        let spin = |side: f32| {
            let mut m = duel(TurretKind::Kontos, 20.0);
            let t = &m.world.tanks[1];
            let at = Vec2::new(t.pos.x, t.pos.z) + dir2(t.yaw() - FRAC_PI_2) * side;
            m.world.teleport(1, at, t.yaw());
            for _ in 0..60 {
                m.step(Command::default(), false);
            }
            let hp = m.fighters[1].health;
            let (_, turn, _) = exchange(&mut m, 0.0);
            assert!(m.fighters[1].health < hp, "the shot at {side} m missed");
            turn[1]
        };
        let (centre, off) = (spin(0.0), spin(1.2));
        assert!(
            centre < 1.0,
            "a centred hit turned the target {centre:.1} deg"
        );
        assert!(
            off > 5.0,
            "an off-centre hit turned the target only {off:.1} deg"
        );
    }

    /// Swing the shooter's turret `off` radians from the target in the duel
    /// `m`, let the assist settle, then fire once: whether it hit, the gun's
    /// sideways nudge, and which way the target turned (radians, + = toward
    /// +yaw) two seconds later.
    fn shot_aside(m: &mut Match, off: f32) -> (bool, f32, f32) {
        m.world.tanks[0].turret_rel += off;
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        let nudge = m.world.tanks[0].gun_yaw;
        let (hp, yaw) = (m.fighters[1].health, m.world.tanks[1].yaw());
        m.step(Command::default(), true);
        for _ in 0..(2.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        let hit = m.fighters[1].health < hp;
        (hit, nudge, wrap_angle(m.world.tanks[1].yaw() - yaw))
    }

    /// The assist bends the gun no more than it has to. Laid on the tank
    /// already, the gun isn't swung toward its middle at all, so where you aim
    /// is where it lands: its left side spins it one way, its right the other.
    #[test]
    fn aimed_on_a_tank_the_assist_leaves_the_aim_alone() {
        let mut turns = [0.0; 2];
        for (n, off) in [0.03f32, -0.03].into_iter().enumerate() {
            let mut m = duel(TurretKind::Kontos, 20.0);
            let (hit, nudge, turn) = shot_aside(&mut m, off);
            assert!(hit, "aimed {off} rad aside, on the hull, it missed");
            assert!(nudge.abs() < 1e-3, "the gun was swung {nudge:.4} rad");
            turns[n] = turn;
        }
        assert!(
            turns[0] * turns[1] < 0.0 && turns[0].abs() > 0.05 && turns[1].abs() > 0.05,
            "hit on either side, the target turned {turns:?} rad"
        );
    }

    /// Aimed just past a tank's edge, the gun is nudged (by at most a degree)
    /// onto its nearest edge, and the shot lands; aimed further out it isn't
    /// pulled in, and the shot misses.
    #[test]
    fn a_near_miss_is_nudged_onto_the_edge_and_a_wide_one_misses() {
        // At 40 m the Kataphrakt's 1.45 m half-width spans 0.036 rad.
        let (hit, nudge, _) = shot_aside(&mut duel(TurretKind::Kontos, 40.0), 0.045);
        assert!(hit, "a near miss wasn't nudged on");
        assert!(
            nudge < 0.0 && nudge >= -ASSIST_NUDGE - 1e-4,
            "nudge {nudge:.4} rad"
        );
        let (hit, nudge, _) = shot_aside(&mut duel(TurretKind::Kontos, 40.0), 0.07);
        assert!(!hit, "a wide miss was pulled onto the tank");
        assert!(nudge.abs() <= ASSIST_NUDGE + 1e-4, "nudge {nudge:.4} rad");
    }

    /// The crosshair follows the assist: turned a little off a tank, every
    /// gun's mark moves onto it as the gun is bent on (not left down the
    /// turret's heading); turned well off, it stays off.
    #[test]
    fn the_crosshair_follows_the_assist() {
        for k in TurretKind::ALL {
            let range = gun(k).range();
            let dist = (range * 0.5).min(40.0);
            let near = |off: f32| {
                let mut m = duel(k, dist);
                m.world.tanks[0].turret_rel += off;
                for _ in 0..60 {
                    m.step(Command::default(), false);
                }
                let at = m.aim_landing(&m.world.tanks[0]);
                m.within(at, 1, 0.5).is_some()
            };
            assert!(near(0.0), "{k:?}: laid on, the crosshair isn't on the tank");
            assert!(
                near(0.05),
                "{k:?}: the crosshair didn't follow the assist on"
            );
            assert!(
                !near(0.3),
                "{k:?}: turned away, the crosshair is still on it"
            );
        }
    }

    /// Pulling away doesn't throw the gun off: laid on an enemy ahead, every
    /// gun's mark stays on it the whole way from a standstill to top speed,
    /// and a Kontos shot fired at the height of the squat lands (#212: the
    /// hull used to squat so far that the assist couldn't keep up).
    #[test]
    fn the_aim_holds_on_a_tank_while_pulling_away() {
        let go = Command {
            throttle: 1.0,
            ..Default::default()
        };
        let start = |k: TurretKind| {
            let mut m = duel(k, (gun(k).range() * 0.5).min(60.0));
            // Held there (with no brain of its own it takes the player's
            // commands, and would drive off too).
            m.world.physics.bodies[m.world.tanks[1].body].set_body_type(
                rapier3d::prelude::RigidBodyType::KinematicPositionBased,
                true,
            );
            m
        };
        for k in TurretKind::ALL {
            let mut m = start(k);
            for i in 0..(2.0 / DT) as usize {
                let gap = m.world.tanks[1].pos - m.world.tanks[0].pos;
                if Vec2::new(gap.x, gap.z).length() < 8.0 {
                    // Short-range guns: up close, it'd soon run into it.
                    break;
                }
                m.step(go, false);
                let at = m.aim_landing(&m.world.tanks[0]);
                assert!(
                    m.within(at, 1, 0.5).is_some(),
                    "{k:?}: {:.2} s into pulling away, the crosshair slid off the tank \
                     (hull pitched {:.1} deg)",
                    i as f32 * DT,
                    m.world.tanks[0].forward().y.asin().to_degrees()
                );
            }
        }
        let mut m = start(TurretKind::Kontos);
        m.fighters[0].reload_in = 0.0;
        let hp = m.fighters[1].health;
        let (mut last, mut fired) = (0.0f32, false);
        for _ in 0..(2.0 / DT) as usize {
            let now = m.world.tanks[0].forward().y;
            // At the top of the squat, as it starts to settle.
            let fire = !fired && now < last && now > 0.0;
            fired |= fire;
            last = now;
            m.step(go, fire);
        }
        assert!(fired, "never squatted");
        assert!(
            m.fighters[1].health < hp,
            "the shot fired pulling away missed"
        );
    }

    /// A flying shot is judged by the path it really takes: with either tank
    /// sliding across the line of fire, a turret that leads it lands the shot
    /// (so does one a nudge off its edge) with the crosshair on it. However
    /// they move, the gun never bends more than the nudge, led or not.
    #[test]
    fn the_assist_makes_up_for_motion() {
        let mut bad = Vec::new();
        for k in [TurretKind::Ammeth, TurretKind::Ossrin, TurretKind::Knell] {
            for dist in [8.0, 25.0] {
                for (own, theirs) in [
                    (16.5, 0.0),
                    (-16.5, 0.0),
                    (0.0, 12.0),
                    (10.0, -10.0),
                    (12.0, 12.0),
                ] {
                    for (led, past) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (1.0, -1.0)] {
                        let mut m = duel(k, dist);
                        let t = &m.world.tanks[0];
                        let across = t.turret_dir().cross(Vec3::Y).normalize();
                        let speeds = [own, theirs];
                        let mut hit = false;
                        let hp = m.fighters[1].health;
                        // Set the pair up as they'd be on the move, again and
                        // again until the gun has settled.
                        let start: Vec<_> = (0..2).map(|i| m.world.tanks[i].pos).collect();
                        let turret = m.world.tanks[0].turret_rel;
                        let slide = |m: &mut Match, i: usize, reset: bool| {
                            let b = m.world.tanks[i].body;
                            let b = &mut m.world.physics.bodies[b];
                            if reset {
                                let y = b.translation().y;
                                b.set_translation(start[i].with_y(y), true);
                            }
                            let v = b.linvel();
                            b.set_linvel((across * speeds[i]).with_y(v.y), true);
                        };
                        let aim = |m: &mut Match| {
                            let t = &m.world.tanks[0];
                            let to = m.world.tanks[1].pos + Vec3::Y - t.breech();
                            let want = yaw_of(Vec2::new(to.x, to.z))
                                + led * lead_angle(to, m.intercept(0, 1, to).0);
                            // `past`: just beyond its edge (it stands end on).

                            let edge = past * (1.45 / to.length() + 0.004);
                            let off = wrap_angle(want + edge - t.turret_yaw());
                            m.world.tanks[0].turret_rel += off;
                        };
                        m.world.tanks[0].turret_rel = turret;
                        for _ in 0..60 {
                            for i in 0..2 {
                                slide(&mut m, i, true);
                            }
                            aim(&mut m);
                            m.step(Command::default(), false);
                        }
                        let at = m.aim_landing(&m.world.tanks[0]);
                        let bend = m.world.tanks[0].gun_yaw.abs();
                        if bend > ASSIST_NUDGE + 1e-4 {
                            bad.push(format!("{k:?} at {dist} m, led {led}: bent {bend} rad"));
                        }
                        let marked = m.within(at, 1, 0.5).is_some();
                        let mut fired = false;
                        for _ in 0..(2.6 / DT) as usize {
                            slide(&mut m, 1, false);
                            if !fired {
                                // A Knell takes its time: held there till it goes.
                                for i in 0..2 {
                                    slide(&mut m, i, true);
                                }
                                aim(&mut m);
                            }
                            m.step(Command::default(), !fired);
                            fired |= !m.shells.is_empty();
                            hit |= m.fighters[1].health < hp;
                        }
                        // A dart's spread can carry it off the very edge.
                        // And up close a nudge is next to nothing.
                        let sure =
                            led == 1.0 && (past == 0.0 || (k != TurretKind::Ossrin && dist > 20.0));
                        // (At the very edge an orb grazes on beside its mark.)
                        if sure && ((past == 0.0 && !marked) || !hit) {
                            bad.push(format!(
                                "{k:?} at {dist} m, own {own}, theirs {theirs}, past {past}: \
                                 crosshair on {marked}, hit {hit}"
                            ));
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "missed:\n{}", bad.join("\n"));
    }

    /// Adds a teammate of the player's to the duel `m`, `ahead` m down the
    /// player's heading and `aside` m to its side, facing the same way.
    fn add_friend(m: &mut Match, ahead: f32, aside: f32) -> usize {
        let t = &m.world.tanks[0];
        let yaw = t.yaw();
        let at = Vec2::new(t.pos.x, t.pos.z) + dir2(yaw) * ahead + dir2(yaw - FRAC_PI_2) * aside;
        m.world
            .spawn_tank(Vec3::ONE, at, 0.0, HullKind::Kataphrakt, TurretKind::Kontos);
        let k = m.world.tanks.len() - 1;
        m.world.teleport(k, at, yaw);
        m.fighters
            .push(standing(0, max_health(HullKind::Kataphrakt)));
        m.bots.push(None);
        m.fighters[k].shield = 0.0;
        m.fighters[k].reload_in = f32::INFINITY;
        k
    }

    /// A toll passing close by a teammate isn't drawn onto them: it flies on
    /// to the enemy behind, and the crosshair marks the enemy, not the friend.
    #[test]
    fn a_toll_passes_a_friend_by() {
        let mut m = duel(TurretKind::Knell, 30.0);
        let friend = add_friend(&mut m, 14.0, 2.3);
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        let at = m.aim_landing(&m.world.tanks[0]);
        assert!(
            m.within(at, friend, 0.5).is_none(),
            "the crosshair sits on the friend"
        );
        assert!(
            m.within(at, 1, 0.5).is_some(),
            "the crosshair isn't on the enemy"
        );
        let hp = (m.fighters[1].health, m.fighters[friend].health);
        // Held until it tolls, then let it fly.
        let secs = gun(TurretKind::Knell).charge;
        let mut tolled = false;
        for _ in 0..((secs + 2.0) / DT) as usize {
            m.step(Command::default(), !tolled);
            tolled |= shots_by_player(&mut m) > 0;
        }
        assert!(tolled, "the Knell never tolled");
        assert!(
            m.fighters[1].health < hp.0,
            "the toll never reached the enemy"
        );
        assert_eq!(m.fighters[friend].health, hp.1);
    }

    /// The assist never lays a gun on an enemy through a teammate: with a
    /// friend standing between, turned a little off the enemy behind them,
    /// no gun is bent onto it and no crosshair lands on it.
    #[test]
    fn the_assist_never_aims_through_a_friend() {
        for k in TurretKind::ALL {
            let dist = (gun(k).range() * 0.5).min(40.0);
            let mut m = duel(k, dist);
            add_friend(&mut m, dist * 0.5, 0.0);
            m.world.tanks[0].turret_rel += 0.05;
            for _ in 0..60 {
                m.step(Command::default(), false);
            }
            let nudge = m.world.tanks[0].gun_yaw;
            assert!(
                nudge.abs() < 1e-3,
                "{k:?}: the gun was bent {nudge:.4} rad onto the enemy behind a friend"
            );
            // A toll flies on past the friend and strikes the enemy as it
            // goes by (`a_toll_passes_a_friend_by`): its mark is right there.
            if k == TurretKind::Knell {
                continue;
            }
            let at = m.aim_landing(&m.world.tanks[0]);
            assert!(
                m.within(at, 1, 0.5).is_none(),
                "{k:?}: the crosshair sits on the enemy through a friend"
            );
        }
    }

    /// The assist never lays a gun so its shot lands on a friend (#185),
    /// on any turret: not by bending only part way toward an enemy off to
    /// the side (the nudge is small) with a friend on that line, not by a
    /// shot grazing past the enemy into a friend beside or beyond it, and
    /// not as the gun eases from one lay to the next. Checked every few
    /// frames over a spread of friends around the enemy, against what the
    /// gun would hit laid straight down the turret (which may well be the
    /// friend: then the turret itself points at them).
    #[test]
    fn the_assist_never_lays_a_shot_on_a_friend() {
        let mut bad = Vec::new();
        for k in TurretKind::ALL {
            let dist = (gun(k).range() * 0.5).min(40.0);
            for off in [0.04f32, 0.08, -0.05] {
                for ahead in [0.6f32, 0.8, 0.9, 1.0, 1.1] {
                    for aside in -4..=4 {
                        let mut m = duel(k, dist);
                        let friend = add_friend(&mut m, dist * ahead, aside as f32);
                        m.world.tanks[0].turret_rel += off;
                        for step in 0..45 {
                            m.step(Command::default(), false);
                            if step % 5 != 4 {
                                continue;
                            }
                            let laid = m.world.tanks[0].clone();
                            if m.landing(0, &laid).1 != Some(friend) {
                                continue;
                            }
                            let mut straight = laid.clone();
                            straight.gun_pitch = 0.0;
                            straight.gun_yaw = 0.0;
                            if m.landing(0, &straight).1 != Some(friend) {
                                bad.push(format!(
                                    "{k:?} turned {off} off, friend {ahead}x ahead {aside} m aside, frame {step}"
                                ));
                                break;
                            }
                        }
                    }
                }
            }
        }
        assert!(
            bad.is_empty(),
            "the assist laid the shot on a friend:\n{}",
            bad.join("\n")
        );
    }

    /// Up and down it still lays the gun on: a tank on a rise above the
    /// shooter is hit, high on its hull or turret.
    #[test]
    fn the_assist_still_elevates_onto_a_tank_uphill() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        let t = &m.world.tanks[1];
        // Held up 3 m, in place (kinematic: not scenery, which would hide it).
        let b = &mut m.world.physics.bodies[t.body];
        let p = b.translation() + Vec3::Y * 3.0;
        b.set_translation(p, true);
        b.set_body_type(
            rapier3d::prelude::RigidBodyType::KinematicPositionBased,
            true,
        );
        let hp = m.fighters[1].health;
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        assert!(
            m.world.tanks[0].gun_pitch > 0.05,
            "pitch {}",
            m.world.tanks[0].gun_pitch
        );
        m.step(Command::default(), true);
        for _ in 0..10 {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[1].health < hp, "the shot uphill missed");
    }

    /// A broadside from the heaviest gun rocks the lightest tracked hull hard,
    /// but never rolls it.
    #[test]
    fn a_broadside_rocks_but_never_rolls() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        m.world.set_hull(1, HullKind::Vigil);
        // Turn the target side-on.
        let t = &m.world.tanks[1];
        let at = Vec2::new(t.pos.x, t.pos.z);
        m.world
            .teleport(1, at, t.yaw() + std::f32::consts::FRAC_PI_2);
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        let mut worst = 1.0f32;
        for _ in 0..4 {
            m.step(Command::default(), true);
            for _ in 0..(1.5 / DT) as usize {
                m.step(Command::default(), false);
                worst = worst.min(m.world.tanks[1].up().y);
            }
        }
        assert!(worst > 0.5, "the target tipped to up.y = {worst:.2}");
    }

    /// Nothing to lead with an Imperium gun; everyone else's shells still fly.
    #[test]
    fn only_imperium_guns_are_instant() {
        for &k in &TurretKind::ALL {
            let g = gun(k);
            let instant = matches!(k, TurretKind::Kontos | TurretKind::Pelekys);
            match g.action {
                Action::Shell(_) => {
                    assert_eq!(g.speed().is_infinite(), instant, "{k:?}");
                    if instant {
                        assert_eq!(g.gravity(), 0.0);
                        assert!(g.range() >= 480.0, "{k:?} can't reach across a map");
                    }
                }
                Action::Beam { .. } => assert!(!instant),
            }
        }
    }

    #[test]
    fn flame_falls_short_at_range() {
        let mut m = duel(TurretKind::Hymn, 40.0);
        for _ in 0..(3.0 / DT) as usize {
            m.step(Command::default(), true);
        }
        assert_eq!(m.fighters[1].health, max_health(HullKind::Kataphrakt));
        assert!(!m.shells.is_empty(), "the flamer should be pouring fire");
    }

    /// The flamer pours at a tank 11 m off with something 5 m off in the
    /// way: another tank of team `front` (None: nothing), or a wall. How
    /// much the tank at the back has lost after a second of fire.
    fn flame_through(front: Option<usize>, wall: bool) -> f32 {
        let probe = Match::new(Map::yard(200.0), 0, 0, 1);
        let (pos, yaw) = (probe.world.tanks[0].pos, probe.world.tanks[0].yaw());
        let at = |d: f32| Vec2::new(pos.x, pos.z) + dir2(yaw) * d;
        let mut map = Map::yard(200.0);
        if wall {
            let c = at(5.5);
            map.solids.push(crate::map::Solid {
                min: Vec3::new(c.x - 3.0, 0.0, c.y - 3.0),
                max: Vec3::new(c.x + 3.0, 6.0, c.y + 3.0),
            });
        }
        let mut m = Match::new(map, 0, 0, 1);
        m.start();
        assert_eq!(m.world.tanks[0].pos, pos);
        m.world.tanks[0].turret_kind = TurretKind::Hymn;
        let spawn = |m: &mut Match, d: f32, team: usize| {
            m.world.spawn_tank(
                Vec3::ONE,
                at(d),
                0.0,
                HullKind::Kataphrakt,
                TurretKind::Kontos,
            );
            m.fighters
                .push(standing(team, max_health(HullKind::Kataphrakt)));
            m.bots.push(None);
        };
        if let Some(team) = front {
            spawn(&mut m, 5.0, team);
        }
        spawn(&mut m, 11.0, 1);
        let back = m.fighters.len() - 1;
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), true);
        }
        max_health(HullKind::Kataphrakt) - m.fighters[back].health
    }

    /// How much an enemy `ahead` m in front of the flamer and `side` m off
    /// its line loses to a second of fire, with (if `wall`) a thin wall
    /// standing across the line from `wall` m out.
    fn flame_burn(ahead: f32, side: f32, wall: Option<f32>) -> f32 {
        let probe = Match::new(Map::yard(200.0), 0, 0, 1);
        let t = &probe.world.tanks[0];
        let (pos, yaw, fwd) = (Vec2::new(t.pos.x, t.pos.z), t.yaw(), dir2(t.yaw()));
        let at = |d: f32, x: f32| pos + fwd * d + Vec2::new(-fwd.y, fwd.x) * x;
        let mut map = Map::yard(200.0);
        if let Some(w) = wall {
            // 0.4 m thick and 8 m wide, facing the flamer (which faces down an axis).
            let (a, b) = (at(w, -4.0), at(w + 0.4, 4.0));
            map.solids.push(crate::map::Solid {
                min: Vec3::new(a.x.min(b.x), 0.0, a.y.min(b.y)),
                max: Vec3::new(a.x.max(b.x), 6.0, a.y.max(b.y)),
            });
        }
        let mut m = Match::new(map, 0, 0, 1);
        m.start();
        m.world.tanks[0].turret_kind = TurretKind::Hymn;
        m.world.spawn_tank(
            Vec3::ONE,
            at(ahead, side),
            yaw,
            HullKind::Kataphrakt,
            TurretKind::Kontos,
        );
        m.fighters
            .push(standing(1, max_health(HullKind::Kataphrakt)));
        m.bots.push(None);
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), true);
        }
        max_health(HullKind::Kataphrakt) - m.fighters[1].health
    }

    /// The flame burns what it visibly engulfs, not just what its puffs'
    /// centres pass through, and still nothing clearly outside it.
    #[test]
    fn flame_burns_what_it_engulfs() {
        let dead_on = flame_burn(8.0, 0.0, None);
        assert!(dead_on > 40.0, "dead on at 8 m: {dead_on}");
        // Hull side about 1 m off the barrel line, well inside the fire.
        let edge = flame_burn(8.0, 2.5, None);
        assert!(edge > 10.0, "engulfed at its edge: {edge}");
        // Further out, where the fire has swelled: hull side 1.5 m off.
        let far = flame_burn(11.0, 3.0, None);
        assert!(far > 3.0, "engulfed at 11 m: {far}");
        // Hull side 3.5 m off: nowhere near the fire.
        assert_eq!(flame_burn(8.0, 5.0, None), 0.0);
    }

    /// The fire a puff shows doesn't reach round a thin wall onto a tank
    /// pressed right up behind it.
    #[test]
    fn flame_fire_stops_at_thin_walls() {
        // The hull's nose is 0.3 m behind the wall's back face.
        let open = flame_burn(9.7, 0.0, None);
        assert!(open > 20.0, "nothing in the way: {open}");
        assert_eq!(flame_burn(9.7, 0.0, Some(7.0)), 0.0);
    }

    #[test]
    fn flame_pours_through_tanks_but_not_walls() {
        let open = flame_through(None, false);
        assert!(open > 5.0, "the flamer should reach 11 m: {open}");
        // An enemy in front burns too, and doesn't shield the one behind.
        let past_enemy = flame_through(Some(1), false);
        assert!(
            past_enemy > open * 0.5,
            "open {open}, past an enemy {past_enemy}"
        );
        // Nor does an ally.
        let past_ally = flame_through(Some(0), false);
        assert!(
            past_ally > open * 0.5,
            "open {open}, past an ally {past_ally}"
        );
        // A wall does.
        assert_eq!(flame_through(None, true), 0.0);
    }

    /// Damage per second of beam contact at distance `dist`.
    fn beam_dps_at(dist: f32) -> f32 {
        let mut m = duel(TurretKind::Lumen, dist);
        let hp = m.fighters[1].health;
        for _ in 0..30 {
            m.step(Command::default(), true);
        }
        (hp - m.fighters[1].health) / (30.0 * DT)
    }

    #[test]
    fn beam_hurts_less_far_away_but_still_hurts() {
        // The duel yard only reaches 95 m out; past that, check the curve.
        let near = beam_dps_at(30.0);
        let far = beam_dps_at(95.0);
        assert!(near > 0.0, "near {near}");
        let want = near * beam_falloff(95.0, 160.0);
        assert!((far - want).abs() < near * 0.05, "near {near}, far {far}");
        assert!(far < near * 0.95, "near {near}, far {far}");
        assert_eq!(beam_falloff(50.0, 160.0), 1.0);
        assert!((beam_falloff(160.0, 160.0) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn beam_bends_onto_a_target_just_off_its_line() {
        let mut m = duel(TurretKind::Lumen, 80.0);
        // Swing the turret a little off the target: a narrow miss.
        m.world.tanks[0].turret_rel += 0.02;
        let hp = m.fighters[1].health;
        for _ in 0..10 {
            m.step(Command::default(), true);
        }
        assert!(m.fighters[1].health < hp);
        // Well off the line it misses.
        let mut m = duel(TurretKind::Lumen, 80.0);
        m.world.tanks[0].turret_rel += 0.2;
        let hp = m.fighters[1].health;
        for _ in 0..10 {
            m.step(Command::default(), true);
        }
        assert_eq!(m.fighters[1].health, hp);
    }

    /// The beam starts at the muzzle and runs down the barrel, on every hull,
    /// with the turret traversed and the gun elevated. (Aimed away from the
    /// enemy, so the beam doesn't bend onto it.)
    #[test]
    fn beam_leaves_the_muzzle_along_the_barrel() {
        for hull in [
            HullKind::Kataphrakt,
            HullKind::Kastron,
            HullKind::Sethuun,
            HullKind::Vigil,
            HullKind::Gravis,
        ] {
            let mut m = duel(TurretKind::Lumen, 80.0);
            m.world.set_hull(0, hull);
            m.world.tanks[0].lean = 0.1;
            for (turn, pitch) in [(0.4, 0.0), (0.9, 0.12), (-2.0, -0.08)] {
                let t = &mut m.world.tanks[0];
                t.turret_rel = turn;
                t.gun_pitch = pitch;
                m.beam(0, 160.0);
                let t = &m.world.tanks[0];
                let (from, dir) = (t.muzzle(), t.gun_dir());
                let end = m.fighters[0].beam.expect("beaming");
                let off = (end - from).normalize().angle_between(dir);
                assert!(off < 1e-3, "{hull:?} {turn}: beam {off} rad off the barrel");
                // The muzzle is at the end of the gun, ahead of the trunnion.
                let reach = from.distance(t.breech());
                assert!((reach - TurretKind::Lumen.reach()).abs() < 1e-3);
                assert!((from - t.breech()).normalize().angle_between(dir) < 1e-3);
            }
        }
    }

    #[test]
    fn a_gun_against_a_wall_cant_shoot_through_it() {
        let mut m = duel(TurretKind::Lumen, 80.0);
        let t = &m.world.tanks[0];
        // Something between the trunnion and the muzzle.
        let mid = (t.breech() + t.muzzle()) * 0.5;
        m.world
            .physics
            .insert_collider(ColliderBuilder::ball(0.5).translation(mid), None);
        let hp = m.fighters[1].health;
        for _ in 0..30 {
            m.step(Command::default(), true);
        }
        assert_eq!(m.fighters[1].health, hp, "the beam went through the wall");
    }

    #[test]
    fn heavier_hulls_hold_the_beam_longer() {
        let t = 1.6;
        assert!(heat_capacity(HullKind::Gravis, t) > heat_capacity(HullKind::Kastron, t));
        assert!(heat_capacity(HullKind::Kastron, t) > heat_capacity(HullKind::Kataphrakt, t));
        assert!(heat_capacity(HullKind::Kataphrakt, t) > heat_capacity(HullKind::Sethuun, t));
    }

    #[test]
    fn beam_overheats_and_locks_until_cool() {
        let mut m = duel(TurretKind::Lumen, 60.0);
        let Action::Beam { thermal_mass, .. } = gun(TurretKind::Lumen).action else {
            panic!("Lumen is a beam");
        };
        let heat_time = heat_capacity(m.world.tanks[0].hull_kind, thermal_mass);
        let cool_time = heat_time / COOL_RATE;
        for _ in 0..((heat_time + 0.1) / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(m.fighters[0].overheated);
        m.sounds.clear();
        // Still holding the trigger: nothing comes out while it cools.
        m.step(Command::default(), true);
        assert!(m.fighters[0].beam.is_none());
        let hp = m.fighters[1].health;
        for _ in 0..((cool_time - 0.2) / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(m.fighters[0].overheated);
        assert_eq!(m.fighters[1].health, hp);
        for _ in 0..(0.4 / DT) as usize {
            m.step(Command::default(), true);
        }
        assert!(!m.fighters[0].overheated);
        assert!(m.fighters[0].beam.is_some());
        // Cooled right down: you hear it's ready, once.
        let ready = m
            .sounds
            .iter()
            .filter(|s| matches!(s, Sound::BeamReady { tank: 0, .. }))
            .count();
        assert_eq!(ready, 1);
    }

    #[test]
    fn plasma_orbs_bounce_off_the_ground() {
        let mut m = Match::new(Map::yard(200.0), 0, 0, 1);
        m.start();
        let Action::Shell(spec) = gun(TurretKind::Ammeth).action else {
            panic!("Ammeth fires shells");
        };
        let t = &m.world.tanks[0];
        let from = t.pos + Vec3::new(8.0, 3.0, 8.0);
        m.shells.push(Shell {
            pos: from,
            prev: from,
            vel: Vec3::new(0.0, -spec.speed, 0.0),
            owner: 0,
            damage: 1.0,
            age: 0.0,
            spec,
            bounces: spec.bounces,
            seed: 0.0,
            passed: Vec::new(),
        });
        for _ in 0..(0.2 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert_eq!(
            m.shells.len(),
            1,
            "the orb should survive hitting the ground"
        );
        assert!(m.shells[0].vel.y > 0.0, "and come back up");
        assert_eq!(m.shells[0].bounces, spec.bounces - 1);
        // Darts just stop.
        let Action::Shell(dart) = gun(TurretKind::Ossrin).action else {
            panic!();
        };
        m.shells = vec![Shell {
            pos: from,
            prev: from,
            vel: Vec3::new(0.0, -dart.speed, 0.0),
            owner: 0,
            damage: 1.0,
            age: 0.0,
            spec: dart,
            bounces: 0,
            seed: 0.0,
            passed: Vec::new(),
        }];
        for _ in 0..(0.2 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.shells.is_empty());
    }

    #[test]
    fn bots_killing_bots_pays_the_player_nothing() {
        let mut m = arena(2);
        m.start();
        m.kill(1, 2);
        m.kill(0, 0);
        assert_eq!(m.renown, 0);
        m.kill(0, 1);
        assert_eq!(m.renown, KILL_RENOWN);
        assert_eq!(
            m.renown_pops.len(),
            1,
            "one popup, for the player's own kill"
        );
    }

    #[test]
    fn round_end_starts_the_results_clock() {
        let mut m = arena(1);
        m.start();
        m.time_left = DT * 0.5;
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        m.step(Command::default(), false);
        assert!(m.over_for > 0.0);
    }

    #[test]
    fn upgrades_fit_at_the_next_respawn() {
        let mut m = arena(1);
        m.start();
        let mut up = Levels::default();
        up.set(crate::economy::Part::Hull(m.world.tanks[0].hull_kind), 2);
        m.fighters[0].next_levels = Some(up);
        let before = m.fighters[0].max_health(&m.world.tanks[0]);
        m.step(Command::default(), false);
        assert_eq!(
            m.fighters[0].max_health(&m.world.tanks[0]),
            before,
            "not while alive"
        );
        m.kill(1, 0);
        for _ in 0..(RESPAWN_TIME / DT) as usize + 2 {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[0].alive);
        assert!(m.fighters[0].health > before);
    }

    #[test]
    fn dead_tanks_respawn_with_full_health() {
        let mut m = arena(1);
        m.start();
        // A Kataphrakt: a Vigil would run on as a husk first.
        m.world.set_hull(1, HullKind::Kataphrakt);
        m.fighters[1].shield = 0.0;
        m.kill(0, 1);
        assert!(!m.fighters[1].alive);
        for _ in 0..((RESPAWN_TIME + 0.2) / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[1].alive);
        assert_eq!(m.fighters[1].health, max_health(m.world.tanks[1].hull_kind));
        assert!(m.fighters[1].shield > 0.0);
    }

    /// A broken Vigil is paid as a kill at once, but runs on as a husk that
    /// can't be hurt, at full strength and then fading, before it's wrecked.
    #[test]
    fn vigil_runs_on_as_a_husk() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        m.world.set_hull(1, HullKind::Vigil);
        m.damage(0, 1, 1000.0);
        let f = &m.fighters[1];
        assert_eq!(
            (f.deaths, m.fighters[0].kills),
            (1, 1),
            "the kill is paid at once"
        );
        assert!(f.alive && f.is_husk());
        assert_eq!(f.strength(), 1.0);
        // Untouchable while it runs.
        m.damage(0, 1, 1000.0);
        assert_eq!((m.fighters[1].deaths, m.fighters[0].kills), (1, 1));
        for _ in 0..((HUSK_STRONG + 0.1) / DT) as usize {
            m.step(Command::default(), false);
        }
        let s = m.fighters[1].strength();
        assert!(m.fighters[1].alive && s < 1.0 && s > 0.8, "fading: {s}");
        for _ in 0..(HUSK_FADE / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(!m.fighters[1].alive, "wrecked once its time runs out");
        assert!(!m.fighters[1].is_husk());
        assert_eq!(m.fighters[1].deaths, 1, "one death, not two");
        assert_eq!(m.world.tanks[1].husk, None);
    }

    /// Issue #115: a Vigil breaking, running on and going out each sound like
    /// the Resonant: the shell shatters (not a generic blast), its bell tolls
    /// weaker and weaker as the husk runs, and it gutters out at the end.
    #[test]
    fn a_vigil_rings_as_it_breaks_and_goes_out() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        m.world.set_hull(1, HullKind::Vigil);
        m.sounds.clear();
        m.damage(0, 1, 1000.0);
        let breaking = std::mem::take(&mut m.sounds);
        assert!(breaking.iter().any(|s| matches!(s, Sound::Shatter { .. })));
        assert!(!breaking.iter().any(|s| matches!(s, Sound::Kill { .. })));
        let mut tolls = Vec::new();
        let mut gutters = 0;
        for _ in 0..((HUSK_STRONG + HUSK_FADE + 0.2) / DT) as usize {
            m.step(Command::default(), false);
            for s in m.sounds.drain(..) {
                match s {
                    Sound::Toll { strength, .. } => tolls.push(strength),
                    Sound::Gutter { .. } => gutters += 1,
                    Sound::Kill { .. } | Sound::Shatter { .. } => panic!("blew up again"),
                    _ => {}
                }
            }
        }
        assert!(!m.fighters[1].alive);
        assert_eq!(gutters, 1, "goes out once");
        assert_eq!(tolls.len(), 3, "tolls {tolls:?}");
        assert!(
            tolls.windows(2).all(|w| w[1] <= w[0]) && tolls[2] < tolls[0],
            "each toll weaker: {tolls:?}"
        );
    }

    /// Record a Vigil breaking 12 m in front of the player, running on as a
    /// husk and going out, as the player hears it, to `$VIGIL_WAV`
    /// (`docs/audio/vigil-husk.wav` in the PR for #115).
    #[test]
    #[ignore]
    fn record_a_vigil_going_out() {
        const RATE: u32 = 48_000;
        let mut m = duel(TurretKind::Kontos, 12.0);
        m.world.set_hull(1, HullKind::Vigil);
        let mut audio = crate::audio::Audio::offline(RATE);
        audio.set_volume(0.8);
        let mut cam = crate::scene::ChaseCam::new();
        let mut out = Vec::new();
        let mut owed = 0.0;
        // Let the arrivals ring out first.
        for _ in 0..(2.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        m.sounds.clear();
        for n in 0..(9.0 / DT) as usize {
            if n == (0.5 / DT) as usize {
                m.damage(0, 1, 1000.0);
            }
            m.step(Command::default(), false);
            let camera = cam.update(&m.world, &m.world.tanks[0], DT);
            let sounds = std::mem::take(&mut m.sounds);
            audio.update(&m, &sounds, &camera, true, DT);
            owed += RATE as f32 * DT;
            let k = owed as usize;
            owed -= k as f32;
            let start = out.len();
            out.resize(start + k * 2, 0.0);
            audio.render(&mut out[start..]);
        }
        let path = std::env::var("VIGIL_WAV").unwrap_or("vigil-husk.wav".into());
        std::fs::write(path, crate::audio::wav(&out, RATE)).unwrap();
    }

    /// Other hulls just die.
    #[test]
    fn other_hulls_do_not_run_on() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        m.damage(0, 1, 1000.0);
        assert!(!m.fighters[1].alive);
        assert!(!m.fighters[1].is_husk());
    }

    /// A fading husk's shots hit softer.
    #[test]
    fn husk_firepower_fades() {
        let mut m = duel(TurretKind::Kontos, 20.0);
        m.world.set_hull(0, HullKind::Vigil);
        m.fighters[0].husk = HUSK_FADE * 0.5;
        m.fighters[0].reload_in = 0.0;
        m.shoot(0);
        let full = gun(TurretKind::Kontos).damage;
        let dealt = m.shells.last().unwrap().damage;
        assert!((dealt - full * 0.5).abs() < 1e-3, "{dealt} of {full}");
    }

    #[test]
    fn queued_kit_is_fitted_at_respawn() {
        let mut m = arena(1);
        m.start();
        // Whatever the player has now, queue the other hull.
        let hull = if m.world.tanks[0].hull_kind == HullKind::Kastron {
            HullKind::Kataphrakt
        } else {
            HullKind::Kastron
        };
        let kit = (hull, TurretKind::Pelekys);
        m.fighters[0].next_kit = Some(kit);
        // Not while alive.
        for _ in 0..30 {
            m.step(Command::default(), false);
        }
        assert_ne!(m.world.tanks[0].hull_kind, kit.0);
        m.fighters[0].shield = 0.0;
        m.kill(1, 0);
        for _ in 0..((RESPAWN_TIME + 0.2) / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[0].alive);
        assert_eq!(
            (m.world.tanks[0].hull_kind, m.world.tanks[0].turret_kind),
            kit
        );
        assert_eq!(m.fighters[0].health, max_health(kit.0));
        assert_eq!(m.fighters[0].next_kit, None);
    }

    fn round_cues(m: &Match) -> Vec<RoundCue> {
        m.sounds
            .iter()
            .filter_map(|s| match s {
                Sound::Round(c) => Some(*c),
                _ => None,
            })
            .collect()
    }

    /// Issue #117: the round's start, its last ten seconds, its end and
    /// how it went are each heard, once.
    #[test]
    fn the_round_is_heard_starting_counting_down_and_ending() {
        let mut m = arena(0);
        m.start();
        m.step(Command::default(), false);
        m.step(Command::default(), false);
        assert_eq!(round_cues(&m), [RoundCue::Start]);
        m.sounds.clear();
        m.time_left = 10.5;
        m.fighters[0].kills = 1;
        for _ in 0..(12.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        let mut want: Vec<_> = (1..=COUNTDOWN).rev().map(RoundCue::Count).collect();
        want.extend([RoundCue::End, RoundCue::Won]);
        assert_eq!(round_cues(&m), want);
    }

    #[test]
    fn a_round_lost_on_the_clock_sounds_lost() {
        let mut m = arena(1);
        m.start();
        m.fighters[1].kills = 2;
        m.time_left = DT * 0.5;
        m.step(Command::default(), false);
        assert_eq!(round_cues(&m), [RoundCue::End, RoundCue::Lost]);
    }

    #[test]
    fn round_ends_at_the_clock() {
        let mut m = arena(0);
        m.start();
        m.time_left = 0.05;
        for _ in 0..20 {
            m.step(Command::default(), false);
        }
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.time_left, 0.0);
    }

    #[test]
    fn driving_onto_a_landed_crate_repairs_the_hull() {
        let mut m = Match::new(Map::yard(200.0), 0, 0, 1);
        m.start();
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        let max = max_health(m.world.tanks[0].hull_kind);
        m.fighters[0].health = 10.0;
        let t = &m.world.tanks[0];
        let d = &mut m.repairs.drops[0];
        d.at = Vec2::new(t.pos.x, t.pos.z);
        d.state = crate::repair::State::Falling(0.01);
        m.step(Command::default(), false);
        m.step(Command::default(), false);
        assert_eq!(
            m.fighters[0].health,
            10.0 + max * crate::repair::HEAL_FRACTION
        );
        assert!(
            matches!(m.repairs.drops[0].state, crate::repair::State::Waiting(t) if t > crate::repair::COOLDOWN - 0.1)
        );
        assert!(m.blasts.iter().any(|b| b.kind == BlastKind::Repair));
    }

    #[test]
    fn holding_pays_renown_and_reaching_the_target_ends_the_round() {
        let mut m = Match::new(Map::yard(200.0), 0, 0, 3);
        m.start();
        m.set_contract(Contract::Hold);
        let at = m.hold.as_ref().unwrap().sites[0].at;
        m.world.teleport(0, at, 0.0);
        m.hold.as_mut().unwrap().own[0] = hold::RENOWN_EVERY - 0.1;
        for _ in 0..60 {
            m.step(Command::default(), false);
        }
        assert_eq!(m.renown, hold::HOLD_RENOWN);
        assert_eq!(m.renown_pops.last().map(|x| x.reason), Some("HOLDING"));
        let heard: Vec<_> = m
            .sounds
            .iter()
            .filter_map(|s| match s {
                Sound::Hold(c) => Some(*c),
                _ => None,
            })
            .collect();
        // Paid first here only because the test starts a hair short of a payout.
        assert_eq!(heard, [hold::Cue::Paid, hold::Cue::Taken]);
        assert_eq!(m.phase, Phase::Playing);
        m.hold.as_mut().unwrap().held[0] = hold::TARGET - 0.1;
        for _ in 0..30 {
            m.step(Command::default(), false);
        }
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.leader(), Some(0));
    }

    /// A yard with a Raid stand for each side, the player (side 0) and
    /// one enemy standing still.
    fn raid_yard() -> Match {
        let mut map = Map::yard(200.0);
        map.raid_stands = vec![Vec2::new(40.0, 100.0), Vec2::new(160.0, 100.0)];
        let mut m = Match::new(map, 0, 1, 3);
        m.start();
        m.set_contract(Contract::Raid);
        m.idle(1);
        m.world.teleport(1, Vec2::new(100.0, 170.0), 0.0);
        m
    }

    /// A Raid is the standard five-minute round: the player's side attacks
    /// the whole time, and a capture wins it there and then.
    #[test]
    fn a_raid_is_one_five_minute_round_a_capture_wins() {
        let mut m = raid_yard();
        assert_eq!(m.time_left, ROUND_TIME);
        assert_eq!(ROUND_TIME, 300.0);
        let stand = |m: &Match, s: usize| flat(m.raid.as_ref().unwrap().stands[s]);
        // Take the flag off their stand and drive it home.
        m.world.teleport(0, stand(&m, 1), 0.0);
        m.step(Command::default(), false);
        let r = m.raid.as_ref().unwrap();
        assert_eq!((r.attackers(), r.carrier()), (0, Some(0)));
        m.world.teleport(0, stand(&m, 0), 0.0);
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.raid.as_ref().unwrap().winner(), Some(0));
        assert_eq!((m.score(0), m.score(1)), (1, 0));
        assert_eq!(m.leader(), Some(0));
        assert_eq!(m.renown, raid::CAPTURE_RENOWN);
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Won
        );
    }

    /// Held for the whole five minutes, with no swap of sides partway: the
    /// defenders win when the clock runs out, and only then.
    #[test]
    fn a_raid_held_for_five_minutes_is_the_defenders_win() {
        let mut m = raid_yard();
        let mut steps = 0;
        while m.phase == Phase::Playing && steps < (2.0 * ROUND_TIME / DT) as usize {
            m.step(Command::default(), false);
            m.sounds.clear();
            steps += 1;
            let r = m.raid.as_ref().unwrap();
            assert_eq!(
                (r.attackers(), r.flag),
                (0, raid::Flag::Home),
                "step {steps}"
            );
            assert_eq!(m.phase == Phase::Over, m.time_left <= 0.0, "step {steps}");
        }
        assert_eq!(m.phase, Phase::Over);
        assert!(
            steps as f32 * DT >= ROUND_TIME - 0.1,
            "over after {} s",
            steps as f32 * DT
        );
        let r = m.raid.as_ref().unwrap();
        assert_eq!(r.outcome, Some(raid::Outcome::HeldOut));
        assert_eq!(r.attackers(), 0);
        assert_eq!(m.leader(), Some(1));
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Lost
        );
    }

    /// Under Raid on the crystal mine, bots attack and defend: the attackers get the
    /// flag off its stand.
    #[test]
    #[cfg_attr(
        debug_assertions,
        ignore = "builds a mine, slow unoptimized: run with cargo test --release"
    )]
    fn bots_go_for_the_flag() {
        let mut m = Match::new(Map::mine(0), 0, 5, 2);
        m.start();
        m.set_contract(Contract::Raid);
        m.bots_only(2);
        let mut taken = false;
        for _ in 0..(120.0 / DT) as usize {
            m.step(Command::default(), false);
            m.sounds.clear();
            taken |= m.raid.as_ref().unwrap().carrier().is_some();
            if taken {
                break;
            }
        }
        assert!(taken, "nobody took the flag in two minutes");
    }

    #[test]
    fn hold_score_is_time_held_not_kills() {
        let mut m = arena(3);
        m.start();
        m.set_contract(Contract::Hold);
        for f in m.fighters.iter_mut().filter(|f| f.team == 1) {
            f.kills = 9;
        }
        m.hold.as_mut().unwrap().held[0] = 5.5;
        assert_eq!((m.score(0), m.score(1)), (5, 0));
        assert_eq!(m.leader(), Some(0));
    }

    /// Self-destructing wrecks any hull outright, a Vigil and its husk too;
    /// it's nobody's kill unless someone hit you just before.
    #[test]
    fn self_destruct_wrecks_the_player_once() {
        for hull in crate::garage::HULLS {
            for (hit, husk) in [(false, false), (true, false), (false, true)] {
                let mut m = Match::new(Map::reservoir(0), 0, 1, 1);
                m.start();
                m.phase = Phase::Over;
                m.self_destruct();
                assert!(m.fighters[0].alive, "after the round");
                m.phase = Phase::Playing;
                m.world.set_hull(0, hull);
                if hit {
                    m.fighters[0].shield = 0.0;
                    m.damage(1, 0, 1.0);
                }
                if husk {
                    m.kill(0, 0);
                }
                m.self_destruct();
                // Already down: no second death.
                m.self_destruct();
                assert!(!m.fighters[0].alive, "{hull:?}");
                assert_eq!(m.fighters[0].deaths, 1);
                assert_eq!(m.fighters[0].kills, 0);
                assert_eq!(m.fighters[1].kills, u32::from(hit));
            }
        }
    }

    /// The crystal mine borer's beam: a tank parked beside it is fine, one that
    /// drives into it is destroyed, and so is a bot put in it.
    #[test]
    #[cfg_attr(
        debug_assertions,
        ignore = "builds a mine, slow unoptimized: run with cargo test --release"
    )]
    fn driving_into_the_borers_beam_kills() {
        let mut m = Match::new(Map::mine(0), 0, 1, 1);
        m.start();
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        let b = m.world.map.beams[0];
        // Beside it, clear, facing it (whichever way round the map is).
        let (from, to) = (Vec2::new(b.from.x, b.from.z), Vec2::new(b.to.x, b.to.z));
        let along = (to - from).normalize();
        let out = Vec2::new(along.y, -along.x);
        let at = from + along * 3.0;
        let face = crate::sim::yaw_of(-out);
        let on = |p: Vec2| Vec3::new(p.x, b.from.y, p.y);
        m.world.teleport_near(0, on(at + out * 6.0), face);
        m.world
            .teleport_near(1, on(at - along * 4.0 + out * 6.0), face);
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[0].alive, "died beside the beam");
        let drive = Command {
            throttle: 1.0,
            ..Default::default()
        };
        for _ in 0..(3.0 / DT) as usize {
            m.step(drive, false);
            if !m.fighters[0].alive {
                break;
            }
        }
        assert!(
            !m.fighters[0].alive,
            "drove through at {}",
            m.world.tanks[0].pos
        );
        assert_eq!(m.fighters[0].deaths, 1);
        // A bot, put in it.
        m.world.teleport_near(1, on(at), face);
        m.step(Command::default(), false);
        assert!(!m.fighters[1].alive, "the bot lived in the beam");
    }

    /// Off the mesa's edge: dead when it drops past the fall line, and the
    /// kill goes to whoever hit it last.
    #[test]
    fn falling_off_the_edge_kills() {
        let mut m = Match::new(Map::sanctum(), 0, 1, 1);
        m.start();
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        m.world.set_hull(0, HullKind::Kataphrakt);
        m.damage(1, 0, 1.0);
        // Out over the desert floor, well clear of the cliff.
        m.world.teleport(0, Vec2::new(150.0, 285.0), 0.0);
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(
            !m.fighters[0].alive,
            "still alive at y {}",
            m.world.tanks[0].pos.y
        );
        assert_eq!(m.fighters[0].deaths, 1);
        assert_eq!(m.fighters[1].kills, 1, "the last hit knocked it off");
    }

    /// Drop tank `i` from the mesa's height over the desert floor, run until
    /// it dies (or `secs` pass), and give the lowest height above the floor it
    /// was still alive at, the height it died at, and how far it fell.
    fn drop_from_the_mesa(m: &mut Match, i: usize, secs: f32) -> (f32, Option<f32>, f32) {
        let at = Vec2::new(150.0, 285.0);
        m.world.teleport(i, at, 0.0);
        let floor = m.world.map.ground_height(at.x, at.y);
        let b = &mut m.world.physics.bodies[m.world.tanks[i].body];
        b.set_translation(Vec3::new(at.x, 0.5, at.y), true);
        let (mut alive_low, mut died_at) = (f32::INFINITY, None);
        let deaths = m.fighters[i].deaths;
        for _ in 0..(secs / DT) as usize {
            m.step(Command::default(), false);
            let h = m.world.tanks[i].pos.y - floor;
            if m.fighters[i].deaths > deaths {
                died_at = Some(h);
                break;
            }
            alive_low = alive_low.min(h);
        }
        (alive_low, died_at, 0.5 - floor)
    }

    /// Throw tank `i` out over the middle of the arena's west edge, as a hard
    /// shot from tank 0 would, and run until it dies (or `secs` pass): how
    /// long it took, and whether it had come down (on the ground out there,
    /// or on a rock) when it died.
    fn throw_out(m: &mut Match, i: usize, secs: f32) -> Option<(f32, bool)> {
        // (Past the line it's out at: a city's buildings stand by the edge,
        // and one might stop it short of that.)
        let at = Vec2::new(-13.0, m.world.map.size * 0.5);
        m.world.teleport(i, at, 0.0);
        let y = m.world.map.ground_beyond(at.x, at.y) + 12.0;
        let b = &mut m.world.physics.bodies[m.world.tanks[i].body];
        b.set_translation(Vec3::new(at.x, y, at.y), true);
        b.set_linvel(Vec3::new(-6.0, 2.0, 0.0), true);
        m.fighters[i].hit_by = Some(0);
        m.fighters[i].since_hit = 0.0;
        let deaths = m.fighters[i].deaths;
        for k in 0..(secs / DT) as usize {
            m.step(Command::default(), false);
            if m.fighters[i].deaths > deaths {
                let t = &m.world.tanks[i];
                let h = t.pos.y - m.world.map.ground_beyond(t.pos.x, t.pos.z);
                // (A mesa's fall line can call it a moment before the
                // floor: its own floor height is the arena's edge's.)
                return Some((
                    k as f32 * DT,
                    t.grounded() || h.abs() < LANDED_CLEARANCE + 0.5,
                ));
            }
        }
        None
    }

    /// Knocked out of the arena on any map, a tank comes down on the ground
    /// out there and dies of it within a few seconds (no long fall, no
    /// invisible wall to catch it), and whoever knocked it out gets the kill.
    #[test]
    fn a_tank_knocked_out_of_any_map_dies_out_there() {
        let mut maps = vec![
            ("reservoir", Map::reservoir(0)),
            ("sanctum", Map::sanctum()),
            ("city", Map::city(0)),
            ("foundry", Map::foundry(0)),
        ];
        // (The mine is slow to build unoptimized: `cargo test --release`.)
        if !cfg!(debug_assertions) {
            maps.push(("mine", Map::mine(0)));
        }
        for (name, map) in maps {
            let mut m = Match::new(map, 0, 1, 1);
            m.start();
            for f in &mut m.fighters {
                f.shield = 0.0;
            }
            let (secs, down) =
                throw_out(&mut m, 1, 6.0).unwrap_or_else(|| panic!("{name}: never died"));
            assert!(secs < 4.0, "{name}: took {secs:.1} s to die");
            assert!(down, "{name}: died in mid-air");
            assert!(!m.fighters[1].alive, "{name}");
            assert_eq!(m.fighters[1].killed_by, Some(0), "{name}");
        }
    }

    /// Every hull, a Vigil too: out of the arena there's no running on as a
    /// husk.
    #[test]
    fn every_hull_knocked_out_is_wrecked() {
        for hull in crate::garage::HULLS {
            let mut m = Match::new(Map::reservoir(0), 0, 1, 1);
            m.start();
            for f in &mut m.fighters {
                f.shield = 0.0;
            }
            m.world.set_hull(1, hull);
            throw_out(&mut m, 1, 6.0).unwrap_or_else(|| panic!("{hull:?} never died"));
            assert!(!m.fighters[1].alive, "{hull:?}");
        }
    }

    /// Over the edge, it falls the whole way and blows up on the floor, not
    /// in mid-air as it passes the fall line.
    #[test]
    fn a_tank_that_goes_over_dies_on_the_floor_not_in_the_air() {
        let mut m = Match::new(Map::sanctum(), 0, 0, 1);
        m.start();
        m.fighters[0].shield = 0.0;
        m.world.set_hull(0, HullKind::Kataphrakt);
        let (alive_low, died_at, drop) = drop_from_the_mesa(&mut m, 0, 6.0);
        assert!(drop > 25.0, "only a {drop} m drop");
        let died_at = died_at.expect("never died");
        assert!(died_at < LANDED_CLEARANCE, "died {died_at:.1} m up");
        assert!(alive_low < 3.0, "only fell to {alive_low:.1} m up alive");
        assert!(!m.fighters[0].alive);
    }

    /// Bots and hover hulls too, and a Vigil runs on at the bottom.
    #[test]
    fn every_hull_falls_all_the_way_bots_included() {
        for hull in crate::garage::HULLS {
            let mut m = Match::new(Map::sanctum(), 0, 1, 1);
            m.start();
            for f in &mut m.fighters {
                f.shield = 0.0;
            }
            m.world.set_hull(1, hull);
            let (_, died_at, _) = drop_from_the_mesa(&mut m, 1, 6.0);
            let died_at = died_at.unwrap_or_else(|| panic!("{hull:?} never died"));
            assert!(
                died_at < LANDED_CLEARANCE,
                "{hull:?} died {died_at:.1} m up"
            );
            if hull == HullKind::Vigil {
                assert!(m.fighters[1].alive && m.fighters[1].is_husk());
            } else {
                assert!(!m.fighters[1].alive, "{hull:?}");
            }
        }
    }

    /// A Vigil that goes over runs on at the bottom, as it does anywhere.
    #[test]
    fn a_vigil_that_falls_runs_on() {
        let mut m = Match::new(Map::sanctum(), 0, 0, 1);
        m.start();
        m.fighters[0].shield = 0.0;
        m.world.set_hull(0, HullKind::Vigil);
        m.world.teleport(0, Vec2::new(150.0, 285.0), 0.0);
        for _ in 0..(1.0 / DT) as usize {
            m.step(Command::default(), false);
        }
        assert!(m.fighters[0].alive && m.fighters[0].is_husk());
        assert_eq!(m.fighters[0].deaths, 1);
    }

    /// Under Hold, bots of both sides go for the site and someone holds it.
    #[test]
    fn bots_go_for_the_hold_site() {
        let mut m = Match::new(Map::sanctum(), 0, 5, 5);
        m.start();
        m.set_contract(Contract::Hold);
        for _ in 0..(60.0 / DT) as usize {
            m.fighters[0].shield = 1.0;
            m.step(Command::default(), false);
        }
        let h = m.hold.as_ref().unwrap();
        assert!(
            h.held[0] + h.held[1] > 5.0,
            "the site was held for only {:.1} s in a minute",
            h.held[0] + h.held[1]
        );
        assert!(
            (1..m.fighters.len()).any(|i| m.fighters[i].team == 1 && m.held(i) > 0.0),
            "no enemy bot ever stood on a held site"
        );
    }

    /// A Raid's whole match, bots only on the crystal mine, once with each
    /// side attacking, printed one line a match (`cargo test --release
    /// raid_bot_matches -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn raid_bot_matches() {
        for swap in [false, true] {
            for seed in 0..4u64 {
                let mut map = Map::mine(0);
                if swap {
                    map.swap_sides(1);
                }
                let mut m = Match::new(map, 0, 11, seed);
                m.start();
                m.set_contract(Contract::Raid);
                m.bots_only(seed);
                while m.phase == Phase::Playing {
                    m.step(Command::default(), false);
                    m.sounds.clear();
                }
                let r = m.raid.as_ref().unwrap();
                let who = m.factions[r.attackers()].name();
                match r.outcome {
                    Some(raid::Outcome::Captured(t)) => {
                        println!("seed {seed}: {who} took it in {t:.0} s")
                    }
                    _ => println!("seed {seed}: {who} kept out"),
                }
            }
        }
    }

    #[test]
    fn odd_bot_counts_make_even_teams_in_their_own_paint() {
        let m = arena(11);
        for team in 0..2 {
            let side: Vec<usize> = (0..12).filter(|&i| m.fighters[i].team == team).collect();
            assert_eq!(side.len(), 6);
            for i in side {
                assert_eq!(m.world.tanks[i].color, TANK_PAINT);
            }
        }
        assert_eq!(m.fighters[0].team, 0);
    }

    #[test]
    fn each_side_spawns_at_its_own_base() {
        for map in [Map::reservoir(0), Map::sanctum()] {
            let mut m = Match::new(map, 0, 11, 5);
            m.start();
            for (i, f) in m.fighters.iter().enumerate() {
                let p = Vec2::new(m.world.tanks[i].pos.x, m.world.tanks[i].pos.z);
                assert!(
                    m.world.map.bases[f.team]
                        .iter()
                        .any(|b| b.distance(p) < 0.5),
                    "tank {i} (side {}) spawned off base at {p}",
                    f.team
                );
            }
        }
    }

    #[test]
    fn allies_take_no_damage_from_each_other() {
        let mut m = arena(3);
        m.start();
        let ally = (1..4).find(|&i| m.fighters[i].team == 0).unwrap();
        let enemy = (1..4).find(|&i| m.fighters[i].team == 1).unwrap();
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        let shell = |owner| Shell {
            pos: Vec3::ZERO,
            prev: Vec3::ZERO,
            vel: Vec3::X,
            owner,
            damage: 1000.0,
            age: 0.0,
            spec: match gun(TurretKind::Kontos).action {
                Action::Shell(spec) => spec,
                Action::Beam { .. } => unreachable!(),
            },
            bounces: 0,
            seed: 0.0,
            passed: Vec::new(),
        };
        m.hit(&shell(0), ally, Vec3::ZERO);
        assert!(m.fighters[ally].alive);
        assert_eq!(
            m.fighters[ally].health,
            max_health(m.world.tanks[ally].hull_kind)
        );
        m.hit(&shell(0), enemy, Vec3::ZERO);
        assert_eq!(m.fighters[enemy].deaths, 1);
        assert_eq!(m.score(0), 1);
        assert_eq!(m.leader(), Some(0));
    }

    #[test]
    fn the_side_with_more_kills_wins_even_if_you_scored_none() {
        let mut m = arena(3);
        m.start();
        let ally = (1..4).find(|&i| m.fighters[i].team == 0).unwrap();
        let enemy = (1..4).find(|&i| m.fighters[i].team == 1).unwrap();
        m.fighters[ally].kills = 3;
        m.fighters[enemy].kills = 2;
        m.time_left = DT * 0.5;
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.leader(), Some(0));
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Won
        );
        // Level: a draw.
        m.fighters[enemy].kills = 3;
        assert_eq!(m.leader(), None);
    }

    #[test]
    fn standings_rank_by_kills_then_deaths() {
        let mut m = arena(2);
        m.start();
        m.fighters[2].kills = 3;
        m.fighters[1].kills = 3;
        m.fighters[1].deaths = 1;
        let seats: Vec<usize> = m.pilots().iter().map(|p| p.seat).collect();
        assert_eq!(seats, vec![2, 1, 0]);
    }

    /// Left alone, the two sides find each other and fight: kills happen
    /// within a minute, and nobody's killer is on their own side.
    #[test]
    fn bots_fight_each_other() {
        let mut m = arena(5);
        m.start();
        // Park the player out of the way, invulnerable.
        for _ in 0..(60.0 / DT) as usize {
            m.fighters[0].shield = 1.0;
            m.step(Command::default(), false);
        }
        let kills: u32 = m.fighters.iter().map(|f| f.kills).sum();
        for (i, f) in m.fighters.iter().enumerate() {
            if let Some(k) = f.killed_by.filter(|&k| k != i) {
                assert_ne!(m.fighters[k].team, f.team, "tank {k} killed its ally {i}");
            }
        }
        assert!(
            kills >= 2,
            "only {kills} kills in a minute of bot deathmatch"
        );
    }

    /// Destroy tank `i` for good now (a Vigil's husk too).
    fn destroy(m: &mut Match, i: usize) {
        let killer = (0..m.fighters.len())
            .find(|&j| m.fighters[j].team != m.fighters[i].team)
            .unwrap();
        m.kill(killer, i);
        if m.fighters[i].alive {
            m.wreck(i);
        }
    }

    fn respawn(m: &mut Match) {
        for _ in 0..((RESPAWN_TIME + 0.5) / DT) as usize {
            m.step(Command::default(), false);
        }
    }

    /// Each respawn takes one of the side's hulls; once they're spent, a
    /// destroyed tank stays a wreck. Without an allocation, tanks come back
    /// without end.
    #[test]
    fn respawns_spend_the_allocation() {
        let mut m = arena(3);
        // Nobody fights but us.
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[3, 10]);
        m.start();
        assert_eq!(
            m.hulls_left(0),
            Some(1),
            "two tanks in play are two of three"
        );
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(m.fighters[0].alive);
        assert_eq!(m.hulls_left(0), Some(0));
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(!m.fighters[0].alive, "no hull to come back in");
        assert!(!m.spent(0), "a tank still in play");
        assert_eq!(m.lost()[0], 2);

        let mut free = arena(3);
        free.start();
        for _ in 0..3 {
            destroy(&mut free, 0);
            respawn(&mut free);
            assert!(free.fighters[0].alive);
        }
    }

    /// Every tank comes into the fight the way a respawn does, the first
    /// ones too: a side fields only the hulls it has, seat by seat, the
    /// player first. The seats it has none for are empty: not in the fight,
    /// not in the world, not on the board.
    #[test]
    fn a_side_fields_only_the_hulls_it_has() {
        let mut m = arena(11);
        let ours: Vec<usize> = (0..m.fighters.len())
            .filter(|&i| m.fighters[i].team == 0)
            .collect();
        assert_eq!(ours.len(), 6);
        m.set_allocation(&[2, 10]);
        m.start();
        let fielded: Vec<usize> = ours
            .iter()
            .copied()
            .filter(|&i| m.fighters[i].alive)
            .collect();
        assert_eq!(fielded, ours[..2], "two hulls: the first two seats");
        assert_eq!(m.hulls_left(0), Some(0));
        assert_eq!(m.hulls_left(1), Some(4), "six of ten in play");
        for &i in &ours[2..] {
            let t = &m.world.tanks[i];
            assert!(t.empty && !m.fighters[i].alive);
            assert!(
                !m.world.physics.bodies[t.body].is_enabled(),
                "out of the world"
            );
        }
        let board = m.pilots();
        for &i in &ours[2..] {
            assert!(!board.iter().find(|p| p.seat == i).unwrap().active);
        }
        // They stay empty, and leave no wreck burning.
        let blasts = m.blasts.len();
        for _ in 0..20 {
            m.step(Command::default(), false);
        }
        assert!(ours[2..].iter().all(|&i| m.world.tanks[i].empty));
        assert!(m.blasts.len() <= blasts, "smoke off a tank that never was");
        assert_eq!(
            m.fighters.iter().filter(|f| f.alive).count(),
            8,
            "two of ours and six of theirs"
        );
    }

    /// A side with no hulls fields nobody, you included, and it's out from
    /// the start: the round ends as it would once its last tank went.
    #[test]
    fn a_side_with_no_hulls_fields_none() {
        let mut m = arena(3);
        m.set_allocation(&[0, 10]);
        m.start();
        assert!((0..4).all(|i| m.fighters[i].alive == (m.fighters[i].team == 1)));
        assert!(m.world.tanks[0].empty && m.world.tanks[2].empty);
        assert!(m.spent(0));
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.leader(), Some(1));
    }

    /// A first spawn spends a hull just as a respawn does: from the side's
    /// allocation, and a merc's from the company's.
    #[test]
    fn first_spawns_spend_hulls_like_respawns() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[5, 10]);
        m.set_company(0, 2, 4);
        assert_eq!((m.hulls_left(0), m.company_hulls(0, 0)), (Some(5), 4));
        m.start();
        // Two tanks on our side: two hulls, both mercs'.
        assert_eq!((m.hulls_left(0), m.company_hulls(0, 0)), (Some(3), 2));
        destroy(&mut m, 2);
        respawn(&mut m);
        assert_eq!((m.hulls_left(0), m.company_hulls(0, 0)), (Some(2), 1));
        destroy(&mut m, 0);
        respawn(&mut m);
        assert_eq!((m.hulls_left(0), m.company_hulls(0, 0)), (Some(1), 0));
    }

    /// The hull summary (#423): the realm's hulls left, then each merc
    /// company's own (#493).
    #[test]
    fn hull_summary_splits_the_realms_and_each_companys() {
        let mut m = arena(3);
        assert_eq!(m.hull_summary(0), None, "no allocation, no summary");
        m.set_allocation(&[12, 10]);
        m.set_mercs(
            1,
            vec![
                (Some("IRON TITHE".into()), 1, 3),
                (Some("SALT OATH".into()), 0, 2),
            ],
        );
        let (realm, cos) = m.hull_summary(1).unwrap();
        assert_eq!(realm, 5);
        assert_eq!(cos, vec![("IRON TITHE".into(), 3), ("SALT OATH".into(), 2)]);
        assert_eq!(
            m.hull_summary(0),
            Some((12, vec![])),
            "no mercs: the realm's alone"
        );
    }

    /// Every company on a side comes back in its own hulls (#493): one's
    /// tanks never spend another's, and once a company's are gone its bots
    /// are the realm's while the other's fight on in theirs.
    #[test]
    fn each_company_spends_its_own_hulls() {
        let mut m = arena(5);
        for i in 1..6 {
            m.idle(i);
        }
        m.set_allocation(&[20, 20]);
        // Your side's seats are 0, 2 and 4: you and 2 are yours, 4 another's.
        m.set_mercs(0, vec![(None, 2, 3), (Some("SALT OATH".into()), 1, 2)]);
        m.start();
        assert_eq!(m.seat_company(2), Some(0));
        assert_eq!(m.seat_company(4), Some(1));
        assert_eq!((m.company_hulls(0, 0), m.company_hulls(0, 1)), (1, 1));
        destroy(&mut m, 4);
        respawn(&mut m);
        assert_eq!((m.company_hulls(0, 0), m.company_hulls(0, 1)), (1, 0));
        destroy(&mut m, 4);
        respawn(&mut m);
        assert!(m.fighters[4].alive && !m.world.tanks[4].company);
        assert_eq!(m.company_hulls(0, 0), 1, "yours untouched");
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(m.fighters[0].alive && !m.crew_out());
        assert_eq!(m.company_lost()[0], vec![1, 2]);
    }

    /// A merc hull goes off the summary when its tank is destroyed, not
    /// when it comes back (#448); the realm's the same. The tanks in play
    /// count: a side's down to 0 only once its last tank is destroyed.
    #[test]
    fn hull_summary_ticks_down_on_death() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[6, 10]);
        // Tanks 0 (you) and 2 are your side's: mercs, one merc hull to spare.
        m.set_company(0, 2, 3);
        m.start();
        let summary = |m: &Match| {
            let (realm, cos) = m.hull_summary(0).unwrap();
            (realm, cos[0].1)
        };
        // All six, the two in play (both mercs') among them.
        assert_eq!(summary(&m), (3, 3));
        destroy(&mut m, 2);
        assert_eq!(summary(&m), (3, 2), "the merc hull goes at the death");
        respawn(&mut m);
        assert!(m.fighters[2].alive && m.world.tanks[2].company);
        assert_eq!(summary(&m), (3, 2), "and not again at the respawn");
        // No merc hull but the one you are in: tank 2 comes back in the realm's.
        destroy(&mut m, 2);
        assert_eq!(summary(&m), (3, 1));
        respawn(&mut m);
        assert!(m.fighters[2].alive && !m.world.tanks[2].company);
        assert_eq!(summary(&m), (3, 1));
        destroy(&mut m, 2);
        assert_eq!(summary(&m), (2, 1), "now one of the realm's");
        destroy(&mut m, 0);
        assert_eq!(summary(&m), (2, 0), "and your company's last");
        // The realm's last two: the one that comes back, and the reserve.
        for left in [1, 0] {
            respawn(&mut m);
            assert!(m.fighters[2].alive);
            destroy(&mut m, 2);
            assert_eq!(summary(&m), (left, 0));
        }
        respawn(&mut m);
        assert!(m.spent(0));
        assert_eq!(summary(&m), (0, 0));
    }

    /// A merc out of hulls is done (#361): one of the realm's pilots standing
    /// by takes the seat, and with none left, it's empty.
    #[test]
    fn a_merc_out_of_hulls_needs_a_pilot_to_take_over() {
        let mut m = arena(3);
        m.set_allocation(&[10, 10]);
        m.set_company(1, 2, 2);
        m.set_reserve(1, 1);
        m.start();
        let theirs: Vec<usize> = (0..m.fighters.len())
            .filter(|&i| m.fighters[i].team == 1)
            .collect();
        assert_eq!(theirs.len(), 2);
        for &i in &theirs {
            destroy(&mut m, i);
        }
        respawn(&mut m);
        let up = |m: &Match| theirs.iter().filter(|&&i| m.fighters[i].alive).count();
        assert_eq!(up(&m), 1, "one to take over");
        assert_eq!((m.seats(1), m.spent(1)), (1, false));
        // The realm's pilot isn't a merc: they come back.
        let i = *theirs.iter().find(|&&i| m.fighters[i].alive).unwrap();
        destroy(&mut m, i);
        respawn(&mut m);
        assert_eq!(up(&m), 1);

        let mut m = arena(3);
        m.set_allocation(&[10, 10]);
        m.set_company(1, 2, 2);
        m.set_reserve(1, 0);
        m.start();
        for &i in &theirs {
            destroy(&mut m, i);
        }
        respawn(&mut m);
        assert_eq!(up(&m), 0);
        assert!(m.spent(1), "hulls, and nobody to fly them");
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.leader(), Some(0));
    }

    /// Mercs without names are the Company's; on your side, your company's.
    #[test]
    fn hull_summary_names_unnamed_mercs() {
        let mut m = arena(3);
        m.set_allocation(&[8, 8]);
        m.set_company(0, 1, 3);
        m.set_company(1, 1, 2);
        m.crew = Some("IRON TITHE".into());
        assert_eq!(m.hull_summary(0), Some((5, vec![("IRON TITHE".into(), 3)])));
        assert_eq!(m.hull_summary(1), Some((6, vec![("COMPANY".into(), 2)])));
    }

    /// With no merc hull for you at the start, you're out from it (#361),
    /// and the match plays out without you (#373).
    #[test]
    fn no_hull_for_you_and_youre_out_from_the_start() {
        let mut m = arena(3);
        m.set_allocation(&[10, 10]);
        m.set_company(0, 1, 0);
        m.start();
        assert!(m.crew_out());
        assert!(!m.fighters[0].alive && m.world.tanks[0].empty);
        assert!(m.fighters[2].alive, "your side fights on");
        assert!(m.sitting_out());
        assert!(!m.pilots().iter().find(|p| p.seat == 0).unwrap().active);
        m.time_left = 1.0;
        m.fast_forward(usize::MAX);
        assert_eq!(m.phase, Phase::Over);
        assert!(!m.fighters[0].alive);
        assert_eq!(m.fighters[0].deaths, 0, "never fielded, never lost");
    }

    /// Mercs: the Company's seats are in its colors, and come back in merc
    /// hulls while there are any; then a bot's seat comes back as its
    /// side's own. Their losses are counted apart.
    #[test]
    fn company_seats_spend_merc_hulls() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[6, 10]);
        // Tanks 0 (you) and 2 are your side's; both mercs, one merc hull to spare.
        m.set_company(0, 2, 3);
        m.start();
        assert_eq!(m.company_seats(0), 2);
        assert!(m.world.tanks[2].company && !m.world.tanks[1].company);
        destroy(&mut m, 2);
        respawn(&mut m);
        assert!(m.world.tanks[2].company, "back in the last merc hull");
        destroy(&mut m, 2);
        respawn(&mut m);
        assert!(m.fighters[2].alive);
        assert!(!m.world.tanks[2].company, "no merc hulls left: the realm's");
        assert_eq!(m.company_lost(), vec![vec![2], vec![]]);
        assert_eq!(m.lost()[0], 2);
        // With no mercs, nobody's the Company's, you included.
        let mut alone = arena(3);
        alone.set_company(0, 0, 0);
        assert_eq!(alone.company_seats(0), 0);
    }

    /// Your own hulls (#385) are yours alone: the company's bots come back
    /// in its shared ones, and once those are spent, in the realm's, never
    /// in yours.
    #[test]
    fn bots_cant_spend_your_hulls() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[10, 10]);
        // You and tank 2 are the company's, with four merc hulls to spare.
        m.set_company(0, 2, 6);
        m.set_own_hulls(2);
        m.start();
        assert_eq!(m.own_hulls, 2);
        for _ in 0..2 {
            destroy(&mut m, 2);
            respawn(&mut m);
            assert!(m.world.tanks[2].company, "in a shared hull");
        }
        assert_eq!(m.company_hulls(0, 0), 2, "only yours are left");
        destroy(&mut m, 2);
        respawn(&mut m);
        assert!(m.fighters[2].alive);
        assert!(
            !m.world.tanks[2].company,
            "back as the realm's, not in yours"
        );
        assert_eq!((m.company_hulls(0, 0), m.own_hulls), (2, 2));
        assert_eq!(m.own_lost(), 0);
    }

    /// Your deaths spend your own hulls first; once they're gone you come
    /// back in the company's shared ones like anyone, and you're out only
    /// when those are.
    #[test]
    fn your_hulls_then_the_shared_pool() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[10, 10]);
        m.set_company(0, 2, 6);
        m.set_own_hulls(2);
        m.start();
        for (own, pool) in [(1, 3), (0, 2), (0, 1), (0, 0)] {
            destroy(&mut m, 0);
            respawn(&mut m);
            assert!(m.fighters[0].alive);
            assert!(m.world.tanks[0].company);
            assert_eq!((m.own_hulls, m.company_hulls(0, 0)), (own, pool));
        }
        assert_eq!(m.own_lost(), 2, "two of yours, then the company's");
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(!m.fighters[0].alive);
        assert!(m.crew_out(), "out once the company is");
    }

    /// A battle holds no more of your own hulls than it brings of the
    /// company's; without a seat among the mercs, none.
    #[test]
    fn your_hulls_fit_the_battle() {
        let mut m = arena(3);
        m.set_allocation(&[10, 10]);
        m.set_company(0, 2, 3);
        m.set_own_hulls(5);
        assert_eq!(m.own_hulls, 3);
        let mut alone = arena(3);
        alone.set_allocation(&[10, 10]);
        alone.set_own_hulls(3);
        assert_eq!(alone.own_hulls, 0);
    }

    /// Pilots are pilots (#389): when a merc's seat goes over to the realm,
    /// the merc keeps their own row, greyed out, with what they did, and the
    /// realm's pilot gets a row of their own from nothing. No row mixes two.
    #[test]
    fn a_seat_handed_to_the_realm_is_a_new_pilot() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[6, 10]);
        // Tanks 0 (you) and 2: mercs, one merc hull to spare.
        m.set_company(0, 2, 3);
        m.start();
        let ours =
            |m: &Match| -> Vec<Pilot> { m.pilots().into_iter().filter(|p| p.team == 0).collect() };
        assert_eq!(ours(&m).len(), 2, "one pilot a seat, to start");
        m.fighters[2].kills = 2;
        destroy(&mut m, 2);
        respawn(&mut m);
        destroy(&mut m, 2);
        respawn(&mut m);
        assert!(!m.world.tanks[2].company, "the realm's seat now");
        m.fighters[2].kills += 1;
        let rows = ours(&m);
        assert_eq!(rows.len(), 3, "you, the realm's, and the merc who left");
        let merc = rows.iter().find(|p| p.seat == 2 && p.company).unwrap();
        assert_eq!((merc.kills, merc.deaths), (2, 2));
        assert!(!merc.active, "out of the fight: greyed");
        let realm = rows.iter().find(|p| p.seat == 2 && !p.company).unwrap();
        assert_eq!((realm.kills, realm.deaths), (1, 0), "only its own");
        assert!(realm.active);
        // Those still in it are listed first; the rows add up to the side's.
        assert!(!rows.last().unwrap().active);
        assert_eq!(rows.iter().map(|p| p.kills).sum::<u32>(), m.score(0));
        assert_eq!(rows.iter().map(|p| p.deaths).sum::<u32>(), m.lost()[0]);
    }

    /// A realm's own tanks field all its guns (#492): seats a merc company
    /// leaves to the Resonant come back as Hymns and Knells both, not all
    /// one gun because every seat of a side has an even number.
    #[test]
    fn seats_handed_to_the_realm_field_all_its_guns() {
        let mut map = Map::reservoir(0);
        map.factions = vec![Faction::Resonant, Faction::Imperium];
        let mut m = Match::new(map, 0, 21, 21);
        let ours: Vec<usize> = (1..m.fighters.len())
            .filter(|&i| m.fighters[i].team == 0)
            .collect();
        for i in 1..m.fighters.len() {
            m.idle(i);
        }
        m.set_allocation(&[100, 100]);
        // Every seat of the Resonant side is a merc's, with no merc hull
        // to spare: each goes over to the realm on its first death.
        m.set_company(0, ours.len() + 1, 0);
        // The mercs all drive the Imperium's kit.
        for &i in &ours {
            m.set_kit(i, HullKind::Kastron, TurretKind::Pelekys, Levels::default());
        }
        m.start();
        for &i in &ours {
            destroy(&mut m, i);
        }
        respawn(&mut m);
        let mut guns = Vec::new();
        for &i in &ours {
            let t = &m.world.tanks[i];
            assert!(!t.company, "seat {i}: the realm's now");
            assert_eq!(t.hull_kind, HullKind::Vigil, "seat {i}: the realm's hull");
            guns.push(t.turret_kind);
        }
        for gun in Faction::Resonant.turrets() {
            assert!(guns.contains(&gun), "no {gun:?} among {guns:?}");
        }
        assert!(
            guns.iter().all(|g| g.maker() == Faction::Resonant),
            "{guns:?}"
        );
    }

    /// Pilots out of hulls stay listed, inactive (#389): a side's whose
    /// allocation is spent, and you once your company's is.
    #[test]
    fn pilots_out_of_hulls_are_listed_inactive() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        // Your side's two tanks are all its hulls.
        m.set_allocation(&[2, 10]);
        m.start();
        assert!(m.pilots().iter().all(|p| p.active));
        destroy(&mut m, 2);
        respawn(&mut m);
        let p = |m: &Match, seat: usize| *m.pilots().iter().find(|p| p.seat == seat).unwrap();
        assert!(!p(&m, 2).active, "no hull to come back in");
        assert!(p(&m, 0).active);
        assert_eq!(m.pilots().len(), 4, "still all listed");

        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[10, 10]);
        // You're the company's only seat, with no merc hull to spare.
        m.set_company(0, 1, 1);
        m.start();
        destroy(&mut m, 0);
        assert!(!p(&m, 0).active, "your company's spent: you're out");
        assert!(p(&m, 0).company && p(&m, 2).active);
        // A tank down but with a hull to come back in is still in it.
        destroy(&mut m, 2);
        assert!(p(&m, 2).active);
    }

    /// Left mid-match (#427): a bot takes your seat and the match plays
    /// out without you, quietly, to a real end, earning you nothing more.
    #[test]
    fn leaving_plays_the_match_out_without_you() {
        let mut m = arena(5);
        m.set_allocation(&[6, 6]);
        m.start();
        for _ in 0..120 {
            m.step(Command::default(), false);
        }
        assert!(!m.playing_out());
        assert!((m.progress() - 120.0 * DT / ROUND_TIME).abs() < 1e-5);
        m.leave();
        assert!(m.playing_out());
        assert!(m.bots[0].is_some(), "a bot has your seat");
        let renown = m.renown;
        m.sounds.clear();
        m.fast_forward(600);
        assert_eq!(m.phase, Phase::Playing);
        assert!(m.sounds.is_empty(), "a fast-forward is quiet");
        m.fast_forward(usize::MAX);
        assert_eq!(m.phase, Phase::Over);
        assert!(!m.playing_out());
        assert_eq!(m.progress(), 1.0);
        assert_eq!(m.renown, renown, "nothing earned once you've left");
        assert!(m.sounds.contains(&Sound::Round(RoundCue::End)));
        // Leaving a match that's over does nothing.
        m.leave();
        assert!(!m.playing_out());
    }

    /// Once your company's hulls are spent, you don't come back in the
    /// realm's (#361): you're out. The match isn't over for that (#373): it
    /// fast-forwards to its end without you, and ends however that goes.
    #[test]
    fn out_of_merc_hulls_the_match_plays_on_without_you() {
        let mut m = arena(3);
        for i in 1..4 {
            m.idle(i);
        }
        m.set_allocation(&[10, 10]);
        // You're the company's only seat, with a merc hull to spare.
        m.set_company(0, 1, 2);
        m.start();
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(m.fighters[0].alive, "back in the last merc hull");
        assert!(m.world.tanks[0].company);
        assert!(!m.crew_out());
        assert!(!m.sitting_out());
        // Ahead on kills: the score, not your company, decides it.
        m.fighters[0].kills = 5;
        destroy(&mut m, 0);
        respawn(&mut m);
        assert!(!m.fighters[0].alive, "no merc hulls left: you're done");
        assert!(m.crew_out());
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Playing, "your side fights on");
        assert!(!m.spent(0), "in the realm's hulls");
        assert!(m.sitting_out());
        // Half a minute to go, then fast-forward: quiet till the end.
        m.time_left = 30.0;
        m.sounds.clear();
        m.fast_forward(1000);
        assert_eq!(m.phase, Phase::Playing);
        assert!(m.sounds.is_empty(), "a fast-forward is quiet");
        assert!(!m.fighters[0].alive, "you stay down");
        m.fast_forward(usize::MAX);
        assert_eq!(m.phase, Phase::Over);
        assert!(!m.sitting_out());
        assert!(m.sounds.contains(&Sound::Round(RoundCue::End)));
        assert_eq!(m.leader(), Some(0));
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Won
        );
        assert_eq!(m.company_lost(), vec![vec![2], vec![]]);
    }

    /// Without an allocation (a skirmish), you come back without end.
    #[test]
    fn without_an_allocation_youre_never_out() {
        let mut m = arena(3);
        m.start();
        for _ in 0..3 {
            destroy(&mut m, 0);
            respawn(&mut m);
            assert!(m.fighters[0].alive);
        }
        assert!(!m.crew_out());
    }

    /// A side out of hulls and tanks is out: the round ends and the other
    /// side wins, whatever the score.
    #[test]
    fn running_out_of_hulls_loses() {
        let mut m = arena(1);
        m.set_allocation(&[5, 1]);
        m.start();
        // The player's side is behind on kills...
        destroy(&mut m, 0);
        destroy(&mut m, 0);
        m.fighters[1].kills = 0;
        m.fighters[0].kills = 0;
        m.fighters[1].kills = 3;
        assert_eq!(m.leader(), Some(1));
        // ...but the enemy's last hull goes.
        destroy(&mut m, 1);
        m.step(Command::default(), false);
        assert_eq!(m.phase, Phase::Over);
        assert_eq!(m.leader(), Some(0));
        assert_eq!(
            crate::economy::Payout::of(&m).outcome,
            crate::economy::Outcome::Won
        );
    }
}

#[cfg(test)]
mod hover_bots_stay_upright {
    use super::*;

    /// Ithessar bots used to go end over end within seconds of the start:
    /// running into each other at full speed off their spawn columns, or
    /// driving up crystal faces. A match's worth of them stays upright.
    #[test]
    fn ithessar_bots_dont_flip_in_a_foundry() {
        let mut map = Map::foundry(0);
        map.factions = vec![Faction::Ithessar, Faction::Imperium];
        let mut m = Match::new(map, 0, 11, 1);
        m.start();
        let n = m.world.tanks.len();
        let mut tipped = vec![false; n];
        for _ in 0..(20.0 / DT) as usize {
            m.fighters[0].shield = 1.0;
            m.step(Command::default(), false);
            for (i, t) in m.world.tanks.iter().enumerate().skip(1) {
                tipped[i] |= t.hull_kind == HullKind::Sethuun && !t.dead && t.up().y < 0.3;
            }
        }
        let hover = m
            .world
            .tanks
            .iter()
            .filter(|t| t.hull_kind == HullKind::Sethuun)
            .count();
        assert!(hover >= 5, "only {hover} hover hulls");
        let flipped: Vec<usize> = (0..n).filter(|&i| tipped[i]).collect();
        assert!(flipped.is_empty(), "hover bots {flipped:?} tipped over");
    }
}

#[cfg(test)]
mod bot_duels {
    use super::*;

    /// Bot 0 in `a` (current brain) against bot 1 in `b` (the baseline) on
    /// open ground, `start` m apart, for up to `secs`: the match afterwards.
    fn duel(
        a: (HullKind, TurretKind),
        b: (HullKind, TurretKind),
        start: f32,
        secs: f32,
        seed: u64,
    ) -> Match {
        let mut m = Match::new(Map::empty(400.0), 0, 1, seed);
        m.start();
        m.refit_bot(0, a.0, a.1, true, seed * 31 + 1);
        m.refit_bot(1, b.0, b.1, false, seed * 31 + 2);
        let yaw = seed as f32 * 0.7;
        let off = Vec2::new(yaw.sin(), yaw.cos()) * start * 0.5;
        m.world.teleport(0, Vec2::splat(200.0) - off, yaw);
        m.world.teleport(1, Vec2::splat(200.0) + off, yaw + 3.0);
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        for _ in 0..(secs / DT) as usize {
            m.step(Command::default(), false);
            m.sounds.clear();
            if m.fighters[1].deaths > 0 || !m.fighters[0].alive {
                break;
            }
        }
        m
    }

    /// A Knell's toll throws its own hull back. Bots used to toll with the
    /// bell swung out across a Vigil's narrow hull and roll themselves onto
    /// their backs; now the hull comes in line while it rings up.
    #[test]
    fn knell_bots_dont_toll_themselves_over() {
        let mut tipped = Vec::new();
        for seed in 0..24 {
            let mut m = duel(
                (HullKind::Vigil, TurretKind::Knell),
                (HullKind::Kataphrakt, TurretKind::Kontos),
                85.0,
                0.0,
                seed,
            );
            let mut tolls = 0;
            for _ in 0..(12.0 / DT) as usize {
                m.fighters[0].health = 85.0;
                m.step(Command::default(), false);
                tolls += m
                    .sounds
                    .drain(..)
                    .filter(|s| matches!(s, Sound::Shot { tank: 0, .. }))
                    .count();
                if m.world.tanks[0].up().y <= 0.5 {
                    tipped.push(seed);
                    break;
                }
            }
            assert!(
                tolls >= 2 || tipped.contains(&seed),
                "seed {seed}: only {tolls} tolls in 12 s"
            );
        }
        // Now and then one lands badly from its leap (a few in 24 seeds, and
        // which ones is chance); swung out across the hull, all 24 go over.
        assert!(tipped.len() <= 6, "tipped over: seeds {tipped:?}");
    }

    /// The flamethrower drives in and stays on its target: from 20 m it
    /// beats a rail cannon, which the old bots never managed.
    #[test]
    fn flamers_win_at_close_quarters() {
        let wins = (0..4)
            .filter(|&seed| {
                let m = duel(
                    (HullKind::Vigil, TurretKind::Hymn),
                    (HullKind::Kataphrakt, TurretKind::Kontos),
                    20.0,
                    30.0,
                    seed,
                );
                m.fighters[1].deaths > 0
            })
            .count();
        assert!(wins >= 3, "the flamer won only {wins} of 4");
    }
}

#[cfg(test)]
mod bank_shots {
    use super::*;
    use crate::map::Solid;

    /// An Ammeth whose target ducks behind a block, with a wall off to the
    /// side: it banks its orbs off the wall and hits the tank it can't see.
    #[test]
    fn ammeth_bots_bank_off_walls_at_tanks_out_of_sight() {
        let mut map = Map::empty(200.0);
        // The block between them, and the wall beside.
        map.solids.push(Solid {
            min: Vec3::new(92.0, 0.0, 97.0),
            max: Vec3::new(108.0, 5.0, 103.0),
        });
        map.solids.push(Solid {
            min: Vec3::new(114.0, 0.0, 60.0),
            max: Vec3::new(116.0, 6.0, 140.0),
        });
        let mut m = Match::new(map, 0, 1, 3);
        m.start();
        m.refit_bot(0, HullKind::Sethuun, TurretKind::Ammeth, true, 5);
        m.refit_bot(1, HullKind::Kataphrakt, TurretKind::Kontos, false, 6);
        m.idle(1);
        for f in &mut m.fighters {
            f.shield = 0.0;
        }
        // In sight a moment, off to the side, then behind the block.
        m.world.teleport(0, Vec2::new(100.0, 80.0), 0.0);
        m.world
            .teleport(1, Vec2::new(80.0, 115.0), std::f32::consts::PI);
        for _ in 0..(0.6 / DT) as usize {
            m.fighters[0].reload_in = 1.0;
            m.step(Command::default(), false);
        }
        m.world
            .teleport(1, Vec2::new(100.0, 112.0), std::f32::consts::PI);
        let mut hidden_hits = 0.0;
        for _ in 0..(6.0 / DT) as usize {
            let before = m.fighters[1].health;
            m.step(Command::default(), false);
            let eye = m.world.tanks[0].pos + Vec3::Y * m.world.tanks[0].gun_height();
            if !ai::can_see(&m.world, eye, &m.world.tanks[1]) {
                hidden_hits += (before - m.fighters[1].health).max(0.0);
            }
            m.sounds.clear();
        }
        assert!(
            hidden_hits > 20.0,
            "only {hidden_hits:.0} damage dealt out of sight"
        );
    }
}
