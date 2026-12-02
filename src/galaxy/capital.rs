//! Capitals: a realm that plans for its whole people.
//!
//! Two of the four peoples have one, by the galaxy's seed, to see whether it
//! does them good (`--score .. capitals`): the biggest of their realms, till
//! it's gone, and then the biggest again. It takes dues, up to a tenth of what
//! its people's realms mine, and spends them on what its people want
//! (`docs/setting.md`): it pays for its realms' attacks, and has them choose,
//! of those worth making, the worlds that have most of it. It spends on
//! nothing else. A capital's a realm like any other otherwise: it can fall, and
//! its coffers go to the next.

use super::realm::NONE;
use super::{Galaxy, PEOPLES, SiteKind};
use crate::faction::Faction;

/// The most of its income a realm pays in dues.
pub const DUES: f32 = 0.1;
/// Ticks of full dues a capital's coffers hold before it takes none.
const FULL: f32 = 60.0;
/// The most of its coffers a capital pays toward one realm's attack a tick.
const BACKING: f32 = 0.2;
/// How much it's drawn by what its people want, against what an attack gains.
const STEER: f32 = 0.5;

/// A people's capital.
#[derive(Clone, Copy, Debug)]
pub struct Capital {
    pub realm: u32,
    /// Dues not yet spent.
    pub coffers: f32,
    /// What it takes of its realms' income.
    pub rate: f32,
}

impl Galaxy {
    /// Side `f`'s capital, if its people have one and any realm's left.
    pub fn capital(&self, f: usize) -> Option<&Capital> {
        self.capitals.get(f)?.as_ref().filter(|c| c.realm != NONE)
    }

    /// Capitals are seated, and say what dues they'll take.
    pub(crate) fn seat_capitals(&mut self) {
        for f in 0..PEOPLES {
            if !self.has_capital[f] {
                self.capitals[f] = None;
                continue;
            }
            let c = self.capitals[f].unwrap_or(Capital {
                realm: NONE,
                coffers: 0.0,
                rate: DUES,
            });
            let stands = c.realm != NONE && {
                let r = &self.realms[c.realm as usize];
                r.systems > 0 && r.faction as usize == f
            };
            let realm = if stands {
                c.realm
            } else {
                self.living()
                    .filter(|(_, r)| r.faction as usize == f)
                    .max_by_key(|(i, r)| (r.systems, usize::MAX - i))
                    .map_or(NONE, |(i, _)| i as u32)
            };
            let income: f32 = self
                .living()
                .filter(|(_, r)| r.faction as usize == f)
                .map(|(_, r)| r.income.max(0.0))
                .sum();
            let full = (FULL * DUES * income).max(1.0);
            let rate = (DUES * (1.0 - c.coffers / full)).clamp(0.0, DUES);
            self.capitals[f] = Some(Capital { realm, rate, ..c });
        }
    }

    /// How much of what side `f`'s people want world `t` has that isn't
    /// theirs, against the ordinary (1).
    pub(crate) fn lure(&self, f: usize, t: usize) -> f32 {
        let sys = &self.systems[t];
        match Faction::side(f) {
            Faction::Ithessar => sys.starlight / self.ordinary[f],
            Faction::Resonant => {
                let (a, b) = sys.sites;
                let mines: f32 = self.sites[a as usize..b as usize]
                    .iter()
                    .filter(|s| s.owner as usize != f)
                    .map(|s| match s.kind {
                        SiteKind::Mine { crystals } => crystals,
                        _ => 0.0,
                    })
                    .sum();
                let vaults: f32 = self
                    .vaults_of(t)
                    .iter()
                    .filter(|v| v.side as usize != f)
                    .map(|v| v.crystals)
                    .sum();
                (mines * 100.0 + vaults) / self.ordinary[f]
            }
            Faction::Uthenn => self.cubes_to_win(t, 100.0) / self.ordinary[f],
            _ => 1.0,
        }
    }

    /// How much keener side `f`'s capital makes its realms on an attack on
    /// world `t`, of those worth making.
    pub(crate) fn steer(&self, f: usize, t: usize) -> f32 {
        match self.capital(f) {
            Some(_) => self.lure(f, t).max(0.05).powf(STEER),
            None => 1.0,
        }
    }

    /// Two of the peoples, by the galaxy's seed.
    pub(crate) fn draw_capitals(&mut self) {
        let mut rng = crate::rng::Rng::new(self.seed ^ 0xCA_91);
        let a = rng.index(PEOPLES);
        let b = (a + 1 + rng.index(PEOPLES - 1)) % PEOPLES;
        self.has_capital = [false; PEOPLES];
        self.has_capital[a] = true;
        self.has_capital[b] = true;
    }

    /// What's ordinary of each people's want (`lure`), as the war starts.
    pub(crate) fn reckon_ordinary(&mut self) {
        self.ordinary = [1.0; PEOPLES];
        for f in 0..PEOPLES {
            let n = self.systems.len().max(1);
            let all: f32 = (0..n).map(|t| self.lure(f, t)).sum();
            self.ordinary[f] = (all / n as f32).max(1e-3);
        }
    }

    /// What a capital pays toward realm `r`'s attacks this tick: part of its
    /// coffers, only so much for one.
    pub(crate) fn backing(&self, f: usize) -> f32 {
        self.capital(f).map_or(0.0, |c| BACKING * c.coffers)
    }
}
