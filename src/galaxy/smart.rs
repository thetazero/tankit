//! How realms, and companies, run their war.
//!
//! **Pilots.** Fights go to whoever fills more seats, and crystal in a vault
//! only waits for someone to take it. So a realm budgets: it keeps as
//! many pilots as its income and a share of its savings pay for, whatever
//! its last fights showed, and lets them go only when the budget's short.
//!
//! **Campaigns.** It doesn't go for whatever world it looks at first: it
//! weighs every one in reach, with forces of every size, and launches the
//! best attack it has idle pilots and crystal for, looking further ahead
//! than it would to hold one, and sticking with the neighbor it's begun on.
//!
//! **Wants.** Some realms are after what their people want: the Uthenn, as
//! many tungsten cubes as they can control; the Resonant, crystal. They pay
//! for those in attacks, and are drawn to the ones that win most; and they
//! keep fewer pilots and less crystal by, for more attacks. One after crystal
//! hires as a keen realm does (below), but keeps what it saves: none of it
//! goes on research.
//!
//! **Shrewd.** With seats full on both sides the better gear wins, so a shrewd
//! realm pays fewer pilots and puts the savings into research, past what its
//! payroll and next attacks need; so the share of its budget that goes on
//! research varies. It looks for an attack every tick, and wants ground.
//!
//! **Keen.** A keen realm is shrewd, but pays for the pilots its fights have
//! lately had use for, and no more; and gets them from other realms, by paying a
//! little more than they do, where that's cheaper than training.
//!
//! **Battles.** In a fight it picks the sites worth fighting for: all of them,
//! shielded or not, with the pilots to fill the seats; else fewer, so its
//! pilots aren't spread too thin.
//!
//! **Hiring.** Where its own pilots are no match it looks for mercs, and
//! takes only a good deal it can pay for. With a company it pays in
//! instalments, keeping its pilots' pay by it.
//!
//! **Companies.** A company raids for the most crystal for its time,
//! judging a world by the pilots there to fly its hulls and not by the
//! hulls. It lends what a realm's income clears, and moves its margin with
//! demand.

use super::merc::Plan;
use super::realm::{Arm, NONE, Realm};
use super::{FTL_RANGE, Fleet, Galaxy, MIN_SEND, Rules, SIDES, SiteKind};
use crate::faction::Faction;

/// Share of its income a realm's payroll may take for good...
const PAYROLL: f32 = 0.6;
/// (less for one after what its people want: the rest goes on conquest.)
const WANTS_PAYROLL: f32 = 0.35;
/// (and a shrewd one's: its pilots fly better gear, so it needs fewer.)
const SHREWD_PAYROLL: f32 = 0.3;
/// ... and the ticks it spreads its savings over, to pay for more.
const RUNWAY: f32 = 80.0;
/// A keen realm wants this many pilots for each seat it's had at once lately,
/// so many to attack with, and so many a system.
const KEEN_FIGHTS: f32 = 0.5;
const KEEN_ATTACK: f32 = 24.0;
const KEEN_GUARD: f32 = 0.25;
/// The most of its income a keen realm's pilots may take.
const KEEN_PAYROLL: f32 = 0.5;
/// Share of the most seats it's had that a realm forgets a tick.
const CREST_FADE: f32 = 0.01;
/// How much over another realm's pay a keen one bids for its pilots, and the
/// realms it asks a tick.
const OUTBID: f32 = 1.05;
const ASKS: usize = 8;
/// The most a tick it adds to its payroll for one, against training them.
const BID_SHARE: f32 = 0.1;
/// (a shrewd one hardly does: they're for research, and attacks.)
const SHREWD_RUNWAY: f32 = 1000.0;
/// A shrewd realm puts this share a tick of its savings into research, over
/// so many ticks' pay for its pilots and so much crystal for its attacks.
const INVEST: f32 = 0.1;
const PAYDAYS: f32 = 10.0;
const WAR_CHEST: f32 = 50.0;

impl Realm {
    /// It's after crystal, as its people are.
    fn hoards(&self) -> bool {
        self.arm == Arm::Wants && self.faction as usize == Faction::Resonant.index()
    }

    /// The pilots a realm can keep paying.
    pub(crate) fn crew_budget(&self, rules: &Rules) -> u32 {
        let net = self.income.max(0.0) * (1.0 - rules.research);
        let (payroll, runway) = match self.arm {
            _ if self.hires_keenly() => (KEEN_PAYROLL, SHREWD_RUNWAY),
            Arm::Wants => (WANTS_PAYROLL, RUNWAY),
            Arm::Shrewd | Arm::Keen => (SHREWD_PAYROLL, SHREWD_RUNWAY),
            Arm::Smart => (PAYROLL, RUNWAY),
        };
        let most = ((payroll * net + self.crystals.max(0.0) / runway) / self.pay(rules)) as u32;
        if self.hires_keenly() {
            most.min(self.need())
        } else {
            most
        }
    }

    /// Whether it hires by need, and poaches, as a keen realm does.
    pub(crate) fn hires_keenly(&self) -> bool {
        self.arm == Arm::Keen || self.hoards()
    }

    /// The pilots a keen realm wants: enough for the fights it's lately had,
    /// for an attack, and a few for each system.
    pub(crate) fn need(&self) -> u32 {
        (KEEN_FIGHTS * self.crest + KEEN_ATTACK + KEEN_GUARD * self.systems as f32) as u32
    }

    /// Whether it plans as a shrewd realm does.
    pub(crate) fn shrewd(&self) -> bool {
        matches!(self.arm, Arm::Shrewd | Arm::Keen)
    }

    /// Crystal a shrewd realm puts into research this tick out of its
    /// savings, which would only wait in its vaults.
    pub(crate) fn invest(&self, rules: &Rules) -> f32 {
        if !self.shrewd() || crate::economy::upgrade_cost(self.tier).is_none() {
            return 0.0;
        }
        let keep = PAYDAYS * self.pilots as f32 * self.pay(rules) + WAR_CHEST;
        INVEST * (self.crystals - keep).max(0.0)
    }

    /// A realm takes pilots on toward its budget, those out of work
    /// first, or lets some go. Returns those let go.
    pub(crate) fn crew_up(&mut self, rules: &Rules, free: u32) -> u32 {
        let budget = self.crew_budget(rules);
        let open = budget.saturating_sub(self.pilots);
        if open > 0 {
            let n = rules.train.saturating_sub(self.poached).min(open);
            // (one tick's intake is all of one or all of the other, as anyone's)
            if free > 0 {
                self.hired = n.min(free);
                self.pilots += self.hired;
            } else {
                let fee = rules.train_cost.max(1e-6);
                let n = n.min((self.crystals / fee) as u32);
                self.pilots += n;
                self.crystals -= n as f32 * rules.train_cost;
            }
            0
        } else {
            let n = rules
                .train
                .min((self.pilots - budget).saturating_sub(budget / 10));
            self.pilots -= n;
            n
        }
    }
}

/// Shares of what it could bring a realm thinks of sending.
pub(crate) const SENDS: [f32; 6] = [0.01, 0.03, 0.1, 0.25, 0.5, 1.0];
/// Ticks of a world's output a realm counts on when it attacks: it
/// means to keep it. And what any world's worth to it, crystal or none, for
/// its ground.
const HORIZON: f32 = 100.0;
const LAND: f32 = 5.0;
/// (a shrewd one's more after it.)
const SHREWD_LAND: f32 = 300.0;
/// Share of a world it must expect to take, to attack.
const SURE: f32 = 0.5;
/// What a tungsten cube's worth to a realm after them, in crystal (a planet's
/// of ordinary tungsten make what its mines do).
const CUBE: f32 = 0.025;
/// What crystal's worth to a realm after it, over what it's worth to any.
const SEAM: f32 = 1.0;
/// How much a realm's drawn by what it wants.
const WANT: f32 = 5.0;
/// How much more it's after a world of the neighbor it's out to conquer.
const GRUDGE: f32 = 1.5;
/// It hires if it'd gain this much over the price, and the price, with what
/// it owes, is at most this share of its crystal.
pub(crate) const BARGAIN: f32 = 1.0;
pub(crate) const AT_MOST: f32 = 0.5;
/// Raids a company weighs at a time, how often it looks, the ticks it
/// reckons it loses between two, and the pilots that make a world half as
/// good a target.
pub(crate) const LOOKS: usize = 20;
pub(crate) const RAID_LOOK: u64 = 5;
pub(crate) const PAUSE: f32 = 4.0;
const GUARD: f32 = 10.0;

impl Galaxy {
    /// System `t`'s worth to side `f` (`worth`, as long as it looks ahead).
    pub(crate) fn prize(&self, t: usize, f: usize, own: bool) -> f32 {
        let hold = self.hold_for();
        let ticks = hold.max(if own { 0.0 } else { HORIZON });
        self.worth_over(t, f, own, ticks)
    }

    /// What system `t` has that realm `r`'s people want, if it's after that,
    /// in crystal: what it'd gain with it, held a while. It pays that much
    /// more to attack for it, and it's drawn to it.
    pub(crate) fn wanted(&self, r: u32, t: usize) -> f32 {
        if self.realms[r as usize].arm != Arm::Wants {
            return 0.0;
        }
        if self.realms[r as usize].hoards() {
            return self.crystal_to_win(t, self.realms[r as usize].faction as usize) * SEAM;
        }
        // Cubes: those there, and those it'd make.
        self.cubes_to_win(t, self.hold_for().max(HORIZON)) * CUBE
    }

    /// The crystal side `f` would have of system `t`, taken and held a while:
    /// its vaults', and its mines'.
    fn crystal_to_win(&self, t: usize, f: usize) -> f32 {
        let ticks = self.hold_for().max(HORIZON);
        let mines: f32 = self
            .site_range(t)
            .map(|i| match self.sites[i].kind {
                SiteKind::Mine { crystals } if self.sites[i].owner as usize != f => crystals,
                _ => 0.0,
            })
            .sum();
        let vaults: f32 = self
            .vaults_of(t)
            .iter()
            .filter(|v| v.side as usize != f)
            .map(|v| v.crystals)
            .sum();
        mines * ticks + vaults
    }
}

/// Force sizes a realm thinks of attacking with.
const FORCES: [u32; 6] = [300, 1000, 3000, 8000, 20_000, 60_000];

/// An attack a realm might launch.
#[derive(Clone)]
struct Attack {
    t: usize,
    /// Hulls from each system.
    from: Vec<(usize, u32, f32)>,
    cost: f32,
    score: f32,
}

impl Galaxy {
    /// The realms of side `f` launch their attacks: each, now and then,
    /// the best it can find, with pilots to spare for it.
    pub(crate) fn campaigns(&mut self, f: usize) {
        for r in 0..self.realms.len() {
            let realm = &self.realms[r];
            if realm.faction as usize != f
                || realm.systems == 0
                || (realm.arm == Arm::Smart && !(self.tick + r as u64).is_multiple_of(3))
            {
                continue;
            }
            let (best, rich) = self.best_attack(f, r as u32);
            if let Some(a) = best {
                self.launch(f, r as u32, &a);
            } else {
                // Its own pilots are no match: would mercs' be?
                for t in rich {
                    if self.hire(t, f, r as u32, Plan::default(), 0.0) {
                        break;
                    }
                }
            }
        }
    }

    fn best_attack(&self, f: usize, r: u32) -> (Option<Attack>, Vec<usize>) {
        let realm = &self.realms[r as usize];
        let pilots = realm.pilots as f32;
        let rival = realm.rival;
        // What's spoken for: its fights now, and those it's flying to.
        let (mut coming, mut out) = (Vec::<(u32, u32)>::new(), 0.0f32);
        let mut seen: Vec<u32> = Vec::new();
        for x in self.fleets.iter().filter(|x| x.realm == r) {
            if self.systems[x.to as usize].held[f] == 0 {
                let seats = self.seats_at(x.to as usize, f);
                if let Some(k) = seen.iter().position(|&t| t == x.to) {
                    coming[k].0 += x.hulls;
                } else {
                    seen.push(x.to);
                    coming.push((x.hulls, seats));
                    out += seats as f32;
                }
            }
        }
        let idle = pilots - realm.seats_now - out;
        let keep = match realm.arm {
            Arm::Wants => WANTS_KEEP_BY,
            Arm::Shrewd | Arm::Keen => SHREWD_KEEP_BY,
            Arm::Smart => KEEP_BY,
        };
        let fund = realm.crystals - keep * pilots * realm.pay(&self.rules);
        if idle < self.rules.seats || fund <= 0.0 {
            return (None, Vec::new());
        }
        let mut near: Vec<usize> = Vec::new();
        for &s in self.territory(r as usize) {
            if self.border[s as usize] && self.spare[s as usize][f] > 0 {
                near.extend(self.neighbors(s as usize).map(|(t, _)| t));
            }
        }
        near.sort_unstable();
        near.dedup();
        let seat = self.systems[realm.seat as usize].pos;
        let mut best: Option<Attack> = None;
        let mut rich: Vec<(f32, usize)> = Vec::new();
        for t in near {
            let sys = &self.systems[t];
            if sys.hulls[f] > 0
                || sys.held[f] > 0
                || !(sys.realms[f] == NONE || sys.realms[f] == r)
                || self.on_the_way(t, f).0 > 0.0
                || (0..SIDES).all(|g| sys.held[g] == 0)
            {
                continue;
            }
            let mut prize = self.prize(t, f, false);
            // It'll pay for what it wants, to take it (not to help or hold
            // it: that, it'd do too dearly).
            let wanted = self.wanted(r, t);
            prize += wanted;
            prize += match realm.arm {
                Arm::Shrewd | Arm::Keen => SHREWD_LAND,
                _ => LAND,
            };
            if sys.pos.distance(seat) > self.rules.reach {
                prize *= 0.5;
            }
            rich.push((
                prize * 1e4 / (1e4 + sys.hulls.iter().sum::<u32>() as f32),
                t,
            ));
            let pool: Vec<(usize, u32, f32)> = self
                .neighbors(t)
                .filter(|&(s, _)| self.systems[s].realms[f] == r && self.spare[s][f] > 0)
                .map(|(s, d)| (s, self.spare[s][f], d))
                .collect();
            let all: u32 = pool.iter().map(|p| p.1).sum();
            let scene = self.scene(t, f, r);
            for size in FORCES {
                if size > all {
                    break;
                }
                // The nearest go.
                let (mut left, mut cost, mut from) = (size, 0.0, Vec::new());
                for &(s, n, d) in &pool {
                    let m = n.min(left);
                    if m == 0 {
                        break;
                    }
                    left -= m;
                    cost += m as f32 * d / FTL_RANGE * self.rules.ftl_cost;
                    from.push((s, m, d));
                }
                if size < MIN_SEND || cost > fund {
                    break;
                }
                let own = size as f32;
                let flown = self.would_send(r, t, f, size, &coming) as f32;
                let fc = self.forecast(
                    &scene,
                    &Plan {
                        own,
                        flown,
                        ..Default::default()
                    },
                );
                if fc.share < SURE {
                    continue;
                }
                let score = prize * fc.share - cost - fc.lost * realm.hull_worth;
                // It sticks to a neighbor once it's begun on it.
                let score = if rival != NONE && self.holder(t) == rival {
                    score * GRUDGE
                } else {
                    score
                };
                // Of those worth what they cost, it's after what it wants.
                let score = if score > 0.0 {
                    score * (1.0 + WANT * wanted / prize.max(1.0))
                } else {
                    score
                };
                if score > best.as_ref().map_or(0.0, |b| b.score) {
                    best = Some(Attack {
                        t,
                        from,
                        cost,
                        score,
                    });
                }
            }
        }
        rich.sort_by(|a, b| b.0.total_cmp(&a.0));
        rich.truncate(2);
        (best, rich.into_iter().map(|x| x.1).collect())
    }

    fn launch(&mut self, f: usize, r: u32, a: &Attack) {
        self.realms[r as usize].crystals -= a.cost;
        // Till it's gone, or a better prize comes up, it's the one to beat.
        self.realms[r as usize].rival = self.holder(a.t);
        self.sent += 1;
        // It lands all together.
        let wait = a.from.iter().map(|x| self.flight(x.2)).max().unwrap_or(1);
        let arrives = self.tick + wait;
        for &(s, m, _) in &a.from {
            self.spare[s][f] -= m;
            self.systems[s].hulls[f] -= m;
            self.moves[s][f].left += m;
            self.fleets.push(Fleet {
                to: a.t as u32,
                side: f as u8,
                realm: r,
                hulls: m,
                arrives,
            });
            self.note_incoming(a.t as u32, f as u8, m, arrives);
        }
    }
}

impl Galaxy {
    /// Keen realms (and those after crystal) short of pilots bid for other realms': a little over their
    /// pay, which it then pays all its own, if that's cheaper than training.
    /// A realm matches a bid as it would a ship's; else
    /// those who'd defect do, and go straight to the bidder. They
    /// count toward what it can take on in a tick.
    pub(crate) fn poach(&mut self) {
        for r in &mut self.realms {
            r.poached = 0;
            r.crest = (r.crest * (1.0 - CREST_FADE)).max(r.seats_now);
        }
        let start = self.rng.index(self.realms.len().max(1));
        for i in 0..self.realms.len() {
            let r = (start + i) % self.realms.len();
            if self.realms[r].systems == 0 || !self.realms[r].hires_keenly() {
                continue;
            }
            for _ in 0..ASKS {
                let realm = self.realms[r];
                let budget = realm.crew_budget(&self.rules);
                let open = budget
                    .saturating_sub(realm.pilots)
                    .min(self.rules.train - realm.poached);
                if open == 0 {
                    break;
                }
                let e = self.rng.index(self.realms.len());
                let them = self.realms[e];
                if e == r || them.systems == 0 || them.pilots == 0 {
                    continue;
                }
                let (pay, theirs) = (realm.pay(&self.rules), them.pay(&self.rules));
                let bid = pay.max(theirs * OUTBID);
                // Raising everyone's pay, against training one.
                let dearer = (bid - pay) * (realm.pilots + 1) as f32;
                let spare = realm.crystals - bid * (realm.pilots + open) as f32;
                if dearer > open as f32 * self.rules.train_cost * BID_SHARE || spare < 0.0 {
                    continue;
                }
                let lose = self.rules.defect * self.rules.train_cost;
                if bid - theirs < lose && bid < them.pilot_worth {
                    self.realms[e].wage = bid;
                    continue;
                }
                let n = self.rng.binomial(them.pilots, self.rules.defect).min(open);
                if n > 0 {
                    self.realms[e].pilots -= n;
                    let x = &mut self.realms[r];
                    x.wage = bid;
                    x.pilots += n;
                    x.poached += n;
                    self.books.poached += n as u64;
                }
            }
        }
    }
}

impl Galaxy {
    /// Whether company `co`, idle, looks for a raid this tick: now and then,
    /// and at once as it's done with its last work,
    /// its crew still aboard.
    pub(crate) fn looks_for_raid(&self, co: &super::merc::Company) -> bool {
        (co.idle_since == self.tick) || (self.tick + co.id as u64).is_multiple_of(RAID_LOOK)
    }
}

/// Ways a company thinks of raiding: hulls, and rookies it'd train at
/// most. An unguarded world takes only a few pilots.
pub(crate) const RAIDS: [(u32, u32); 10] = [
    (200, 0),
    (200, 3),
    (300, 0),
    (300, 6),
    (300, 12),
    (1000, 0),
    (1000, 24),
    (1000, u32::MAX),
    (3000, 0),
    (3000, u32::MAX),
];

impl Galaxy {
    /// How open system `s` is to a raid: less the more pilots its realms
    /// have to fly its hulls. A garrison nobody flies is no defense.
    pub(crate) fn soft(&self, s: usize) -> f32 {
        let sys = &self.systems[s];
        let pilots: u32 = (0..super::PEOPLES)
            .filter(|&g| sys.hulls[g] > 0 && sys.realms[g] != NONE)
            .map(|g| self.would_send(sys.realms[g], s, g, sys.hulls[g], &[]))
            .sum();
        let pilots = pilots as f32;
        GUARD / (GUARD + pilots)
    }
}

/// Share of a realm's income a company takes in instalments, the
/// longest it waits for the last, and the least it spreads a bill over.
const INSTALMENT: f32 = 0.3;
const CREDIT: f32 = 120.0;
/// Ticks of a realm's income a company lends against.
pub(crate) const LENDS: f32 = INSTALMENT * CREDIT;
/// A realm keeps this many ticks' payroll by it when it can pay a bill
/// in instalments.
const KEEP_BY: f32 = 10.0;
/// What one after what its people want keeps, launching an attack.
const WANTS_KEEP_BY: f32 = 3.0;
/// And a shrewd one.
const SHREWD_KEEP_BY: f32 = 2.0;
/// How a company's margin moves with each contract, and each time it
/// goes a while without one; and how far.
pub(crate) const MARGIN_UP: f32 = 1.1;
const MARGIN_DOWN: f32 = 0.98;
pub(crate) const MARGINS: (f32, f32) = (0.05, 1.0);

impl Galaxy {
    /// Ticks a company gives realm `r` to pay off `crystals`.
    pub(crate) fn term(&self, r: u32, crystals: f32) -> f32 {
        let income = self.realms[r as usize].income.max(0.01);
        (crystals / (INSTALMENT * income)).clamp(1.0, CREDIT)
    }

    /// What realm `r` pays a company at once of a bill of `bill`, the rest in
    /// instalments: all it can; but a realm keeps its pilots' pay by it.
    pub(crate) fn down_payment(&self, r: u32, bill: f32) -> f32 {
        let realm = &self.realms[r as usize];
        let keep = KEEP_BY * realm.pilots as f32 * realm.pay(&self.rules);
        bill.min((realm.crystals - keep).max(0.0))
    }

    /// Companies long without a contract ask less.
    pub(crate) fn thin_margins(&mut self) {
        let tick = self.tick;
        for co in self.companies.iter_mut().filter(|c| c.contract.is_none()) {
            if tick > co.idle_since && (tick - co.idle_since).is_multiple_of(super::THINK) {
                co.margin = (co.margin * MARGIN_DOWN).max(MARGINS.0.min(co.margin));
            }
        }
    }
}

/// What a generator's worth in a battle, against any other site: it's a seat
/// in every battle on its planet.
const GENERATOR: f32 = 1.5;

impl Galaxy {
    /// Whether realm `r` picks its battles.
    pub(crate) fn chooses(&self, r: u32) -> bool {
        r != NONE
    }

    /// The sites side `f`'s realm, fighting in system `s`, goes for: those
    /// that gain it the most sites, with those it keeps of its own. Its
    /// pilots are split between its battles there, so a battle more helps
    /// only while they're enough, or the enemy's are thinner still. At
    /// least one, if there's any.
    pub(crate) fn picks(&self, s: usize, f: usize) -> Vec<usize> {
        let sys = &self.systems[s];
        let up = self.shields_up(s, f);
        let mut mine_up = [0u8; 4];
        for i in self.site_range(s) {
            let site = &self.sites[i];
            if site.owner as usize == f && site.kind == (SiteKind::Shield { damaged: false }) {
                mine_up[site.planet as usize] += 1;
            }
        }
        // Both sides' pilots, guns and armor, the enemies as one.
        let gear = self.gear(s, f);
        let (hulls, pilots) = (sys.hulls[f] as f32, self.pilots_at(s, f));
        let (guns, plate) = (
            crate::economy::damage_factor(gear),
            crate::economy::armor_factor(gear),
        );
        let (mut foes, mut their_hulls) = (0u32, 0.0f32);
        let (mut their_guns, mut their_plate) = (0.0f32, 0.0f32);
        for g in (0..SIDES).filter(|&g| g != f && sys.hulls[g] > 0) {
            let (h, gear) = (sys.hulls[g] as f32, self.gear(s, g));
            foes += self.pilots_at(s, g);
            their_hulls += h;
            their_guns += h * crate::economy::damage_factor(gear);
            their_plate += h * crate::economy::armor_factor(gear);
        }
        let their_guns = their_guns / their_hulls.max(1.0);
        let their_plate = their_plate / their_hulls.max(1.0);
        // Its own sites they'll go for, shields first; and theirs.
        let worth = |i: usize| match self.sites[i].kind {
            SiteKind::Shield { .. } => GENERATOR,
            _ => 1.0,
        };
        let mut keep = Vec::new();
        let mut take: Vec<(f32, usize)> = Vec::new();
        for i in self.site_range(s) {
            let site = &self.sites[i];
            let planet = site.planet as usize;
            if site.owner as usize != f {
                take.push((worth(i) * if up[planet] > 0 { 0.8 } else { 1.0 }, i));
            } else if mine_up[planet] == 0 || matches!(site.kind, SiteKind::Shield { .. }) {
                keep.push(worth(i));
            }
        }
        take.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let kill = self.rules.kill;
        let (full, short) = (self.seats_in(false), self.seats_in(true));
        // The chance it wins a battle, of `n`, with so many seats each.
        let chance = |n: f32, ours: f32, theirs: f32| {
            let (a, b) = (
                super::roster::per_battle(pilots, n as u32, ours as u32),
                super::roster::per_battle(foes, n as u32, theirs as u32),
            );
            let mut won = 0.0;
            for (x, p) in a {
                for (y, q) in b {
                    won += p
                        * q
                        * match (x, y) {
                            _ if p * q <= 0.0 => 0.0,
                            (0, _) => 0.0,
                            (_, 0) => 1.0,
                            _ => {
                                let kills = kill * x as f32 * guns / their_plate.max(0.1);
                                let dead = kill * y as f32 * their_guns / plate;
                                // (halfway through the tick's battles)
                                super::odds(
                                    (kills, hulls - dead * (n / 2.0).max(1.0)),
                                    (dead, their_hulls - kills * (n / 2.0).max(1.0)),
                                )
                            }
                        };
                }
            }
            won
        };
        let mut best = (f32::MIN, 1);
        let mut open = 0.0;
        let mut shut = 0.0;
        let kept: f32 = keep.iter().sum();
        for (k, &(_, i)) in take.iter().enumerate() {
            if up[self.sites[i].planet as usize] > 0 {
                shut += worth(i);
            } else {
                open += worth(i);
            }
            let n = (k + 1 + keep.len()) as f32;
            let even = chance(n, full, full);
            let under = if shut > 0.0 {
                chance(n, short, full)
            } else {
                0.0
            };
            let all = open * even + shut * under + kept * even;
            if all > best.0 {
                best = (all, k + 1);
            }
        }
        let mut out: Vec<usize> = take.into_iter().take(best.1).map(|x| x.1).collect();
        out.sort_unstable();
        out
    }
}
