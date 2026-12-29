//! Atomic: a capture is a blast. It also takes the piece that makes it and all
//! next to it but pawns. A side wins by mate, or by a blast that takes the king,
//! and may not take its own. Kings next to each other give no check.
//!
//! A position isn't legal if the side to move could take the king. It has the
//! value of one that is won already, so that a move to it is worth nothing.

use shakmaty::{Bitboard, Square, attacks};

use super::{Around, LOST, Piece, Row, STALEMATE, pawn_attacks};
use crate::make::before;
use crate::make::grid::{Place, rays};
use crate::reader::PAWN;
use crate::rules::KING;

/// The value of a move that takes the king.
const WINS: u8 = 1;

impl Around<'_> {
    /// See `captures`.
    pub(super) fn atomic_captures(&self, row: &Row) -> ([u8; 64], u64) {
        let &Row {
            place,
            taken,
            free,
            side,
            ..
        } = row;
        let (piece, other) = (row.piece.expect("a king"), 1 - side);
        let (owner, kind) = piece;
        let legal = free & !checks(row, other);
        let theirs = place[other][..KING]
            .iter()
            .fold(Bitboard::EMPTY, |all, &set| all | set);
        let without = |to: Square, mut place: Place| {
            place[other].iter_mut().for_each(|set| set.discard(to));
            place
        };
        let mut best = [LOST; 64];
        // Kings take nothing.
        for (by, &set) in place[side][..KING].iter().enumerate() {
            for from in set {
                let mut left = *place;
                left[side][by].toggle(from);
                let mut take = |to: Square, passed: u64| {
                    if theirs.contains(to) {
                        let left = without(to, left);
                        self.blast(&mut best, legal & !passed, &left, to, piece, side);
                    } else if owner == other && kind != KING && legal >> to as u64 & 1 != 0 {
                        // It takes the rows' piece.
                        let value = &mut best[to as usize];
                        *value = (*value).min(self.blasted(&left, to, side));
                    }
                };
                if by == PAWN {
                    pawn_attacks(side, from)
                        .into_iter()
                        .for_each(|to| take(to, 0));
                } else {
                    rays(by, from, taken, |to, passed| {
                        take(to, passed);
                        true
                    });
                }
            }
        }
        // The rows' piece takes one of theirs, from wherever it attacks it.
        if owner == side && kind != KING {
            for to in theirs {
                let mut from = 0;
                rays(kind, to, taken, |square, _| {
                    from |= 1 << square as u64;
                    true
                });
                from &= legal;
                if from == 0 {
                    continue;
                }
                let value = self.blasted(&without(to, *place), to, side);
                for square in Bitboard(from) {
                    best[square as usize] = best[square as usize].min(value);
                }
            }
        }
        for square in Bitboard(free & !legal) {
            best[square as usize] = 0;
        }
        (best, legal)
    }

    /// What a capture on `to` is worth to the side that makes it. `place` leaves
    /// out the two pieces.
    fn blasted(&self, place: &Place, to: Square, side: usize) -> u8 {
        let (left, other) = (blast(place, to), 1 - side);
        if left[side][KING].is_empty() {
            LOST
        } else if left[other][KING].is_empty() {
            WINS
        } else {
            before(self.value(&left, other))
        }
    }

    /// Betters a row's values by that capture, wherever the rows' piece is in
    /// `squares`. `place` leaves out that piece too.
    fn blast(
        &self,
        best: &mut [u8; 64],
        squares: u64,
        place: &Place,
        to: Square,
        piece: Piece,
        side: usize,
    ) {
        let near = squares & attacks::king_attacks(to).0;
        let far = squares ^ near;
        if near != 0 {
            let value = self.blasted(place, to, side);
            for square in Bitboard(near) {
                best[square as usize] = best[square as usize].min(value);
            }
        }
        let left = blast(place, to);
        let stands = |side: usize| piece == (side, KING) || left[side][KING].any();
        if stands(side) && stands(1 - side) {
            self.better(best, far, &left, Some(piece), 1 - side);
        } else if stands(side) {
            for square in Bitboard(far) {
                best[square as usize] = WINS;
            }
        }
    }

    /// What a row is worth after a double step over `to`, to the side that may
    /// take the pawn there. `left` gives what each such capture leaves, but for
    /// the blast.
    pub(super) fn atomic_answers(
        &self,
        row: &Row,
        to: Square,
        left: impl Iterator<Item = Place>,
    ) -> [u8; 64] {
        let mut best = [LOST; 64];
        let piece = row.piece.expect("a king");
        for left in left {
            self.blast(&mut best, row.free, &left, to, piece, row.side);
        }
        self.each(row.free, row.place, row.piece, row.side, |square, value| {
            // Without another move, the pawn has to be taken.
            if value != STALEMATE || best[square] == LOST {
                best[square] = best[square].min(value);
            }
        });
        best
    }
}

/// What a blast on a square leaves.
fn blast(place: &Place, to: Square) -> Place {
    let near = attacks::king_attacks(to);
    let mut left = *place;
    for set in left.iter_mut().flat_map(|side| &mut side[PAWN + 1..]) {
        *set &= !near;
    }
    left
}

/// The squares of the rows' piece where a side's king is in check, among those
/// where it may stand.
pub fn checks(row: &Row, side: usize) -> u64 {
    const LINES: [(usize, &[usize]); 3] = [(1, &[1]), (2, &[2, 4]), (3, &[3, 4])];
    let &Row {
        place, taken, free, ..
    } = row;
    let (owner, kind) = row.piece.expect("a king");
    let other = 1 - side;
    let theirs = &place[other];
    if (owner, kind) == (side, KING) {
        let mut attacked = 0;
        for from in theirs[PAWN] {
            attacked |= pawn_attacks(other, from).0;
        }
        for (kind, &set) in theirs[..KING].iter().enumerate().skip(1) {
            for from in set {
                rays(kind, from, taken, |to, _| {
                    attacked |= 1 << to as u64;
                    true
                });
            }
        }
        let near = theirs[KING].into_iter().map(attacks::king_attacks);
        return near.fold(attacked & free, |all, near| all & !near.0);
    }
    let king = place[side][KING].first().expect("a king");
    let near = attacks::king_attacks(king);
    if near.intersect(theirs[KING]).any() {
        return 0;
    }
    let mut checks = 0;
    if pawn_attacks(side, king).intersect(theirs[PAWN]).any() {
        checks = !0;
    }
    for (line, kinds) in LINES {
        let by = kinds
            .iter()
            .fold(Bitboard::EMPTY, |all, &kind| all | theirs[kind]);
        let own = owner == other && kinds.contains(&kind);
        rays(line, king, taken, |from, passed| {
            if by.contains(from) {
                // Unless the rows' piece is in the way.
                checks |= !passed;
            }
            checks |= u64::from(own) << from as u64;
            true
        });
    }
    if kind == KING {
        checks &= !near.0;
    }
    checks & free
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use memmap2::MmapMut;
    use shakmaty::variant::VariantPosition;
    use shakmaty::{EnPassantMode, Move, Position, Role};

    use super::*;
    use crate::make::around::Values;
    use crate::make::grid::{Grid, place, setup};
    use crate::make::{DRAW, LONGEST};
    use crate::reader::{Group, counts, upright};
    use crate::rules::Game;

    /// Random numbers below others, from a fixed start.
    fn random() -> impl FnMut(usize) -> usize {
        let mut state = 1u64;
        move |most| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 16) as usize % most
        }
    }

    /// What a capture leaves is what shakmaty says: of all that is next to it,
    /// the pawns.
    #[test]
    fn a_blast_takes_all_but_pawns() {
        let (mut random, mut stayed) = (random(), 0);
        for _ in 0..3000 {
            let (mut stand, mut taken) = (Place::default(), Bitboard::EMPTY);
            for group in Group::all(&counts("KRPvKNP").unwrap()) {
                let mut free = group.board().filter(|_| random(4) == 0).map(u32::from);
                for _ in 0..group.count {
                    let Some(square) = free.by_ref().map(Square::new).find(|&s| !taken.contains(s))
                    else {
                        continue;
                    };
                    taken.add(square);
                    stand[usize::from(group.side)][usize::from(group.kind)].add(square);
                }
            }
            let Ok(Some(pos)) = Game::Atomic.position(setup(&stand, 0)) else {
                continue;
            };
            for m in pos.legal_moves().into_iter().filter(|m| m.is_capture()) {
                let (from, to) = (m.from().unwrap(), m.to());
                let mut left = stand;
                for set in left.iter_mut().flatten() {
                    *set &= !Bitboard::from_iter([from, to]);
                }
                let mut after = pos.clone();
                after.play_unchecked(m);
                assert_eq!(blast(&left, to), place(after.board()), "{stand:?} {m}");
                let pawns = left[0][PAWN] | left[1][PAWN];
                stayed += (attacks::king_attacks(to) & pawns).count();
            }
        }
        assert!(stayed > 100, "{stayed}");
    }

    /// Whatever the values around, a position of a row starts from the best that
    /// shakmaty's captures and pawn moves lead to, has the best of those that are
    /// looked up, and is in check where it says: with a king or another piece as
    /// the rows' own, with promotions, and with pawns that may take one in
    /// passing, or have to.
    #[test]
    fn a_row_starts_from_what_its_moves_lead_to() {
        let mut random = random();
        for (ending, rows) in [
            ("KPvKP", 2),
            ("KQvKP", 40),
            ("KBvKN", 1000),
            ("KRNvK", 1000),
            ("KQRvKN", 1000),
        ] {
            let ending = counts(ending).unwrap();
            let mut all = Game::Atomic.next(&ending);
            if ending.iter().any(|side| side[PAWN] > 0) {
                all.extend([(ending, 0), (ending, 1)]);
            }
            all.sort();
            all.dedup();
            let all = all.into_iter().map(|(after, to_move)| {
                let (written, side, flip) = upright(&after, to_move);
                let grid = Arc::new(Grid::new(written));
                let mut values = MmapMut::map_anon(grid.positions()).unwrap();
                for (row, values) in values.chunks_mut(64).enumerate() {
                    let Some(spot) = grid.spot(row) else {
                        continue;
                    };
                    for value in &mut *values {
                        let moves = 1 + random(LONGEST.into()) as u8;
                        *value = match random(8) {
                            0 if after == ending => STALEMATE,
                            0 | 1 => DRAW,
                            2 => LOST,
                            3..5 => moves,
                            _ => !moves,
                        };
                    }
                    let row = Row::new(&grid, &spot, side);
                    for square in Bitboard(checks(&row, 1 - side)) {
                        values[square as usize] = 0;
                    }
                }
                (after, to_move, flip, Values { grid, values })
            });
            let all: Vec<_> = all.collect();
            let mut around = Around::new(Game::Atomic);
            for (counts, to_move, flip, values) in &all {
                around.add(counts, *to_move, *flip, values);
            }
            let value = |pos: &VariantPosition| {
                let place = place(pos.board());
                match pos.is_variant_end() {
                    true => LOST,
                    false if pos.board().occupied().count() == 2 => DRAW,
                    false => around.value(&place, pos.turn().is_black().into()),
                }
            };
            fn best(
                pos: &VariantPosition,
                counts: impl Fn(Move) -> bool,
                mut value: impl FnMut(&VariantPosition) -> u8,
            ) -> u8 {
                let moves = pos.legal_moves().into_iter().filter(|&m| counts(m));
                let each = moves.map(|m| {
                    let mut after = pos.clone();
                    after.play_unchecked(m);
                    before(value(&after))
                });
                each.min().unwrap_or(LOST)
            }
            let passing = |pos: &VariantPosition| pos.ep_square(EnPassantMode::Legal).is_some();
            let answered = |pos: &VariantPosition| match value(pos) {
                // It has no other move.
                STALEMATE if passing(pos) => best(pos, Move::is_en_passant, value),
                other => other.min(best(pos, Move::is_en_passant, value)),
            };
            let grid = Grid::new(ending);
            let (mut seen, mut passed) = (0, 0);
            for slice in 0..grid.slices {
                for _ in 0..rows {
                    let Some(spot) = grid.spot(slice * grid.rows + random(grid.rows)) else {
                        continue;
                    };
                    for side in 0..2 {
                        let row = Row::new(&grid, &spot, side);
                        let (start, loses) = (around.start(&row), around.loses(&row));
                        let looked_up = around.looked_up(&row);
                        for square in Bitboard(grid.free(&spot)) {
                            let setup = setup(&grid.with(&spot.place, square), side);
                            let bit = |squares: u64| Bitboard(squares).contains(square);
                            let told = (start.values[square as usize], bit(start.quiet));
                            let settled = (looked_up.0[square as usize], bit(looked_up.1));
                            let Some(pos) = Game::Atomic.position(setup.clone()).unwrap() else {
                                assert_eq!([told, settled], [(0, false); 2], "{setup:?}");
                                continue;
                            };
                            let leaves = |m: Move| m.is_capture() || m.role() == Role::Pawn;
                            let expected = best(&pos, leaves, |after| {
                                passed += usize::from(passing(after));
                                answered(after)
                            });
                            assert_eq!(told, (expected, true), "{setup:?}");
                            // The table knows nothing of a capture in passing.
                            let looked_up =
                                |m: Move| Game::Atomic.looks_up(m) && !m.is_en_passant();
                            let expected = best(&pos, looked_up, value);
                            assert_eq!(settled, (expected, true), "{setup:?}");
                            assert_eq!(bit(loses), pos.is_check(), "{setup:?}");
                            seen += 1;
                        }
                    }
                }
            }
            let pawns = ending.iter().all(|side| side[PAWN] > 0);
            assert!(seen > 50_000 && (passed > 500) == pawns, "{seen} {passed}");
        }
    }
}
