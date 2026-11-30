//! Who flies where: a tick's pilots dealt into its battles' seats, played
//! or simmed alike.
//!
//! A pilot is a whole pilot, in one seat of one battle a tick. A seat with
//! no pilot is empty. A side fires with the pilots in its seats, its kills
//! are theirs, and its losses are the hulls they fly. A side with nobody in
//! a battle isn't in it: its hulls there neither fire nor are shot at. A
//! site only changes hands in a battle, whether or not anyone's there to
//! hold it.
//!
//! A realm's pilots go to its fights by its hulls there (`Galaxy::allot`),
//! then to any with a seat still open. In a system, a side's pilots, its
//! realm's and its mercs', are dealt to its battles in turn
//! (`Galaxy::deal`). The battle you play keeps the pilots it began with:
//! they fly nowhere else that tick.

use std::collections::BTreeMap;

use super::realm::NONE;
use super::{Galaxy, SIDES, battle};
use crate::economy::{armor_factor, damage_factor};

/// A side's pilots in one battle, each in a seat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Crew {
    /// The realm's (they're all alike).
    pub realm: u32,
    /// Mercs: (`Company::id`, `Pilot::id`).
    pub mercs: Vec<(u32, u32)>,
    /// The realm's pilots standing by, in no seat anywhere: they take over
    /// from mercs whose company is out of hulls.
    pub reserve: u32,
}

impl Crew {
    pub fn seats(&self) -> usize {
        self.realm as usize + self.mercs.len()
    }

    /// How many of them are company `id`'s.
    pub fn of(&self, id: u32) -> usize {
        self.mercs.iter().filter(|m| m.0 == id).count()
    }

    /// Keep to `seats`.
    pub fn fit(&mut self, seats: usize) {
        while self.seats() > seats {
            if self.realm > 0 {
                self.realm -= 1;
            } else {
                self.mercs.pop();
            }
        }
    }

    /// Make room for you, aboard company `id`, which brings `hulls`: one of
    /// its own pilots gives up the seat, else another's.
    pub fn seat_you(&mut self, id: u32, hulls: usize, seats: usize) {
        if self.of(id) < hulls && self.seats() < seats {
            return;
        }
        if let Some(i) = self.mercs.iter().rposition(|m| m.0 == id) {
            self.mercs.remove(i);
        } else if self.seats() >= seats {
            self.fit(seats.saturating_sub(1));
        }
    }
}

/// One of a realm's fights: where, for which side, its own hulls there, its
/// mercs' pilots, and its side's seats.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Front {
    s: usize,
    f: usize,
    own: u32,
    mercs: u32,
    seats: u32,
}

/// How many of `pilots` go to each of `fronts`.
fn send_out(pilots: u32, fronts: &[Front]) -> Vec<u32> {
    let all: u64 = fronts.iter().map(|x| x.own as u64).sum();
    let slots: Vec<(u32, u32)> = fronts
        .iter()
        .map(|x| {
            let due = (pilots as u64 * x.own as u64).div_ceil(all.max(1)) as u32;
            let most = realm_seats(due.min(x.own), x.mercs, x.seats);
            // (all that'd find a seat, if the mercs leave any)
            let most = most.max(x.seats.saturating_sub(x.mercs));
            (x.own, most.min(x.own))
        })
        .collect();
    share_out(pilots, &slots)
}

/// Each site fought over, and each side's crew there.
pub type Crews = BTreeMap<usize, [Crew; SIDES]>;

/// Deal `have` out by weight, whole, none past its `most`: by largest
/// remainder, and what's left over in turn. `slots`: (weight, most).
fn share_out(have: u32, slots: &[(u32, u32)]) -> Vec<u32> {
    let total: u64 = slots.iter().map(|s| s.0 as u64).sum();
    let mut out = vec![0u32; slots.len()];
    if total == 0 || have == 0 {
        return out;
    }
    let part = |i: usize| have as u64 * slots[i].0 as u64;
    for i in 0..slots.len() {
        out[i] = (part(i) / total) as u32;
    }
    let mut order: Vec<usize> = (0..slots.len()).collect();
    order.sort_unstable_by_key(|&i| (std::cmp::Reverse(part(i) % total), i));
    let short = have - out.iter().sum::<u32>();
    for &i in order.iter().take(short as usize) {
        out[i] += 1;
    }
    for i in 0..slots.len() {
        out[i] = out[i].min(slots[i].1);
    }
    let mut left = have - out.iter().sum::<u32>();
    while left > 0 {
        let before = left;
        for &i in &order {
            if left > 0 && out[i] < slots[i].1 {
                out[i] += 1;
                left -= 1;
            }
        }
        if left == before {
            break;
        }
    }
    out
}

impl Galaxy {
    /// The battles in system `s` this tick: each site fought over, with the
    /// sides in it, its attackers and then its holder.
    pub(crate) fn fights(&self, s: usize) -> Vec<(usize, Vec<usize>)> {
        let mut at: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let present = self.present(s);
        let held = self.systems[s].held;
        let foreign = |f: usize| (0..SIDES).any(|g| g != f && held[g] > 0);
        for f in (0..SIDES).filter(|&f| present[f] && foreign(f)) {
            for t in self.targets(s, f) {
                at.entry(t).or_default().push(f);
            }
        }
        for (&t, sides) in &mut at {
            sides.push(self.sites[t].owner as usize);
        }
        at.into_iter().collect()
    }

    /// The seats side `f` has in the battle for site `t` in system `s`.
    pub(crate) fn seats_for(&self, s: usize, t: usize, f: usize) -> u32 {
        self.seats_in(self.under_shield(s, Some(t), f)) as u32
    }

    /// Side `f`'s seats in all its battles in `s`.
    fn seats_open(&self, s: usize, f: usize, fights: &[(usize, Vec<usize>)]) -> u32 {
        fights
            .iter()
            .filter(|x| x.1.contains(&f))
            .map(|x| self.seats_for(s, x.0, f))
            .sum()
    }

    /// Send each realm's pilots to its fights, whole: by its hulls in each,
    /// no more than there are seats for (shared with its mercs, by pilots),
    /// and any left over to seats still open. Those in the `played` battle
    /// are in it already.
    pub(crate) fn allot(&mut self, played: Option<&battle::Battle>) {
        self.allotted.clear();
        self.reserves.clear();
        self.fronts.clear();
        let mut at: BTreeMap<u32, Vec<Front>> = BTreeMap::new();
        for s in 0..self.systems.len() {
            let mut fights = self.fights(s);
            if fights.is_empty() {
                continue;
            }
            if let Some(b) = played.filter(|b| b.system == s) {
                fights.retain(|x| Some(x.0) != b.site);
            }
            for f in 0..SIDES {
                let r = self.systems[s].realms[f];
                if r == NONE
                    || self.systems[s].hulls[f] == 0
                    || !fights.iter().any(|x| x.1.contains(&f))
                {
                    continue;
                }
                let (mercs, crewed) = self.crewed(s, f);
                let own = self.systems[s].hulls[f] - mercs;
                let seats = self.seats_open(s, f, &fights);
                at.entry(r).or_default().push(Front {
                    s,
                    f,
                    own,
                    mercs: crewed,
                    seats,
                });
            }
        }
        for (r, fights) in at {
            let mut pilots = self.realms[r as usize].pilots;
            if let Some(b) = played {
                for (team, &f) in b.sides.iter().enumerate() {
                    if self.systems[b.system].realms[f] == r {
                        pilots = pilots.saturating_sub(b.crews[team].realm + b.crews[team].reserve);
                    }
                }
            }
            let sent = send_out(pilots, &fights);
            // Those with no seat stand by where there are mercs to take over from.
            let spare = pilots - sent.iter().sum::<u32>();
            let slots: Vec<(u32, u32)> = fights
                .iter()
                .zip(&sent)
                .map(|(x, n)| (x.mercs, x.mercs.min(x.seats).min(x.own - n)))
                .collect();
            for ((x, n), by) in fights.iter().zip(&sent).zip(share_out(spare, &slots)) {
                self.allotted.insert((x.s, x.f), *n);
                self.reserves.insert((x.s, x.f), by);
            }
            self.fronts.insert(r, fights);
        }
    }

    /// The pilots realm `r` would send to system `s` for side `f`, with `own`
    /// hulls of its own there, and fights to come besides (hulls, seats):
    /// as `allot` would.
    pub(crate) fn would_send(
        &self,
        r: u32,
        s: usize,
        f: usize,
        own: u32,
        besides: &[(u32, u32)],
    ) -> u32 {
        if self.realms[r as usize].pilots == 0 || own == 0 {
            return 0;
        }
        let (a, b) = self.systems[s].sites;
        let seats = (b - a) * self.rules.seats as u32;
        let known = self.fronts.get(&r).map_or(&[][..], |x| &x[..]);
        let mut fronts: Vec<Front> = known
            .iter()
            .copied()
            .filter(|x| (x.s, x.f) != (s, f))
            .collect();
        let front = |s, own, seats| Front {
            s,
            f,
            own,
            mercs: 0,
            seats,
        };
        fronts.extend(
            besides
                .iter()
                .map(|&(own, seats)| front(usize::MAX, own, seats)),
        );
        fronts.push(front(s, own, seats));
        let sent = send_out(self.realms[r as usize].pilots, &fronts);
        sent.last().copied().unwrap_or(0)
    }

    /// Side `f`'s pilots in system `s`, its realm's and its mercs': those
    /// sent there this tick, or that would be.
    pub(crate) fn pilots_at(&self, s: usize, f: usize) -> u32 {
        let (mercs, crewed) = self.crewed(s, f);
        let own = self.systems[s].hulls[f] - mercs;
        crewed
            + match (self.systems[s].realms[f], self.allotted.get(&(s, f))) {
                (NONE, _) => own,
                (r, Some(&n)) => n.min(own).min(self.realms[r as usize].pilots),
                (r, None) => self.would_send(r, s, f, own, &[]),
            }
    }

    /// Realm `r`'s pilots sent nowhere this tick.
    fn unsent(&self, r: u32) -> u32 {
        let sent: u32 = self.fronts.get(&r).map_or(0, |x| {
            x.iter()
                .flat_map(|x| {
                    let at = (x.s, x.f);
                    [self.allotted.get(&at), self.reserves.get(&at)]
                })
                .flatten()
                .sum()
        });
        self.realms[r as usize].pilots.saturating_sub(sent)
    }

    /// Each side's crew in each of `fights` in system `s`. Whoever's in the
    /// `played` battle flies nowhere else.
    pub(crate) fn deal(
        &self,
        s: usize,
        fights: &[(usize, Vec<usize>)],
        played: Option<&battle::Battle>,
    ) -> Crews {
        let mut out: Crews = fights.iter().map(|x| (x.0, Default::default())).collect();
        for f in 0..SIDES {
            let battles: Vec<(usize, u32)> = fights
                .iter()
                .filter(|x| x.1.contains(&f))
                .map(|x| (x.0, self.seats_for(s, x.0, f)))
                .collect();
            let seats: u32 = battles.iter().map(|b| b.1).sum();
            if seats == 0 || self.systems[s].hulls[f] == 0 {
                continue;
            }
            let busy = played
                .filter(|b| b.system == s)
                .and_then(|b| b.sides.iter().position(|&x| x == f).map(|k| &b.crews[k]));
            // Its mercs, company by company, the best of each first.
            let hulls = self.systems[s].hulls[f];
            let mut field = 0;
            let mut ships: Vec<Vec<(u32, u32)>> = Vec::new();
            for c in &self.companies {
                if let Some(k) = c.contract
                    && k.target as usize == s
                    && k.side as usize == f
                {
                    let n = k.field.min(hulls - field);
                    field += n;
                    let free = c
                        .pilots
                        .iter()
                        .map(|p| (c.id, p.id))
                        .filter(|p| busy.is_none_or(|b| !b.mercs.contains(p)));
                    ships.push(free.take(n as usize).collect());
                }
            }
            let mercs: u32 = ships.iter().map(|x| x.len() as u32).sum();
            let own = hulls - field;
            let realm = match self.systems[s].realms[f] {
                NONE => realm_seats(own, mercs, seats),
                r => {
                    let most = self.realms[r as usize].pilots;
                    match self.allotted.get(&(s, f)) {
                        Some(&n) => n.min(most),
                        // (not one of the tick's fights: whoever's in none)
                        None => realm_seats(self.unsent(r).min(own), mercs, seats),
                    }
                }
            };
            let realm = realm.min(own).min(seats);
            // Who sits, in the order they're dealt: the realm's and each
            // ship's spread through it.
            let mut line: Vec<(f32, Option<(u32, u32)>)> = Vec::new();
            let spread = |k: usize, n: usize| (k as f32 + 0.5) / n as f32;
            for k in 0..realm as usize {
                line.push((spread(k, realm as usize), None));
            }
            let room = (seats - realm).min(mercs);
            let slots: Vec<(u32, u32)> = ships
                .iter()
                .map(|x| (x.len() as u32, x.len() as u32))
                .collect();
            for (ship, n) in ships.iter().zip(share_out(room, &slots)) {
                for (k, &p) in ship.iter().take(n as usize).enumerate() {
                    line.push((spread(k, n as usize), Some(p)));
                }
            }
            line.sort_by(|a, b| a.0.total_cmp(&b.0));
            // How many to each battle: one to each with a seat left, round and
            // round, from a different one each tick.
            let from = self.tick as usize % battles.len();
            let mut counts = vec![0u32; battles.len()];
            let mut left = line.len().min(seats as usize);
            while left > 0 {
                for k in 0..battles.len() {
                    let k = (from + k) % battles.len();
                    if left > 0 && counts[k] < battles[k].1 {
                        counts[k] += 1;
                        left -= 1;
                    }
                }
            }
            // And who, so each has its share of the realm's and of each ship's.
            let mut line = line.into_iter();
            for (&(t, _), &n) in battles.iter().zip(&counts) {
                let crew = &mut out.get_mut(&t).expect("a battle")[f];
                for (_, who) in line.by_ref().take(n as usize) {
                    match who {
                        None => crew.realm += 1,
                        Some(p) => crew.mercs.push(p),
                    }
                }
            }
            // And those standing by, to the battles with mercs in them.
            let slots: Vec<(u32, u32)> = battles
                .iter()
                .map(|b| out[&b.0][f].mercs.len() as u32)
                .map(|n| (n, n))
                .collect();
            let by = self.reserves.get(&(s, f)).copied().unwrap_or(0);
            for (b, n) in battles.iter().zip(share_out(by, &slots)) {
                out.get_mut(&b.0).expect("a battle")[f].reserve = n;
            }
        }
        out
    }

    /// Each side's crew in the battle for site `t` in system `s`: as dealt
    /// for the tick, or as they would be now.
    pub(crate) fn crews_at(&self, s: usize, t: usize) -> [Crew; SIDES] {
        match &self.dealt {
            Some((at, crews)) if *at == s => crews.get(&t).cloned().unwrap_or_default(),
            _ => self
                .deal(s, &self.fights(s), None)
                .remove(&t)
                .unwrap_or_default(),
        }
    }

    /// What a side's crew fires with, and its armor, in system `s`: each
    /// pilot by the gear they fly.
    pub(crate) fn crew_gear(
        &self,
        s: usize,
        f: usize,
        crew: &Crew,
    ) -> Vec<(u8, Option<(u32, u32)>)> {
        let tier = match self.systems[s].realms[f] {
            NONE => 0,
            r => self.realms[r as usize].tier,
        };
        let mut out = vec![(tier, None); crew.realm as usize];
        for &(id, p) in &crew.mercs {
            let rank = self
                .company(id)
                .and_then(|c| self.companies[c].pilots.iter().find(|x| x.id == p))
                .map_or(0.0, |x| x.rank);
            out.push((rank.round() as u8, Some((id, p))));
        }
        out
    }

    /// A crew's fire.
    pub(crate) fn crew_fire(&self, s: usize, f: usize, crew: &Crew) -> f32 {
        let gear = self.crew_gear(s, f, crew);
        gear.iter().map(|g| damage_factor(g.0)).sum()
    }

    /// A crew's gear level, on average, and armor.
    pub(crate) fn crew_level(&self, s: usize, f: usize, crew: &Crew) -> u8 {
        let gear = self.crew_gear(s, f, crew);
        let n = gear.len().max(1) as f32;
        (gear.iter().map(|g| g.0 as f32).sum::<f32>() / n).round() as u8
    }

    pub(crate) fn crew_armor(&self, s: usize, f: usize, crew: &Crew) -> f32 {
        armor_factor(self.crew_level(s, f, crew))
    }

    /// Side `f`'s hulls in system `s`: each company's (`Company::id`, hulls),
    /// and the realm's.
    fn hulls_of(&self, s: usize, f: usize) -> (Vec<(u32, u32)>, u32) {
        let mut hulls = self.systems[s].hulls[f];
        let mut fields = Vec::new();
        for c in &self.companies {
            if let Some(k) = c.contract
                && k.target as usize == s
                && k.side as usize == f
            {
                let n = k.field.min(hulls);
                hulls -= n;
                fields.push((c.id, n));
            }
        }
        (fields, hulls)
    }

    /// A crew as it is with the hulls there are now: a tank is a pilot in a
    /// hull, a merc's in their company's. A merc whose company has none for
    /// them is done, and one of the realm's standing by takes the seat, if
    /// any is.
    pub(crate) fn mount(&self, s: usize, f: usize, crew: &mut Crew) {
        let (fields, realm) = self.hulls_of(s, f);
        for (id, n) in fields {
            while crew.of(id) as u32 > n {
                let i = crew.mercs.iter().rposition(|m| m.0 == id).expect("theirs");
                crew.mercs.remove(i);
                if crew.reserve > 0 {
                    crew.reserve -= 1;
                    crew.realm += 1;
                }
            }
        }
        crew.realm = crew.realm.min(realm);
        crew.reserve = crew.reserve.min(realm - crew.realm);
    }

    /// Side `f`'s tanks in a battle in system `s`, and its hulls left to come
    /// back in: its crew's (`mount`ed).
    pub(crate) fn field(&self, s: usize, f: usize, crew: &Crew, luck: f32) -> Side {
        let (mut fields, realm) = self.hulls_of(s, f);
        for x in &mut fields {
            x.1 -= crew.of(x.0) as u32;
        }
        let tier = match self.systems[s].realms[f] {
            NONE => 0,
            r => self.realms[r as usize].tier,
        };
        let gear = self.crew_gear(s, f, crew).into_iter();
        Side {
            f,
            luck,
            tier,
            tanks: gear.map(|(level, who)| Tank { level, who }).collect(),
            fields,
            realm: realm - crew.realm,
            reserve: crew.reserve,
            kills: 0,
            lost: Default::default(),
        }
    }
}

/// A pilot in a hull: the level of their gear, and which merc they are
/// (`Company::id`, `Pilot::id`), if one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tank {
    pub level: u8,
    pub who: Option<(u32, u32)>,
}

/// A side in a simmed battle.
#[derive(Clone, Debug)]
pub(crate) struct Side {
    pub f: usize,
    pub luck: f32,
    tier: u8,
    pub tanks: Vec<Tank>,
    /// Hulls not in play: each company's, and the realm's.
    fields: Vec<(u32, u32)>,
    realm: u32,
    /// The realm's pilots standing by.
    reserve: u32,
    pub kills: u32,
    /// Hulls lost: the realm's, and each company's.
    pub lost: (u32, Vec<(u32, u32)>),
}

impl Side {
    /// Tank `j` is destroyed, its hull lost. Its pilot takes the next: a
    /// merc their company's, and with none left they're done, and one of the
    /// realm's standing by takes the seat, if there is one and a hull for
    /// them. Else it's empty.
    pub(crate) fn remount(&mut self, j: usize) {
        match self.tanks[j].who {
            Some((id, _)) => {
                match self.lost.1.iter_mut().find(|x| x.0 == id) {
                    Some(x) => x.1 += 1,
                    None => self.lost.1.push((id, 1)),
                }
                if let Some(x) = self.fields.iter_mut().find(|x| x.0 == id && x.1 > 0) {
                    x.1 -= 1;
                    return;
                }
                if self.reserve > 0 && self.realm > 0 {
                    self.reserve -= 1;
                    self.realm -= 1;
                    self.tanks[j] = Tank {
                        level: self.tier,
                        who: None,
                    };
                    return;
                }
            }
            None => {
                self.lost.0 += 1;
                if self.realm > 0 {
                    self.realm -= 1;
                    return;
                }
            }
        }
        self.tanks.swap_remove(j);
    }
}

/// Of a side's `seats`, its realm's, with so many of its `pilots` and
/// `mercs` to fill them: all that'd sit, or their share of the pilots, and
/// at least one.
fn realm_seats(pilots: u32, mercs: u32, seats: u32) -> u32 {
    if pilots + mercs <= seats || pilots == 0 {
        return pilots;
    }
    let share = seats as f32 * pilots as f32 / (pilots + mercs) as f32;
    (share.round() as u32)
        .max(1)
        .min(pilots)
        .max(seats.saturating_sub(mercs).min(pilots))
        .min(seats)
}

/// How `pilots` are dealt to `n` battles of `seats` each: (pilots in it, the
/// share of the battles with so many).
pub(crate) fn per_battle(pilots: u32, n: u32, seats: u32) -> [(u32, f32); 2] {
    let n = n.max(1);
    let more = (pilots % n) as f32 / n as f32;
    let least = pilots / n;
    [
        (least.min(seats), 1.0 - more),
        ((least + 1).min(seats), more),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pilots_are_shared_out_whole() {
        // #903's: six pilots, four fights.
        let slots = [(92, 60), (84, 60), (54, 60), (36, 60)];
        assert_eq!(share_out(6, &slots).iter().sum::<u32>(), 6);
        // None idle while there's a seat.
        assert_eq!(share_out(10, &[(1000, 3), (1, 60)]), vec![3, 7]);
        assert_eq!(share_out(10, &[(1000, 3), (1, 2)]), vec![3, 2]);
        assert_eq!(share_out(0, &slots), vec![0; 4]);
        assert_eq!(share_out(5, &[]), Vec::<u32>::new());
    }

    /// Every pilot is in one seat of one battle, and no battle has more than
    /// its seats, all through a war.
    #[test]
    fn a_pilot_is_in_one_seat() {
        let mut g = Galaxy::warmed_hired(7);
        g.step();
        let mut realm = BTreeMap::<u32, u32>::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut seated = 0;
        for s in 0..g.systems.len() {
            let fights = g.fights(s);
            for (t, crews) in g.deal(s, &fights, None) {
                for (f, c) in crews.iter().enumerate() {
                    assert!(c.seats() as u32 <= g.seats_for(s, t, f));
                    seated += c.seats();
                    if g.systems[s].realms[f] != NONE {
                        *realm.entry(g.systems[s].realms[f]).or_default() += c.realm;
                    }
                    for &p in &c.mercs {
                        assert!(seen.insert(p), "{p:?} is in two seats");
                    }
                }
            }
        }
        for (r, n) in realm {
            assert!(n <= g.realms[r as usize].pilots, "realm {r} seats {n}");
        }
        assert!(seated > 0);
    }

    /// A played battle has a tank for each pilot dealt to it, each flown by
    /// a different one, and they fly nowhere else that tick.
    #[test]
    fn played_battles_seat_the_same_pilots() {
        let mut g = Galaxy::warmed_hired(7);
        // (somebody to fight everywhere)
        for r in &mut g.realms {
            r.pilots += 100;
        }
        g.allot(None);
        let mut n = 0;
        let mut tried = 0;
        for c in 0..g.companies.len() {
            let Some(k) = g.companies[c].contract else {
                continue;
            };
            let (s, f) = (k.target as usize, k.side as usize);
            if k.field == 0 || tried > 10 {
                continue;
            }
            g.crew = Some(g.companies[c].id);
            g.stay_on();
            // (one with somebody to fight)
            let found = g.commits(s, f).into_iter().find_map(|t| {
                let crews = g.crews_at(s, t);
                let e = (0..SIDES).find(|&e| e != f && crews[e].seats() > 0)?;
                Some((t, e, crews))
            });
            let Some((t, e, crews)) = found else {
                continue;
            };
            let mut map = crate::map::Map::reservoir(0);
            map.factions = [f, e].map(crate::faction::Faction::side).to_vec();
            let mut m = crate::combat::Match::new(map, 0, 11, 21);
            let Some(b) = battle::deploy_at(&g, &mut m, s, t) else {
                continue;
            };
            tried += 1;
            assert_eq!(m.seats(1), crews[e].seats());
            assert_eq!(m.seats(0), b.crews[0].seats() + 1, "and you");
            assert!(m.seats(0) as u32 <= g.seats_for(s, t, f));
            let mut who: Vec<_> = b.pilots.iter().map(|p| (p.1, p.2)).collect();
            assert_eq!(
                who.len(),
                b.crews.iter().map(|c| c.mercs.len()).sum::<usize>()
            );
            who.sort();
            who.dedup();
            assert_eq!(who.len(), b.pilots.len(), "one pilot, two tanks");
            // The rest of the tick's battles.
            let mut g = g.clone();
            g.allot(Some(&b));
            let mut fights = g.fights(s);
            fights.retain(|x| x.0 != t);
            for crews in g.deal(s, &fights, Some(&b)).values() {
                for p in crews.iter().flat_map(|c| &c.mercs) {
                    assert!(!who.contains(p), "{p:?} is in your battle too");
                }
            }
            n += 1;
        }
        assert!(n > 0, "no battles to play");
    }

    /// Kills are the crew's and nobody else's, and losses come off the
    /// companies flying, never past their hulls.
    #[test]
    fn kills_and_losses_are_the_crews() {
        let mut g = Galaxy::warmed_hired(7);
        let (mut scrapped, mut lost) = (0, 0);
        for _ in 0..60 {
            if scrapped > 0 && lost > 0 {
                break;
            }
            g.step();
            for s in 0..g.systems.len() {
                for (t, sides) in g.fights(s) {
                    let crews = g.crews_at(s, t);
                    let o = g.sim(s, t, &sides);
                    for &(id, p, ..) in &o.scrap {
                        scrapped += 1;
                        assert!(crews.iter().any(|c| c.mercs.contains(&(id, p))));
                    }
                    for f in 0..SIDES {
                        let all = o.lost[f].0 + o.lost[f].1.iter().map(|x| x.1).sum::<u32>();
                        lost += all;
                        if crews[f].seats() == 0 {
                            assert_eq!(all, 0, "nobody there to lose one");
                        }
                        for &(id, n) in &o.lost[f].1 {
                            let c = &g.companies[g.company(id).unwrap()];
                            let k = c.contract.unwrap();
                            assert!(n <= k.field && k.target as usize == s);
                            assert!(crews[f].of(id) > 0);
                        }
                    }
                }
            }
        }
        assert!(scrapped > 0 && lost > 0, "{scrapped} {lost}");
    }

    #[test]
    fn pilots_are_dealt_whole_to_battles() {
        assert_eq!(per_battle(1, 10, 6), [(0, 0.9), (1, 0.1)]);
        assert_eq!(per_battle(100, 2, 6)[0], (6, 1.0));
        assert_eq!(per_battle(0, 3, 6), [(0, 1.0), (1, 0.0)]);
    }

    /// A company out of hulls partway through a battle is out of it: it
    /// fires no more, unless there's a realm pilot to take over.
    #[test]
    fn a_tank_is_a_pilot_in_a_hull() {
        let merc = |p| Tank {
            level: 5,
            who: Some((1, p)),
        };
        let mut x = Side {
            f: 0,
            luck: 1.0,
            tier: 9,
            tanks: vec![merc(1), merc(2), merc(3)],
            fields: vec![(1, 1)],
            realm: 50,
            reserve: 1,
            kills: 0,
            lost: Default::default(),
        };
        // The company's last hull.
        x.remount(0);
        assert_eq!(x.tanks.len(), 3);
        // The realm's one pilot takes over.
        x.remount(1);
        assert_eq!(x.tanks.len(), 3);
        assert_eq!((x.tanks[1].level, x.tanks[1].who), (9, None));
        // Nobody else does, with hulls or not.
        x.remount(0);
        assert_eq!(x.tanks.len(), 2);
        assert_eq!(x.lost, (0, vec![(1, 3)]));
        assert_eq!((x.realm, x.reserve), (49, 0));
    }
}
