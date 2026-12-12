//! Bot move selection.

use dicegame::engine::random::gen_range;

use crate::game::{Difficulty, Game, Persona, MAX_DICE, MAX_PLAYERS, MAX_TEAMS};

// exact probability that `a` dice roll a strictly higher sum than `d` dice
fn win_chance(a: u32, d: u32) -> f32 {
    fn dist(n: u32) -> Vec<f64> {
        let mut v = vec![1.0f64];
        for _ in 0..n {
            let mut nv = vec![0.0; v.len() + 6];
            for (s, p) in v.iter().enumerate() {
                for f in 1..=6usize {
                    nv[s + f] += p / 6.0;
                }
            }
            v = nv;
        }
        v
    }
    let da = dist(a);
    let dd = dist(d);
    let mut p = 0.0;
    for (sa, pa) in da.iter().enumerate() {
        for (sd, pd) in dd.iter().enumerate() {
            if sa > sd {
                p += pa * pd;
            }
        }
    }
    p as f32
}

// exact odds, precomputed once: the AI reads these like a player reads
// the % hints
pub(crate) fn win_chance_cached(a: u32, d: u32) -> f32 {
    static T: std::sync::OnceLock<[[f32; 9]; 9]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[0.0f32; 9]; 9];
        for (a, row) in t.iter_mut().enumerate().skip(1) {
            for (d, cell) in row.iter_mut().enumerate().skip(1) {
                *cell = win_chance(a as u32, d as u32);
            }
        }
        t
    })[a.clamp(1, 8) as usize][d.clamp(1, 8) as usize]
}

impl Game {
    // Pick the AI's next attack based on its personality and the difficulty.
    // Easy and Normal score attacks by odds and temperament; Hard evaluates
    // the board after each possible outcome (hard_attack below).
    pub(crate) fn best_ai_attack(&self) -> Option<(usize, usize)> {
        if self.difficulty == Difficulty::Hard {
            return self.hard_attack();
        }
        let cur = self.current;
        let persona = self.personas[cur];

        // easy bots lose their nerve and end their turn early often
        if self.difficulty == Difficulty::Easy && gen_range(0.0f32, 1.0) < 0.55 {
            return None;
        }

        // a saturated board must never stall: with every stack full (or a
        // reserve overflowing) the bot attacks even at even odds
        let stuck = self.reserve[cur] >= 8
            || (0..self.terrs.len())
                .all(|t| self.terrs[t].owner != cur || self.terrs[t].dice == MAX_DICE);

        // who is currently winning (for the schemer and the shared instinct):
        // in team mode the threat is the strongest enemy TEAM, so weaker
        // teams naturally gang up on whoever is running away with the game
        let mut counts = [0usize; MAX_PLAYERS];
        for t in &self.terrs {
            counts[t.owner] += 1;
        }
        let mut leader: Option<usize> = None;
        let mut lead_team: Option<usize> = None;
        let threat;
        if self.teams.on {
            let mut size = [0usize; MAX_TEAMS];
            for (p, &count) in counts.iter().enumerate().take(self.players) {
                size[self.team_of(p) % MAX_TEAMS] += count;
            }
            let my = self.team_of(cur) % MAX_TEAMS;
            lead_team = (0..MAX_TEAMS)
                .filter(|&t| t != my && size[t] > 0)
                .max_by_key(|&t| size[t]);
            threat = lead_team
                .map(|t| size[t] as f32 / self.terrs.len() as f32)
                .unwrap_or(0.0);
        } else {
            leader = (0..self.players)
                .filter(|&p| p != cur && counts[p] > 0)
                .max_by_key(|&p| counts[p]);
            threat = leader
                .map(|p| counts[p] as f32 / self.terrs.len() as f32)
                .unwrap_or(0.0);
        }
        // is this owner part of the leading side?
        let is_lead = |o: usize| {
            if self.teams.on {
                lead_team == Some(self.team_of(o))
            } else {
                leader == Some(o)
            }
        };
        // how strongly this bot coordinates against a runaway leader
        let coord = if self.difficulty == Difficulty::Easy {
            0.15
        } else {
            1.0
        };

        let mut best: Option<(f32, usize, usize)> = None;
        for a in 0..self.terrs.len() {
            let ta = &self.terrs[a];
            if ta.owner != cur || ta.dice < 2 {
                continue;
            }
            for &d in &ta.neighbors {
                let td = &self.terrs[d];
                // bots never turn on their own team, whatever the settings say
                if self.is_ally(cur, td.owner) {
                    continue;
                }
                // decide on the exact win probability, not a crude dice gap
                let p = win_chance_cached(ta.dice, td.dice);
                let mut need: f32 = if self.difficulty == Difficulty::Easy {
                    0.65
                } else {
                    0.50
                };
                need += match persona {
                    Persona::Aggressive => -0.06,
                    Persona::Defensive => 0.08,
                    _ => 0.0,
                };
                if stuck {
                    need = need.min(0.42); // full stacks accept even odds
                }
                if p < need {
                    continue;
                }
                // when one player is running away with the game, stop wearing
                // each other down and turn on the leader instead
                if threat > 0.45
                    && !is_lead(td.owner)
                    && p < 0.60
                    && !stuck
                    && self.difficulty != Difficulty::Easy
                {
                    continue;
                }
                let mut score = (p - 0.5) * 120.0 + ta.dice as f32;
                if threat > 0.34 {
                    if is_lead(td.owner) {
                        score += (threat - 0.3) * 90.0 * coord;
                    } else {
                        score -= (threat - 0.3) * 60.0 * coord;
                    }
                }
                if self.difficulty != Difficulty::Easy {
                    // prefer attacking from positions with friendly backup
                    let backup = ta
                        .neighbors
                        .iter()
                        .filter(|&&n| self.terrs[n].owner == cur)
                        .count();
                    score += backup as f32 * 1.5;
                }
                if self.difficulty == Difficulty::Easy {
                    score += gen_range(0.0f32, 40.0); // sloppy target choice
                }
                match persona {
                    Persona::Aggressive => score += 4.0,
                    Persona::Defensive => score += (p - 0.5) * 60.0,
                    Persona::Greedy => {
                        let friends = td
                            .neighbors
                            .iter()
                            .filter(|&&n| self.terrs[n].owner == cur)
                            .count();
                        score += friends as f32 * 6.0;
                    }
                    Persona::Balancer => {
                        if is_lead(td.owner) {
                            score += 15.0;
                        }
                    }
                    Persona::Chaotic => score += gen_range(0.0f32, 18.0),
                }
                if best.is_none_or(|b| score > b.0) {
                    best = Some((score, a, d));
                }
            }
        }
        best.map(|(_, a, d)| (a, d))
    }
}

// Hard bots weigh each attack by what the board is worth to them after a
// win and after a loss, against what it is worth now. Same dice, same
// information and the same reinforcement rule as everyone else.
struct HardW {
    region: f32, // per territory in the largest region (= dice per turn)
    terr: f32,   // per territory owned
    dice: f32,   // per die on own land
    risk: f32,   // expected losses to the strongest adjacent enemy stack
    main: f32,   // extra worth of a territory inside the largest region
    enemy: f32,  // per territory an enemy's largest region shrinks by
    thresh: f32, // minimum expected gain to keep attacking
}

// tuned with the headless simulator (1 Hard vs 5 Normal, DW_SIM)
const HARD: HardW = HardW {
    region: 1.5,
    terr: 0.5,
    dice: 0.6,
    risk: 1.0,
    main: 1.0,
    enemy: 0.3,
    thresh: 0.0,
};

// A generated map has at most 72 regions before holes are removed.
// Represent hypothetical ownership with one bit per land so every outcome
// can reuse the same adjacency and attack masks without cloning a board.
struct SearchBoard<'a> {
    game: &'a Game,
    adjacent: Vec<u128>,
    owned: [u128; MAX_PLAYERS],
    attackers: u128,
}

// Visit lands in index order: this preserves floating-point summation and
// the original tie break for equally large regions.
fn lands(mut bits: u128) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let i = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(i)
    })
}

impl<'a> SearchBoard<'a> {
    fn new(game: &'a Game) -> Self {
        assert!(game.terrs.len() <= u128::BITS as usize);
        let mut owned = [0u128; MAX_PLAYERS];
        let mut attackers = 0;
        let mut adjacent = Vec::with_capacity(game.terrs.len());
        for (i, t) in game.terrs.iter().enumerate() {
            owned[t.owner] |= 1 << i;
            if t.dice >= 2 && !game.is_ally(game.current, t.owner) {
                attackers |= 1 << i;
            }
            adjacent.push(t.neighbors.iter().fold(0, |mask, &n| mask | (1 << n)));
        }
        Self {
            game,
            adjacent,
            owned,
            attackers,
        }
    }

    fn region(&self, p: usize, own: u128) -> u128 {
        let mut available = own;
        if self.game.teams.on && self.game.teams.bridge {
            for q in 0..self.game.players {
                if q != p && self.game.same_team(p, q) {
                    available |= self.owned[q];
                }
            }
        }
        let mut best = 0u128;
        while available & own != 0 {
            let start = (available & own).trailing_zeros();
            let mut pending = 1u128 << start;
            let mut component = pending;
            available &= !pending;
            while pending != 0 {
                let t = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                let next = self.adjacent[t] & available;
                available &= !next;
                pending |= next;
                component |= next;
            }
            let mine = component & own;
            if mine.count_ones() > best.count_ones() {
                best = mine;
            }
        }
        best
    }

    // Only the source and (on a win) target change their dice. The
    // strongest remaining enemy stack gives the maximum win probability.
    fn value(&self, own: u128, main: u128, dice: &[u32]) -> f32 {
        let w = &HARD;
        let enemies = self.attackers & !own;
        let mut dsum = 0;
        let mut risk = 0.0;
        for t in lands(own) {
            dsum += dice[t];
            let strongest = lands(self.adjacent[t] & enemies).map(|e| dice[e]).max();
            if let Some(enemy) = strongest {
                let worth =
                    1.0 + if main & (1 << t) != 0 { w.main } else { 0.0 } + 0.1 * dice[t] as f32;
                risk += win_chance_cached(enemy, dice[t]) * worth;
            }
        }
        w.region * main.count_ones() as f32
            + w.terr * own.count_ones() as f32
            + w.dice * dsum as f32
            - w.risk * risk
    }
}

impl Game {
    fn hard_attack(&self) -> Option<(usize, usize)> {
        let me = self.current;
        let w = &HARD;
        let board = SearchBoard::new(self);
        let own = board.owned[me];
        let main = board.region(me, own);
        let mut dice: Vec<_> = self.terrs.iter().map(|t| t.dice).collect();
        let stuck = self.reserve[me] >= 8 || lands(own).all(|t| dice[t] == MAX_DICE);
        let need = w.thresh
            + match self.personas[me] {
                Persona::Aggressive => -0.15,
                Persona::Defensive => 0.15,
                _ => 0.0,
            };
        let now = board.value(own, main, &dice);
        let total = dice.len() as f32;
        // A loss depends only on the source. Region changes depend only
        // on the target, even when several stacks could attack it.
        let mut original = [None; MAX_PLAYERS];
        let mut captures = vec![None; dice.len()];
        let mut best: Option<(f32, usize, usize)> = None;
        for a in lands(own) {
            let da = dice[a];
            if da < 2 {
                continue;
            }
            let mut loss = None;
            dice[a] = 1;
            for &d in &self.terrs[a].neighbors {
                let def = self.terrs[d].owner;
                if self.is_ally(me, def) {
                    continue;
                }
                let dd = dice[d];
                let p = win_chance_cached(da, dd);
                if p < 0.25 {
                    continue;
                }
                let lose = *loss.get_or_insert_with(|| board.value(own, main, &dice));
                let won = own | (1 << d);
                let (region, bonus) = *captures[d].get_or_insert_with(|| {
                    let theirs = board.owned[def];
                    let before = *original[def]
                        .get_or_insert_with(|| board.region(def, theirs).count_ones());
                    let after = board.region(def, theirs & !(1 << d)).count_ones();
                    let share = theirs.count_ones() as f32 / total;
                    (
                        board.region(me, won),
                        w.enemy * (before - after) as f32 * (0.5 + 2.0 * share),
                    )
                });
                dice[d] = da - 1;
                let win = board.value(won, region, &dice) + bonus;
                dice[d] = dd;
                let gain = p * win + (1.0 - p) * lose - now;
                let ok = gain > need || (stuck && p >= 0.42);
                if ok && best.is_none_or(|b| gain > b.0) {
                    best = Some((gain, a, d));
                }
            }
            dice[a] = da;
        }
        best.map(|(_, a, d)| (a, d))
    }
}

#[cfg(test)]
mod tests {
    use crate::board::gen_map;
    use crate::game::{TeamCfg, HUMAN};
    use crate::testutil::{mk_game, GLOBALS};
    use crate::theme::apply_local_colors;

    use super::*;

    #[test]
    fn search_regions_match_the_rules_before_and_after_captures() {
        let _g = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        for cfg in [
            TeamCfg::default(),
            crate::testutil::TEAMS_FF,
            TeamCfg {
                bridge: true,
                ..crate::testutil::TEAMS_FF
            },
        ] {
            let mut g = crate::board::gen_map_with(
                31337,
                3,
                1,
                Difficulty::Hard,
                cfg,
                crate::board::MapOpts::from_code("l-c").unwrap(),
            );
            assert!(g.terrs.len() > 64);
            for p in 0..g.players {
                for i in 0..g.terrs.len() {
                    let old = g.terrs[i].owner;
                    if g.is_ally(p, old) {
                        continue;
                    }
                    let b = SearchBoard::new(&g);
                    let gained = b.region(p, b.owned[p] | (1 << i));
                    let lost = b.region(old, b.owned[old] & !(1 << i));
                    g.terrs[i].owner = p;
                    assert_eq!(gained.count_ones(), g.largest_region(p));
                    assert_eq!(lost.count_ones(), g.largest_region(old));
                    g.terrs[i].owner = old;
                }
            }
        }
    }

    #[test]
    fn search_breaks_region_ties_in_territory_order() {
        let g = mk_game(&[1, 1, 0, 1, 1], &[(0, 4), (1, 3)], 2, TeamCfg::default());
        let board = SearchBoard::new(&g);
        assert_eq!(board.region(1, board.owned[1]), 0b10001);
    }

    #[test]
    fn saturated_bot_never_stalls() {
        let _g = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = mk_game(&[1, 0], &[(0, 1)], 2, TeamCfg::default());
        g.current = 1;
        g.personas[1] = Persona::Defensive; // the most hesitant temperament
        for t in g.terrs.iter_mut() {
            t.dice = MAX_DICE;
        }
        assert_eq!(g.best_ai_attack(), Some((0, 1)));
    }

    #[test]
    fn hard_attack_choices_do_not_depend_on_human_seats() {
        let _g = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = mk_game(&[2, 1, 0], &[(0, 1), (0, 2)], 3, TeamCfg::default());
        g.current = 2;
        g.difficulty = Difficulty::Hard;
        g.personas[2] = Persona::Defensive;
        g.terrs[0].dice = 3;
        let one_human = g.best_ai_attack();
        g.humans = 2;
        assert_eq!(one_human, g.best_ai_attack());
        assert_eq!(one_human, Some((0, 1)));
    }

    // the strongest verification: a passive human who only stacks dice must
    // still be ground down — bots may never deadlock a saturated board
    #[test]
    fn bots_always_finish_the_game() {
        let _g = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        apply_local_colors(0);
        for difficulty in [Difficulty::Normal, Difficulty::Hard] {
            let mut g = gen_map(31337, 4, 1, difficulty, TeamCfg::default());
            for _ in 0..30_000 {
                if g.over.is_some() {
                    break;
                }
                if g.current == HUMAN {
                    g.end_turn(); // the human never attacks, only hoards
                } else if let Some((a, d)) = g.best_ai_attack() {
                    g.begin_attack(a, d);
                    let b = g.battle.take().unwrap();
                    g.apply_battle(b);
                } else {
                    g.end_turn();
                }
            }
            assert!(g.over.is_some(), "the bots stalled out the game");
        }
    }
}
