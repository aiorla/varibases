//! Checks tables against the rules: what they say of a position has to follow
//! from what they say of those a move later, by shakmaty's moves. A win of so
//! many moves comes down to a game's end that way, a move at a time. Outcomes
//! alone wouldn't, so they are held against the lengths. Only where a win is
//! long enough for the 50-move rule, they are held against those a move later.
//! The half-moves up to a capture or pawn's move go down as lengths do. They tell
//! of each win and loss whether the rule draws it, and so outcomes are held against
//! them too.

use std::fmt::Debug;
use std::path::Path;

use shakmaty::fen::Fen;
use shakmaty::variant::VariantPosition;
use shakmaty::{Bitboard, EnPassantMode, MoveList, Position};

use crate::make::grid::{Place, sets, setup};
use crate::reader::{Counts, Dtw, Group, Kind, Leaders, Wdl, file_name};
use crate::rules::Game;
use crate::tables::{LATE, Tables, Told, better, path};
use crate::threads::each;

/// Checks these tables of a game in a folder, on so many threads: that their
/// bytes are those that were written, and `most` positions from all over with
/// each side to move, or all if there are fewer. Those that a table can't tell
/// are passed over: where every move is a capture, where the side to move could
/// take the king, and in `dtz` where the game is a draw. Gives how many it
/// compared.
pub fn check(
    game: Game,
    dir: &Path,
    own: &[(Counts, Kind)],
    most: usize,
    threads: usize,
) -> Result<usize, String> {
    let tables = Tables::open(game, dir)?;
    let mut checked = 0;
    for result in each(threads, own, |own| table(&tables, own, most)) {
        checked += result?;
    }
    Ok(checked)
}

/// A step that goes all over a table, back and forth, and comes to every
/// position before it comes to one again: they have no factor in common.
fn step(positions: usize) -> usize {
    let first = (positions as f64 * 0.618_033_988_75) as usize;
    let apart = |&step: &usize| {
        let (mut one, mut two) = (positions, step);
        while two > 0 {
            (one, two) = (two, one % two);
        }
        one == 1
    };
    (first..).find(apart).expect("a step")
}

fn table(tables: &Tables, own: &(Counts, Kind), most: usize) -> Result<usize, String> {
    let (counts, kind) = own;
    let own = tables.get(counts, *kind)?;
    if !own.is_whole() {
        let path = path(tables.game, tables.dir(), counts, *kind);
        return Err(format!("{} is damaged", path.display()));
    }
    let name = file_name(tables.game.word(), counts, *kind);
    let mut checked = 0;
    let mut groups = Group::all(counts);
    groups.sort_by_key(|group| !group.is_pawns());
    let ways = |own: &Group| sets(*own, &own.board().collect::<Vec<_>>());
    let mut sets: Vec<Vec<Bitboard>> = groups.iter().map(ways).collect();
    let kept = Leaders::of(groups[0]).kept.iter();
    sets[0] = kept.map(|&way| sets[0][way as usize]).collect();
    let positions = sets.iter().map(Vec::len).product();
    for to_move in 0..if counts[0] == counts[1] { 1 } else { 2 } {
        let step = step(positions);
        for i in 0..positions.min(most) {
            let mut left = (i as u128 * step as u128 % positions as u128) as usize;
            let (mut place, mut taken) = (Place::default(), Bitboard::EMPTY);
            let mut apart = true;
            for (own, sets) in groups.iter().zip(&sets).rev() {
                let set = sets[left % sets.len()];
                left /= sets.len();
                apart &= taken.is_disjoint(set);
                taken |= set;
                place[usize::from(own.side)][usize::from(own.kind)] = set;
            }
            if !apart {
                continue;
            }
            let pos = tables.game.position(setup(&place, to_move));
            let Some(pos) = pos.map_err(|error| format!("{name}: {error}"))? else {
                continue;
            };
            let moves = pos.legal_moves();
            let looked_up = tables.looked_up(&moves);
            if !moves.is_empty() && looked_up.len() == moves.len() {
                continue;
            }
            // What the table says of a game that has ended is checked too.
            let wrong = match kind {
                Kind::Dtw => {
                    let expected = match tables.game.ended(&pos, &moves) {
                        Some(length) => length,
                        None => tables.best(&pos, &moves)?,
                    };
                    differ(tables.tell(&pos, &moves)?, expected, "moves say")
                }
                Kind::Wdl => {
                    let told: Wdl = tables.tell(&pos, &moves)?;
                    let length: Dtw = tables.tell(&pos, &moves)?;
                    if tables.game.is_long(length) {
                        differ(told, by_rule(tables, &pos, &moves, told)?, "moves say")
                    } else {
                        differ(told, Wdl::of_length(length), "length says")
                    }
                }
                Kind::Dtz => {
                    let outcome: Wdl = tables.tell(&pos, &moves)?;
                    if outcome == Wdl::Draw {
                        continue;
                    }
                    let lost = outcome < Wdl::Draw;
                    let mut by_moves = Vec::new();
                    for &m in &moves {
                        let mut after = pos.clone();
                        after.play_unchecked(m);
                        if lost || tables.look::<Wdl>(&after)? == Wdl::Loss {
                            by_moves.push(tables.half_moves_by(m, &after)?);
                        }
                    }
                    let by_moves = by_moves.into_iter();
                    let expected = match lost {
                        // A game that has ended needs no more half-moves.
                        _ if moves.is_empty() => 0,
                        true => by_moves.max().expect("a move"),
                        // One that wins may only lead to a draw by the rule.
                        false => by_moves.min().unwrap_or(LATE),
                    };
                    let told = tables.half_moves(&pos)?.expect("not a draw");
                    differ(told, expected, "moves say")
                }
            };
            if let Some(wrong) = wrong {
                let fen = Fen::from_position(&pos, EnPassantMode::Legal);
                return Err(format!("{name}: {wrong} for {fen}"));
            }
            checked += 1;
        }
    }
    Ok(checked)
}

/// The outcome of a position whose win or loss takes more than 100 half-moves, by
/// those a move later. After a capture or a pawn's move these count as they are.
/// After another move, a win or loss that takes 100 half-moves from there comes
/// too late. The tables don't tell which ones do, and so `told` may be either.
fn by_rule(
    tables: &Tables,
    pos: &VariantPosition,
    moves: &MoveList,
    told: Wdl,
) -> Result<Wdl, String> {
    let all = moves.iter().copied();
    let (anew, others): (MoveList, MoveList) = all.partition(|m| m.is_zeroing());
    let anew: Wdl = tables.best(pos, &anew)?;
    let best = tables.best(pos, &others)?;
    let late = match best {
        Wdl::Win => Wdl::CursedWin,
        Wdl::Loss if !others.is_empty() => Wdl::BlessedLoss,
        _ => best,
    };
    let [late, best] = [late, best].map(|outcome| better(anew, outcome));
    Ok(if told == late { late } else { best })
}

/// What is wrong, if a table tells something else than it should.
fn differ<T: PartialEq + Debug>(told: T, expected: T, by: &str) -> Option<String> {
    (told != expected).then(|| format!("{told:?}, but its {by} {expected:?},"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::make;
    use crate::pack::{Packer, file};
    use crate::reader::{Table, counts};
    use crate::unpack::unpack;

    /// A table of any kind that is wrong about one position is found out, though
    /// its checksum is right, and so is one whose bytes have changed.
    #[test]
    fn a_wrong_table_is_found_out() {
        let dir = std::env::temp_dir().join(format!("check-tables-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (game, ending) = (Game::Antichess, counts("KvR").unwrap());
        make(game, &dir, vec![ending], 1).unwrap();
        // The king to move loses on c3 to the rook on a1, and the rook to move wins
        // on c3 against the king on a1, which no lost position leads to.
        let places = [(1 << 18, 1), (1, 1 << 18)]
            .map(|(king, rook)| [[0, 0, 0, 0, 0, king], [0, 0, 0, rook, 0, 0]]);
        // A wrong table, its side to move, what it says if not the next value, the
        // table that shows it, and by what.
        for (kind, wrong, value, shown, by) in [
            (Kind::Dtw, 0, None, Kind::Dtw, "its moves say"),
            (Kind::Dtw, 1, None, Kind::Dtw, "its moves say"),
            (Kind::Wdl, 0, None, Kind::Wdl, "its length says"),
            (Kind::Wdl, 1, None, Kind::Wdl, "its length says"),
            (Kind::Wdl, 1, Some(3), Kind::Dtz, "its moves say"),
            (Kind::Dtz, 0, None, Kind::Dtz, "its moves say"),
        ] {
            let path = path(game, &dir, &ending, kind);
            let sound = std::fs::read(&path).unwrap();
            let table = Table::open(&sound).unwrap();
            let sides = table.sides.iter().enumerate().map(|(to_move, side)| {
                let mut values = unpack(&sound, side, 0, |value| value);
                if to_move == wrong {
                    let set = |side: usize, kind: usize| places[wrong][side][kind];
                    let number = side.order.number(false, set);
                    values[number] = value.unwrap_or(values[number] ^ 1);
                }
                (side.order.clone(), vec![Packer::default().pack(&values)])
            });
            let sides: Vec<_> = sides.collect();
            let wrong = file(game.word(), &ending, kind, table.has, &sides);
            let mut changed = sound.clone();
            *changed.last_mut().unwrap() ^= 1;
            let found = |bytes: &[u8], kind| {
                std::fs::write(&path, bytes).unwrap();
                check(game, &dir, &[(ending, kind)], 1000, 1)
            };
            let error = found(&wrong, shown).unwrap_err();
            assert!(error.contains(by), "{error}");
            let error = found(&changed, kind).unwrap_err();
            assert!(error.ends_with("is damaged"), "{error}");
            assert!(found(&sound, kind).unwrap() > 0);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The last is the number of `RPvP`'s.
    #[test]
    fn a_step_comes_to_each_position_once() {
        for positions in [1, 2, 640, 73_728] {
            let step = step(positions);
            let mut seen = vec![false; positions];
            for i in 0..positions {
                seen[i * step % positions] = true;
            }
            assert!(seen.iter().all(|&seen| seen), "{positions} by {step}");
        }
    }
}
