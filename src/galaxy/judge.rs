//! `--judge <ticks> [seed..]`: does the economy live? What the war and its
//! market come to over a run, and which arms of realms and companies fare
//! best, each galaxy run with the arms handed round so luck evens out.

use super::realm::Arm;
use super::{Galaxy, REGION, Rules, SIDES, SYSTEMS};

const ARMS: usize = Arm::ALL.len();

/// Of the Uthenn's, the share of systems, of cubes controlled, and of the
/// tungsten held, each arm's realms have, %; and the cubes all told.
fn uthenn(g: &Galaxy) -> [[f64; ARMS]; 4] {
    let f = crate::faction::Faction::Uthenn.index();
    let mut out = [[0.0; ARMS]; 4];
    for (s, sys) in g.systems.iter().enumerate() {
        let r = sys.realms[f];
        if r == super::realm::NONE {
            continue;
        }
        let arm = g.realms[r as usize].arm as usize;
        if g.holder(s) == r {
            out[0][arm] += 1.0;
        }
        let vaults = g
            .vaults_of(s)
            .iter()
            .zip(g.stashes_of(s))
            .zip(g.riches_of(s));
        for ((_, x), rich) in vaults.filter(|((v, _), _)| v.side as usize == f && v.realm == r) {
            out[1][arm] += x.cubes as f64;
            out[2][arm] += rich.tungsten as f64;
        }
    }
    out[3] = out[1];
    for k in 0..3 {
        let all = out[k].iter().sum::<f64>().max(1.0);
        out[k] = out[k].map(|x| 100.0 * x / all);
    }
    out
}

/// The share of systems each arm's realms hold, %.
fn holdings(g: &Galaxy) -> [f64; ARMS] {
    let mut held = [0.0; ARMS];
    for (_, r) in g.living() {
        held[r.arm as usize] += r.systems as f64;
    }
    let all = held.iter().sum::<f64>().max(1.0);
    held.map(|x| 100.0 * x / all)
}

fn mid(mut v: Vec<f32>, q: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    if v.is_empty() {
        return 0.0;
    }
    v[((v.len() - 1) as f32 * q) as usize]
}

fn report(g: &Galaxy, last: &super::merc::Books, was: f64, dt: f64) {
    let b = &g.books;
    let live: Vec<_> = g.living().map(|(_, r)| *r).collect();
    let (mut sides, mut seats, mut filled, mut merc) = (0, 0.0, 0.0, 0.0);
    for s in 0..g.systems.len() {
        for f in 0..SIDES {
            if g.fighting(s, f) {
                sides += 1;
                seats += (g.systems[s].hulls[f] as f32)
                    .min(g.rules.seats * g.battles_in(s)[f].max(1) as f32);
                let x = g.firing(s, f) as f32;
                filled += x;
                merc += (g.crewed(s, f).1 as f32).min(x);
            }
        }
    }
    let per = |x: f64, y: f64| (x - y) / dt;
    let hulls: u64 = g
        .systems
        .iter()
        .flat_map(|s| s.hulls)
        .map(u64::from)
        .chain(g.fleets.iter().map(|x| x.hulls as u64))
        .sum();
    println!(
        "  t{:5} war sides {sides:4} taken/t {:.1} hulls {:.2}M lost/t {:.0} hull worth p50/90 {:.2}/{:.2} rate {:.2} | hold {:.0} (lose new/old {:.4}/{:.4}) | realms {} GDP {:.0} vaults {:.0} (p50 {:.1}) share {:?}",
        g.tick,
        g.taken,
        hulls as f64 / 1e6,
        per(g.destroyed, was),
        mid(g.hull_worth.clone(), 0.5),
        mid(g.hull_worth.clone(), 0.9),
        g.hull_rate,
        g.hold_for(),
        g.lose_new,
        g.lose_old,
        live.len(),
        live.iter().map(|r| r.income).sum::<f32>(),
        live.iter().map(|r| r.crystals).sum::<f32>(),
        mid(live.iter().map(|r| r.crystals).collect(), 0.5),
        g.share.map(|s| (s * 100.0).round() as u32),
    );
    println!(
        "         pilots {} worth p50/90 {:.3}/{:.3} pay p50/90 {:.3}/{:.3} seats {seats:.0} filled {:.0}% mercs {:.1}% | mercs aboard {} pool {} employed {:.0}%",
        live.iter().map(|r| r.pilots).sum::<u32>(),
        mid(live.iter().map(|r| r.pilot_worth).collect(), 0.5),
        mid(live.iter().map(|r| r.pilot_worth).collect(), 0.9),
        mid(live.iter().map(|r| r.pay(&g.rules)).collect(), 0.5),
        mid(live.iter().map(|r| r.pay(&g.rules)).collect(), 0.9),
        100.0 * filled / seats.max(1.0),
        100.0 * merc / seats.max(1.0),
        g.companies.iter().map(|c| c.pilots.len()).sum::<usize>(),
        g.pool.len(),
        100.0 * g.employment,
    );
    let owed: f32 = g.debts.iter().map(|d| d.crystals).sum();
    let n = (b.signed - last.signed).max(1) as f64;
    let ct = (b.crew_ticks - last.crew_ticks).max(1.0);
    let cap: f32 = g
        .companies
        .iter()
        .map(|c| c.capital(g.hull_rate))
        .sum::<f32>()
        + owed;
    println!(
        "         companies {} on {} capital {cap:.0} margin p10/50/90 {:.2}/{:.2}/{:.2} | per t: asked {:.0} signed {:.2} refused {:.0} dear {:.0}; per contract: price {:.1} surplus {:.1} wages {:.1} hulls {:.1} flight {:.1}; won {:.0}% | sailing/t {:.1} split {} join {} founded {} profit/t {:.1} raids/t {:.2} won {:.0}% loot/t {:.1} trained/t {:.1} defected/t {:.1} | merc/realm pay {:.3}/{:.3}",
        g.companies.len(),
        g.companies.iter().filter(|c| c.contract.is_some()).count(),
        mid(g.companies.iter().map(|c| c.margin).collect(), 0.1),
        mid(g.companies.iter().map(|c| c.margin).collect(), 0.5),
        mid(g.companies.iter().map(|c| c.margin).collect(), 0.9),
        per(b.asked as f64, last.asked as f64),
        per(b.signed as f64, last.signed as f64),
        per(b.refused as f64, last.refused as f64),
        per(b.dear as f64, last.dear as f64),
        (b.paid_all - last.paid_all) / n,
        (b.surplus - last.surplus) / n,
        (b.wages + b.kill_bonuses - last.wages - last.kill_bonuses) / n,
        (b.bought - last.bought) / n,
        (b.flown - last.flown) / n,
        100.0 * (b.won - last.won) as f64 / n,
        per(b.sailing, last.sailing),
        b.splits,
        b.joins,
        b.founded,
        per(b.profit, last.profit),
        per(b.raids as f64, last.raids as f64),
        100.0 * (b.raids_won - last.raids_won) as f64 / (b.raids - last.raids).max(1) as f64,
        per(b.raided, last.raided),
        per(b.trained as f64, last.trained as f64),
        per(b.defected as f64, last.defected as f64),
        (b.wages + b.kill_bonuses - last.wages - last.kill_bonuses) / ct,
        (b.crew_realm_pay - last.crew_realm_pay) / ct,
    );
}

/// The arms beside each other: what each has, for each system held.
fn arms(g: &Galaxy) {
    for arm in Arm::ALL {
        let (mut n, mut systems, mut vault, mut pilots, mut seats, mut income, mut broke) =
            (0, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0);
        let (mut tier, mut fronts) = (0.0f32, 0.0f32);
        for (_, r) in g.living().filter(|(_, r)| r.arm == arm) {
            n += 1;
            systems += r.systems as f32;
            vault += r.crystals;
            pilots += r.pilots as f32;
            seats += r.seats_now;
            income += r.income;
            tier += r.tier as f32 * r.systems as f32;
            fronts += r.fronts as f32;
            broke += (r.crystals < 2.0 * r.pilots as f32 * r.pay(&g.rules)) as u32;
        }
        let (mut hulls, mut owed) = (0.0f32, 0.0f32);
        for (s, sys) in g.systems.iter().enumerate() {
            for f in 0..super::PEOPLES {
                let r = sys.realms[f];
                if r != super::realm::NONE && g.realms[r as usize].arm == arm {
                    hulls += (sys.hulls[f] - g.crewed(s, f).0) as f32;
                }
            }
        }
        for d in &g.debts {
            if g.realms[d.realm as usize].arm == arm {
                owed += d.crystals;
            }
        }
        let per = systems.max(1.0);
        println!(
            "         {}: realms {n} systems {systems:.0}; a system: vault {:.1} owed {:.1} income {:.2} hulls {:.0} pilots {:.2} seats {:.2} fronts {:.3} tier {:.1}; can't pay 2 ticks {broke}",
            arm.name(),
            vault / per,
            owed / per,
            income / per,
            hulls / per,
            pilots / per,
            seats / per,
            fronts / per,
            tier / per,
        );
    }
}

/// `RULES=name=value,..` changes a rule for a run.
fn tweak(rules: &mut Rules) {
    let Ok(all) = std::env::var("RULES") else {
        return;
    };
    for one in all.split(',') {
        let Some((name, x)) = one.split_once('=') else {
            continue;
        };
        let x: f32 = x.parse().unwrap_or(0.0);
        match name {
            "keep" => rules.keep = x,
            "ftl_speed" => rules.ftl_speed = x,
            "research" => rules.research = x,
            "ftl_cost" => rules.ftl_cost = x,
            "ship_cost" => rules.ship_cost = x,
            "train_cost" => rules.train_cost = x,
            "career" => rules.career = x,
            "ship_upkeep" => rules.ship_upkeep = x,
            "pilot_upkeep" => rules.pilot_upkeep = x,
            "sense" => rules.sense = x,
            "kill_share" => rules.kill_share = x,
            "merc_term" => rules.merc_term = x as u32,
            "kill" => rules.kill = x,
            _ => println!("no rule {name}"),
        }
    }
}

/// How long wars and contracts last.
struct Spans {
    at_war: Vec<u64>,
    on: std::collections::HashMap<(u32, u64), u64>,
    wars: Vec<u64>,
    jobs: Vec<u64>,
}

impl Spans {
    fn of(g: &Galaxy) -> Spans {
        Spans {
            at_war: vec![0; g.systems.len()],
            on: Default::default(),
            wars: Vec::new(),
            jobs: Vec::new(),
        }
    }

    fn watch(&mut self, g: &Galaxy) {
        for (s, n) in self.at_war.iter_mut().enumerate() {
            if g.systems[s].at_war() {
                *n += 1;
            } else if *n > 0 {
                self.wars.push(std::mem::take(n));
            }
        }
        let now: std::collections::HashMap<(u32, u64), u64> = g
            .companies
            .iter()
            .filter_map(|c| {
                let k = c.contract?;
                (k.side as usize != super::RAID && g.tick >= k.arrives)
                    .then_some(((c.id, k.signed), k.arrives))
            })
            .collect();
        for (k, arrived) in &self.on {
            if !now.contains_key(k) {
                self.jobs.push(g.tick - arrived);
            }
        }
        self.on = now;
    }

    fn report(&mut self, g: &Galaxy) {
        let q = |v: &mut Vec<u64>| {
            v.sort();
            [0.25, 0.5, 0.75, 0.9]
                .map(|q| v.get((v.len() as f32 * q) as usize).copied().unwrap_or(0))
        };
        println!(
            "         ticks at 25/50/75/90%: wars {:?}, contracts once landed {:?}; offers {}",
            q(&mut self.wars),
            q(&mut self.jobs),
            g.open_work(1).len(),
        );
        self.wars.clear();
        self.jobs.clear();
    }
}

/// What raids come to.
fn raids(g: &Galaxy, last: &super::merc::Books) {
    let b = &g.books;
    let looks: Vec<u64> = (0..5)
        .map(|i| b.raid_looks[i] - last.raid_looks[i])
        .collect();
    let n = (b.raids - last.raids).max(1) as f64;
    let mut rich: Vec<f32> = (0..g.systems.len())
        .map(|s| g.vaults_of(s).iter().map(|v| v.crystals).sum())
        .collect();
    rich.sort_by(f32::total_cmp);
    let at = |q: f32| rich[((rich.len() - 1) as f32 * q) as usize];
    println!("         hires come to, of expected: {:.2?}", g.hire_trust);
    println!(
        "         raids: looks nowhere/no crew/can't pay/not worth/went {looks:?}; spent {} late {}; each: there {:.0} expected {:.0} took {:.0} hulls {:.0} lost {:.0} ticks {:.1}; crew quoted {:.0} had {:.0}, foes {:.0} then {:.0}, firing {:.0} then {:.0} | system vaults p50/90/99 {:.0}/{:.0}/{:.0}",
        b.raid_spent - last.raid_spent,
        b.raid_late - last.raid_late,
        (b.raid_there - last.raid_there) / n,
        (b.raid_expected - last.raid_expected) / n,
        (b.raided - last.raided) / n,
        (b.raid_hulls - last.raid_hulls) / n,
        (b.raid_lost - last.raid_lost) / n,
        (b.raid_ticks - last.raid_ticks) / n,
        (b.raid_crew[0] - last.raid_crew[0]) / n,
        (b.raid_crew[1] - last.raid_crew[1]) / n,
        (b.raid_foes[0] - last.raid_foes[0]) / n,
        (b.raid_foes[1] - last.raid_foes[1]) / n,
        (b.raid_fire[0] - last.raid_fire[0]) / n,
        (b.raid_fire[1] - last.raid_fire[1]) / n,
        at(0.5),
        at(0.9),
        at(0.99),
    );
}

/// What realm `r` is worth: its crystal, less what it owes, its hulls, and
/// what its mines will turn out for as long as worlds are held.
fn realm_worth(g: &Galaxy, r: u32) -> f64 {
    let mut x = g.realms[r as usize].crystals as f64;
    x -= g
        .debts
        .iter()
        .filter(|d| d.realm == r)
        .map(|d| d.crystals as f64)
        .sum::<f64>();
    let hold = g.hold_for() as f64;
    for (s, sys) in g.systems.iter().enumerate() {
        for f in 0..super::PEOPLES {
            if sys.realms[f] != r {
                continue;
            }
            let own = sys.hulls[f].saturating_sub(g.crewed(s, f).0);
            x += (own as f32 * g.hull_worth[s]) as f64;
            for site in &g.sites[sys.sites.0 as usize..sys.sites.1 as usize] {
                if site.owner as usize == f
                    && let super::SiteKind::Mine { crystals } = site.kind
                {
                    x += crystals as f64 * hold;
                }
            }
        }
    }
    x
}

/// Contracts signed, each replayed without it, under a few dice: what it
/// gained the realm, against what it expected.
pub fn replay(seeds: &[u64]) {
    const DICE: u64 = 3;
    const AFTER: u64 = 60;
    for defend in [false, true] {
        let (mut n, mut gain, mut sq, mut net) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let (mut paid, mut share_with, mut share_without, mut guess) = (0.0, 0.0, 0.0, 0.0);
        for &seed in seeds {
            let mut g = Galaxy::with_size(seed, SYSTEMS, REGION, Rules::default());
            while g.tick < 1500 {
                g.tick_once();
            }
            let mut took = 0;
            for _ in 0..80 {
                if took >= 22 {
                    break;
                }
                let pre = g.clone();
                g.tick_once();
                let Some(k) = g.companies.iter().filter_map(|c| c.contract).find(|k| {
                    k.signed == g.tick && k.side as usize != super::RAID && k.defend == defend
                }) else {
                    continue;
                };
                took += 1;
                let (t, f) = (k.target as usize, k.side as usize);
                let total = (g.systems[t].sites.1 - g.systems[t].sites.0) as f64;
                let held = pre.systems[t].held[f] as f64;
                let got = |g: &Galaxy| {
                    let now = g.systems[t].held[f] as f64;
                    if defend {
                        (now / held.max(1.0)).min(1.0)
                    } else {
                        ((now - held) / (total - held).max(1.0)).max(0.0)
                    }
                };
                let (mut x, mut a_paid) = (0.0, 0.0);
                for dice in 0..DICE {
                    let (mut a, mut b) = (pre.clone(), pre.clone());
                    b.ban = Some((k.realm, k.target));
                    a.tick_once();
                    b.tick_once();
                    a.ban = b.ban;
                    for g in [&mut a, &mut b] {
                        g.rng =
                            crate::rng::Rng::from_state((seed << 20) ^ (g.tick << 4) ^ dice | 1);
                    }
                    for i in 0..AFTER {
                        a.tick_once();
                        b.tick_once();
                        if i == (k.arrives - k.signed) + 29 {
                            share_with += got(&a) / DICE as f64;
                            share_without += got(&b) / DICE as f64;
                        }
                    }
                    x += (realm_worth(&a, k.realm) - realm_worth(&b, k.realm)) / DICE as f64;
                    a_paid += k.upfront as f64 / DICE as f64;
                }
                n += 1.0;
                gain += x;
                sq += x * x;
                net += k.net as f64;
                paid += a_paid;
                guess += (k.expected / k.worth.max(1e-3)) as f64;
            }
        }
        let n = n.max(1.0);
        let se = ((sq / n - (gain / n).powi(2)).max(0.0) / n).sqrt();
        println!(
            "REPLAY {}: {n} contracts; expected to gain {:+.1}, gained {:+.1} (se {se:.1}); up front {:.1}; share of the world expected {:.2}, got {:.2}, without {:.2}",
            if defend { "defenses" } else { "attacks" },
            net / n,
            gain / n,
            paid / n,
            guess / n,
            share_with / n,
            share_without / n,
        );
    }
}

pub fn run(ticks: u64, seeds: &[u64], arms: bool) {
    let mut moved: Vec<[f64; ARMS]> = Vec::new();
    let mut theirs: Vec<[[f64; ARMS]; 4]> = Vec::new();
    for &seed in seeds {
        // (as often each, of two arms or three)
        let turns = if arms { 12 } else { 1 };
        let mut sum = [0.0; ARMS];
        let mut cubes = [[0.0; ARMS]; 4];
        for turn in 0..turns {
            let mut rules = Rules::default();
            tweak(&mut rules);
            if std::env::var("NONE").is_ok() {
                rules.companies = 0;
            }
            println!("seed {seed} turn {turn}");
            let mut g = Galaxy::with_size(seed, SYSTEMS, REGION, rules);
            // The same galaxy, the arms handed round: what's luck in who's
            // which evens out then.
            for r in &mut g.realms {
                let arms = Arm::of(r.faction as usize);
                let at = arms.iter().position(|&a| a == r.arm).unwrap_or(0);
                r.arm = arms[(at + turn) % arms.len()];
            }
            let t0 = std::time::Instant::now();
            let (mut last, mut was, mut at) = (g.books, 0.0, 0);
            let mut spans = Spans::of(&g);
            g.step();
            let start = holdings(&g);
            let began = uthenn(&g);
            while g.tick < ticks {
                g.tick_once();
                spans.watch(&g);
                if g.tick >= at + ticks / 8 {
                    report(&g, &last, was, (g.tick - at) as f64);
                    raids(&g, &last);
                    self::arms(&g);
                    spans.report(&g);
                    println!(
                        "         holdings {:.1?}; Uthenn arms' systems {:.1?}, cubes {:.1?}, tungsten {:.1?}",
                        holdings(&g),
                        uthenn(&g)[0],
                        uthenn(&g)[1],
                        uthenn(&g)[2]
                    );
                    let of = |k: usize| g.books.trade[k] - last.trade[k];
                    let n = of(0).max(1.0);
                    let [loot, paid, out, wages, sail] = [1, 2, 3, 4, 5].map(|k| of(k) / n);
                    println!(
                        "         companies, each a tick: loot {loot:.2} contracts {paid:.2}, less setting out {out:.2} wages {wages:.2} sailing {sail:.2} upkeep {:.2}: {:+.2}",
                        g.rules.ship_upkeep,
                        loot + paid - out - wages - sail - g.rules.ship_upkeep as f64,
                    );
                    (last, was, at) = (g.books, g.destroyed, g.tick);
                }
            }
            let end = holdings(&g);
            let ended = uthenn(&g);
            for k in 0..4 {
                for a in 0..ARMS {
                    cubes[k][a] += ended[k][a] / turns as f64;
                }
            }
            let made: f64 = g.stashes.iter().map(|x| x.cubes as f64).sum();
            println!(
                "  cubes everywhere {:.2} M, the Uthenn's {:.2} M",
                made / 1e6,
                ended[3].iter().sum::<f64>() / 1e6
            );
            println!(
                "  Uthenn systems {:.1?} from {:.1?}, cubes {:.1?} M, tungsten {:.1?} from {:.1?}",
                ended[0],
                began[0],
                ended[3].map(|x| x / 1e6),
                ended[2],
                began[2]
            );
            for a in 0..ARMS {
                sum[a] += (end[a] - start[a]) / turns as f64;
            }
            println!(
                "  arms {:+.2?} points; {:.1} ms a tick",
                std::array::from_fn::<_, ARMS, _>(|a| end[a] - start[a]),
                t0.elapsed().as_secs_f64() * 1e3 / g.tick as f64
            );
        }
        moved.push(sum);
        theirs.push(cubes);
    }
    if arms {
        let stat = |v: &[f64]| {
            let n = v.len().max(1) as f64;
            let mean = v.iter().sum::<f64>() / n;
            let var = v.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
            (mean, (var / n).sqrt())
        };
        for arm in Arm::ALL {
            let v: Vec<f64> = moved.iter().map(|m| m[arm as usize]).collect();
            let (mean, se) = stat(&v);
            println!(
                "ARMS {}: {mean:+.2} points (se {se:.2}) {v:.2?}",
                arm.name()
            );
            for (k, what) in ["systems", "cubes", "tungsten"].into_iter().enumerate() {
                let v: Vec<f64> = theirs.iter().map(|m| m[k][arm as usize]).collect();
                let (mean, se) = stat(&v);
                println!(
                    "ARMS Uthenn {}: {mean:.1}% of their {what} (se {se:.1})",
                    arm.name()
                );
            }
        }
    }
}

const WHYS: [&str; 8] = ["", "adds nothing even free", "dearer than it's worth", "company can't fund it", "realm's credit short", "wants twice its money", "over half its purse", "hired"];

/// Who misprices: offers turned down, why, and a sample forced and replayed.
pub fn pricing(seeds: &[u64]) {
    const AFTER: u64 = 90;
    const DICE: u64 = 3;
    let mut all: Vec<super::merc::Look> = Vec::new();
    let mut rows: Vec<(super::merc::Look, f64, f64, f64, f64)> = Vec::new();
    for &seed in seeds {
        let mut g = Galaxy::with_size(seed, SYSTEMS, REGION, Rules::default());
        let mut rng = crate::rng::Rng::new(seed ^ 77);
        while g.tick < 700 {
            let study = g.tick >= 60 && g.tick % 6 == 0;
            if !study { g.tick_once(); continue; }
            let pre = g.clone();
            g.probe = Some(Vec::new());
            g.tick_once();
            let looks = g.probe.take().unwrap();
            all.extend(&looks);
            // Two each of those a price could have made, or that were near it.
            let idx: Vec<usize> = (0..looks.len()).filter(|&i| looks[i].defend && looks[i].why != 7).collect();
            if idx.is_empty() { continue; }
            for _ in 0..2 {
                let l = looks[idx[rng.index(idx.len())]];
                let (mut worth, mut charged, mut profit, mut sites) = (0.0, 0.0, 0.0, 0.0);
                let mut ok = true;
                for dice in 0..DICE {
                    let (mut a, mut b) = (pre.clone(), pre.clone());
                    a.force = Some(l);
                    b.ban = Some((l.r, l.t));
                    let id = pre.companies.get(l.company).map(|c| c.id);
                    a.tick_once();
                    b.tick_once();
                    if a.force.is_some() { ok = false; break; }
                    a.ban = b.ban;
                    // (what it lent itself to fund the job)
                    let lent = 0.0f64;
                    let signed = a.companies.iter().find(|c| Some(c.id) == id).and_then(|c| c.contract);
                    let Some(k) = signed else { ok = false; break; };
                    let mut bill = (k.upfront + k.billed) as f64;
                    for g in [&mut a, &mut b] {
                        g.rng = crate::rng::Rng::from_state((seed << 20) ^ (g.tick << 4) ^ dice | 1);
                    }
                    for _ in 0..AFTER {
                        a.tick_once();
                        b.tick_once();
                        if let Some(n) = a.companies.iter().find(|c| Some(c.id) == id).and_then(|c| c.contract)
                            && n.signed == k.signed && n.target == k.target { bill = (n.upfront + n.billed) as f64; }
                    }
                    let hold = pre.hold_for().max(100.0) as f64;
                    worth += (worth_at(&a, l.r, hold, &pre) - worth_at(&b, l.r, hold, &pre)) / DICE as f64;
                    charged += bill / DICE as f64;
                    sites += (a.systems[l.t as usize].held[l.f as usize] as f64 - b.systems[l.t as usize].held[l.f as usize] as f64) / DICE as f64;
                    let cap = |g: &Galaxy| {
                        let owed: f64 = g.debts.iter().filter(|d| Some(d.company) == id).map(|d| d.crystals as f64).sum();
                        g.companies.iter().find(|c| Some(c.id) == id).map_or(0.0, |c| c.capital(g.hull_rate) as f64) + owed
                    };
                    let co = &pre.companies[l.company];
                    let topped = ((l.hulls_cost + l.wages - co.crystals) as f64).max(0.0);
                    profit += (cap(&a) - cap(&b) - topped - lent) / DICE as f64;
                }
                if ok { rows.push((l, worth, charged, profit, sites)); }
            }
            eprintln!("seed {seed} t{} replays {}", g.tick, rows.len());
        }
    }
    let pass = |l: &super::merc::Look, land: f32, times: f32| {
        let gain = l.gain + (l.gain / l.worth.max(1e-3)).clamp(0.0, 1.0) * land;
        gain - l.price > times * l.price
    };
    let at: Vec<_> = all.iter().filter(|l| !l.defend).collect();
    for land in [0.0, 300.0] { for times in [0.0, 1.0] {
        let n = at.iter().filter(|l| pass(l, land, times) && l.why != 3 && l.why != 4).count();
        println!("ATTACK offers worth it with ground at {land}, net over {times} x price: {n} of {}", at.len());
    } }
    for defend in [false, true] {
        let some: Vec<_> = all.iter().filter(|l| l.defend == defend).collect();
        println!("{}: {} looks with an offer", if defend { "DEFENSES" } else { "ATTACKS" }, some.len());
        for w in 1..8u8 {
            let v: Vec<_> = some.iter().filter(|l| l.why == w).collect();
            let m = |h: &dyn Fn(&super::merc::Look) -> f32| mid(v.iter().map(|l| h(l)).collect(), 0.5);
            println!("  {:24} {:6} ({:4.1}%) median: worth {:.1} without {:.1} gain {:.2} free gain {:.2} price {:.1} (wages {:.1} up front {:.1} margin {:.2}) fly {:.0} ticks {:.0} crew {:.0} purse {:.0}",
                WHYS[w as usize], v.len(), 100.0 * v.len() as f64 / some.len().max(1) as f64, m(&|l| l.worth), m(&|l| l.base), m(&|l| l.gain), m(&|l| l.free), m(&|l| l.price), m(&|l| l.wages), m(&|l| l.hulls_cost), m(&|l| l.margin), m(&|l| l.fly), m(&|l| l.ticks), m(&|l| l.crew as f32), m(&|l| l.purse));
        }
        let r: Vec<_> = rows.iter().filter(|x| x.0.defend == defend).collect();
        let n = r.len().max(1) as f64;
        let mean = |h: &dyn Fn(&(super::merc::Look, f64, f64, f64, f64)) -> f64| {
            let m = r.iter().map(|x| h(x)).sum::<f64>() / n;
            let v = r.iter().map(|x| (h(x) - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
            (m, (v / n).sqrt())
        };
        let p = |name: &str, h: &dyn Fn(&(super::merc::Look, f64, f64, f64, f64)) -> f64| { let (m, se) = mean(h); println!("  REPLAY {name}: {m:+.2} (se {se:.2})"); };
        println!("  {} forced", r.len());
        p("realm expected to gain, before paying", &|x| x.0.gain as f64);
        p("realm gained, before paying", &|x| x.1 + x.2);
        p("quoted price", &|x| x.0.price as f64);
        p("charged", &|x| x.2);
        p("realm's net", &|x| x.1);
        p("company's profit", &|x| x.3);
        p("company's real cost (charged - profit)", &|x| x.2 - x.3);
        p("both together", &|x| x.1 + x.3);
        p("sites of its world held at the end, hired less not", &|x| x.4);
        for w in 1..7u8 { let v: Vec<_> = r.iter().filter(|x| x.0.why == w).collect(); if v.len() > 0 { let k = v.len() as f64; println!("   {}: {} expected {:.1} gained {:.1} charged {:.1} sites {:+.2}", WHYS[w as usize], v.len(), v.iter().map(|x| x.0.gain as f64).sum::<f64>() / k, v.iter().map(|x| x.1 + x.2).sum::<f64>() / k, v.iter().map(|x| x.2).sum::<f64>() / k, v.iter().map(|x| x.4).sum::<f64>() / k); } }
    }
}

/// `realm_worth`, mines and hulls at set values.
fn worth_at(g: &Galaxy, r: u32, hold: f64, pre: &Galaxy) -> f64 {
    let mut x = g.realms[r as usize].crystals as f64;
    x -= g.debts.iter().filter(|d| d.realm == r).map(|d| d.crystals as f64).sum::<f64>();
    for (s, sys) in g.systems.iter().enumerate() {
        for f in 0..super::PEOPLES {
            if sys.realms[f] != r { continue; }
            let own = sys.hulls[f].saturating_sub(g.crewed(s, f).0);
            x += (own as f32 * pre.hull_worth[s]) as f64;
            for site in &g.sites[sys.sites.0 as usize..sys.sites.1 as usize] {
                if site.owner as usize == f && let super::SiteKind::Mine { crystals } = site.kind {
                    x += crystals as f64 * hold;
                }
            }
        }
    }
    x
}
