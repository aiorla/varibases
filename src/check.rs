//! Checks tables against the rules: what they say of a position has to follow
//! from what they say of those a move later, by shakmaty's moves. A win of so
//! many moves comes down to a game's end that way, a move at a time. Outcomes
//! alone wouldn't, so they are held against the lengths. Only where a win is
//! long enough for the 50-move rule, they are held against those a move later.

use std::path::Path;

use shakmaty::fen::Fen;
use shakmaty::variant::VariantPosition;
use shakmaty::{Bitboard, EnPassantMode, MoveList, Position};

use crate::make::grid::{Place, sets, setup};
use crate::pack::squares;
use crate::reader::{Counts, Dtw, Kind, Placed, Wdl, file_name};
use crate::rules::Game;
use crate::tables::{Tables, Told, better, path};
use crate::threads::each;

/// Checks these tables of a game in a folder, on so many threads: that their
/// bytes are those that were written, and `most` positions from all over with
/// each side to move, or all if there are fewer. Those that a table can't tell
/// are passed over: where every move is a capture, and where the side to move
/// could take the king. Gives how many it compared.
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
    for (to_move, side) in own.table.sides.iter().enumerate() {
        let groups = side.order.groups();
        // Any order of the squares comes to all of them, so also where the last
        // group has several.
        let ways = |own: &Placed| sets(own.group, &squares(own.group, &own.places));
        let each = groups.iter().map(ways);
        let mut sets: Vec<Vec<Bitboard>> = each.collect();
        let kept = side.order.leaders.kept.iter();
        sets[0] = kept.map(|&way| sets[0][way as usize]).collect();
        let positions = side.order.positions();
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
                place[usize::from(own.group.side)][usize::from(own.group.kind)] = set;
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
            let length: Dtw = tables.tell(&pos, &moves)?;
            let wrong = match kind {
                Kind::Dtw => {
                    let expected = match tables.game.ended(&pos, &moves) {
                        Some(length) => length,
                        None => tables.best(&pos, &moves)?,
                    };
                    differ(length, expected, "moves say")
                }
                Kind::Wdl => {
                    let told: Wdl = tables.tell(&pos, &moves)?;
                    if tables.game.is_long(length) {
                        differ(told, by_rule(tables, &pos, &moves, told)?, "moves say")
                    } else {
                        differ(told, Wdl::of_length(length), "length says")
                    }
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
fn differ<T: Told>(told: T, expected: T, by: &str) -> Option<String> {
    (told != expected).then(|| format!("{told:?}, but its {by} {expected:?},"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::make;
    use crate::pack::{Packer, file};
    use crate::reader::{Table, counts};
    use crate::unpack::unpack;

    /// A table of either kind that is wrong about one position is found out,
    /// though its checksum is right, and so is one whose bytes have changed.
    #[test]
    fn a_wrong_table_is_found_out() {
        let dir = std::env::temp_dir().join(format!("check-tables-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (game, ending) = (Game::Antichess, counts("KvR").unwrap());
        make(game, &dir, vec![ending], 1).unwrap();
        for (kind, by) in [(Kind::Dtw, "its moves say"), (Kind::Wdl, "its length says")] {
            let path = path(game, &dir, &ending, kind);
            let sound = std::fs::read(&path).unwrap();
            let table = Table::open(&sound).unwrap();
            // The king on c3 and the rook on h8, by the side to move.
            let place = [[0, 0, 0, 0, 0, 1 << 18], [0, 0, 0, 1 << 63, 0, 0]];
            let wrong = [0, 1].map(|wrong| {
                let sides = table.sides.iter().enumerate().map(|(to_move, side)| {
                    let mut values = unpack(&sound, side, 0, |value| value);
                    if to_move == wrong {
                        values[side.order.number(false, |side, kind| place[side][kind])] ^= 1;
                    }
                    (side.order.clone(), vec![Packer::default().pack(&values)])
                });
                file(game.word(), &ending, kind, &sides.collect::<Vec<_>>())
            });
            let mut changed = sound.clone();
            *changed.last_mut().unwrap() ^= 1;
            let found = |bytes: &[u8]| {
                std::fs::write(&path, bytes).unwrap();
                check(game, &dir, &[(ending, kind)], 1000, 1)
            };
            for wrong in wrong {
                let error = found(&wrong).unwrap_err();
                assert!(error.contains(by), "{error}");
            }
            let error = found(&changed).unwrap_err();
            assert!(error.ends_with("is damaged"), "{error}");
            assert!(found(&sound).unwrap() > 0);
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
