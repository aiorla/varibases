//! Antichess: where there is a capture, one has to be made. A side without a
//! piece or a move has won.

use shakmaty::{Bitboard, Square};

use super::{Around, LOST, Piece, Row, ahead, pawn_attacks};
use crate::make::grid::{Place, rays, slide};
use crate::make::{DRAW, before};
use crate::reader::PAWN;

impl Around<'_> {
    /// See `captures`. Without `look`, only where there is none.
    pub(super) fn antichess_captures(&self, row: &Row, look: bool) -> ([u8; 64], u64) {
        let &Row {
            place,
            taken,
            free,
            piece,
            side,
        } = row;
        let other = 1 - side;
        let theirs = place[other]
            .iter()
            .fold(Bitboard::EMPTY, |all, &set| all | set);
        let (mut best, mut takes) = ([LOST; 64], 0);
        // A piece of kind `kind` now stands on `to`, and one on `from` doesn't.
        let mut take = |from: Square, kind: usize, to: Square, becomes: usize, squares: u64| {
            let mut after = *place;
            after[side][kind].toggle(from);
            after[side][becomes].toggle(to);
            if theirs.contains(to) {
                for set in &mut after[other] {
                    set.discard(to);
                }
                if look {
                    self.better(&mut best, squares, &after, piece, other);
                }
                takes |= squares;
            } else if piece.is_some_and(|(owner, _)| owner == other) && !taken.contains(to) {
                // It takes the rows' piece.
                if look {
                    let value = before(self.value(&after, other));
                    best[to as usize] = best[to as usize].min(value);
                }
                takes |= 1 << to as u64;
            }
        };
        for (kind, &set) in place[side].iter().enumerate() {
            for from in set {
                if kind == PAWN {
                    for to in pawn_attacks(side, from) {
                        for becomes in self.becomes(to) {
                            take(from, kind, to, becomes, free);
                        }
                    }
                } else {
                    rays(kind, from, taken, |to, passed| {
                        take(from, kind, to, kind, free & !passed);
                        true
                    });
                }
            }
        }
        // The rows' piece takes one of theirs, from wherever it attacks it.
        if let Some((owner, kind)) = piece
            && owner == side
        {
            for to in theirs {
                let mut from = 0;
                rays(kind, to, taken, |square, _| {
                    from |= 1 << square as u64;
                    true
                });
                from &= free;
                takes |= from;
                if from == 0 || !look {
                    continue;
                }
                let mut after = *place;
                for set in &mut after[other] {
                    set.discard(to);
                }
                after[side][kind] |= to;
                let value = before(self.value(&after, other));
                for square in Bitboard(from) {
                    best[square as usize] = best[square as usize].min(value);
                }
            }
        }
        (best, free & !takes)
    }

    /// What a row is worth after a double step over `to`, to the side that may
    /// take the pawn there, and so has to take something. `left` gives what each
    /// such capture leaves, but for the pawn that then stands on `to`.
    pub(super) fn antichess_answers(
        &self,
        row: &Row,
        to: Square,
        left: impl Iterator<Item = Place>,
    ) -> [u8; 64] {
        let (mut best, _) = self.captures(row);
        for mut after in left {
            after[row.side][PAWN].toggle(to);
            self.better(&mut best, row.free, &after, row.piece, 1 - row.side);
        }
        best
    }
}

/// Of the squares of the rows' piece without a capture, those where the game
/// goes on. The others get their values.
pub fn goes_on(row: &Row, quiet: u64, values: &mut [u8; 64]) -> u64 {
    let &Row {
        place,
        taken,
        free,
        piece,
        side,
    } = row;
    let bit = |square: Square| u64::from(piece.is_some()) << square as u64;
    // Where every piece is stuck, the side to move has won.
    let mut stuck = quiet;
    if let Some((owner, kind)) = piece
        && owner == side
    {
        stuck &= !slide(kind, free, !0, 1);
    }
    for (kind, &set) in place[side].iter().enumerate().skip(1) {
        for from in set {
            rays(kind, from, taken, |to, passed| {
                if passed == 0 && !taken.contains(to) {
                    stuck &= bit(to);
                }
                true
            });
        }
    }
    for from in place[side][PAWN] {
        let to = ahead(side, from);
        if !taken.contains(to) {
            stuck &= bit(to);
        }
    }
    let dead = dead_draws(place, free, piece) & !stuck;
    for (squares, value) in [(stuck, 0), (dead, DRAW)] {
        for square in Bitboard(squares) {
            values[square as usize] = value;
        }
    }
    quiet & !stuck & !dead
}

/// Where a row's positions are drawn as Lichess draws for insufficient
/// material: only bishops and pawns, each side's bishops on squares of its own
/// color, and its pawns on such squares too, each stuck behind another.
fn dead_draws(place: &Place, free: u64, piece: Option<Piece>) -> u64 {
    const BISHOPS: usize = 2;
    let Some((owner, BISHOPS)) = piece else {
        return 0;
    };
    let only = |side: &[Bitboard; 6]| {
        (0..6).all(|kind| kind == PAWN || kind == BISHOPS || side[kind].is_empty())
    };
    let pawns = place[0][PAWN] | place[1][PAWN];
    let stuck =
        place[0][PAWN].shift(8).is_subset(pawns) && place[1][PAWN].shift(-8).is_subset(pawns);
    if !place.iter().all(only) || place[1 - owner][BISHOPS].is_empty() || !stuck {
        return 0;
    }
    let colors = [Bitboard::LIGHT_SQUARES, Bitboard::DARK_SQUARES];
    let dead = colors.into_iter().filter(|&color| {
        // The squares of the rows' piece, and so of its side.
        let within = |side: usize| if side == owner { color } else { !color };
        (0..2).all(|side| (place[side][BISHOPS] | place[side][PAWN]).is_subset(within(side)))
    });
    dead.fold(0, |all, color| all | color.0) & free
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use memmap2::MmapMut;
    use shakmaty::fen::Fen;
    use shakmaty::variant::Antichess;
    use shakmaty::{CastlingMode, Color, EnPassantMode, FromSetup, Position, Rank, Role};

    use super::*;
    use crate::make::around::Values;
    use crate::make::grid::{self, Grid, setup};
    use crate::reader::{Dtw, counts, upright};
    use crate::rules::{Game, is_dead};

    /// The squares of a bishop where Lichess calls a position drawn, by the
    /// rule for one position: with pawns that are stuck or not, on squares of
    /// one color or both, and beside another piece.
    #[test]
    fn dead_draws_are_those_of_the_rules() {
        let mut drawn = 0;
        for fen in [
            "8/8/8/8/p7/P7/8/5b1B w - - 0 1",
            "8/8/8/8/p7/P7/8/6bB w - - 0 1",
            "8/8/8/p7/P7/8/8/6bB w - - 0 1",
            "8/8/8/8/p1p5/P1P5/8/5bB1 w - - 0 1",
            "8/8/p7/8/P7/8/8/6bB w - - 0 1",
            "8/8/8/8/p7/P7/P7/5bB1 w - - 0 1",
            "8/8/8/8/p7/P7/8/3N1bB1 w - - 0 1",
            "8/8/8/8/8/8/8/6bB w - - 0 1",
            "8/8/8/8/8/8/8/b5bB w - - 0 1",
        ] {
            let pos: Fen = fen.parse().unwrap();
            let pos: Antichess = pos.into_position(CastlingMode::Standard).unwrap();
            for owner in 0..2 {
                let bishop = Role::Bishop.of(Color::from_white(owner == 0));
                let mut others = pos.board().clone();
                let bishops = others.by_piece(bishop);
                others.discard_piece_at(bishops.last().unwrap());
                let place = grid::place(&others);
                let free = !others.occupied().0;
                let dead = dead_draws(&place, free, Some((owner, 2)));
                for square in Bitboard(free) {
                    let mut setup = pos.to_setup(EnPassantMode::Legal);
                    setup.board = others.clone();
                    setup.board.set_piece_at(square, bishop);
                    let pos = Antichess::from_setup(setup, CastlingMode::Standard).unwrap();
                    let told = Bitboard(dead).contains(square);
                    assert_eq!(told, is_dead(&pos), "{fen} {square}");
                    drawn += usize::from(told);
                }
            }
        }
        assert!(drawn > 150, "{drawn}");
    }

    /// With pawns that block each other and a bishop each, a game has ended
    /// where the rules say so: won by a side without a move, also where Lichess
    /// would call it a draw, and drawn elsewhere.
    #[test]
    fn a_game_ends_where_the_rules_say() {
        let ending = counts("BPvBP").unwrap();
        let grid = Grid::new(ending);
        // What the captures lead to, of whatever value.
        let captures = Game::Antichess
            .next(&ending)
            .into_iter()
            .filter(|&(after, to_move)| {
                after[1 - to_move] == ending[1 - to_move] && after[to_move] != ending[to_move]
            });
        let after = captures.map(|(after, to_move)| {
            let (written, _, flip) = upright(&after, to_move);
            let grid = Arc::new(Grid::new(written));
            let mut values = MmapMut::map_anon(grid.positions()).unwrap();
            values.fill(DRAW);
            (after, to_move, flip, Values { grid, values })
        });
        let after: Vec<_> = after.collect();
        let mut around = Around::new(Game::Antichess);
        for (counts, to_move, flip, values) in &after {
            around.add(counts, *to_move, *flip, values);
        }
        let (mut won, mut drawn) = (0, 0);
        for spot in (0..grid.slices * grid.rows).filter_map(|row| grid.spot(row)) {
            let [first, second] = [0, 1].map(|side| spot.place[side][PAWN]);
            if first.shift(8) != second || !(first & Bitboard::from_rank(Rank::Second)).any() {
                continue;
            }
            for to_move in 0..2 {
                let start = around.start(&Row::new(&grid, &spot, to_move));
                for square in Bitboard(grid.free(&spot)) {
                    let place = grid.with(&spot.place, square);
                    let pos = Game::Antichess.position(setup(&place, to_move));
                    let pos = pos.unwrap().unwrap();
                    let moves = pos.legal_moves();
                    let goes_on = Bitboard(start.quiet).contains(square);
                    let told = (goes_on, start.values[square as usize]);
                    match Game::Antichess.ended(&pos, &moves) {
                        Some(Dtw::Win(_)) => {
                            assert_eq!(told, (false, 0), "{place:?}, {to_move} to move");
                            won += 1;
                        }
                        Some(_) => {
                            assert_eq!(told, (false, DRAW), "{place:?}, {to_move} to move");
                            drawn += 1;
                        }
                        None => assert_eq!(goes_on, !moves[0].is_capture()),
                    }
                }
            }
        }
        assert!(won > 10 && drawn > 1000, "{won} won, {drawn} drawn");
    }
}
