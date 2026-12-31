//! What a position's captures, promotions and pawn moves lead to: positions of
//! smaller endings, or of the same with its pawns further on. Their values are
//! known when a slice is worked out, a row at a time.

mod antichess;
mod atomic;

use std::sync::Arc;

use memmap2::MmapMut;
use shakmaty::{Bitboard, Color, Square, attacks};

use super::grid::{Grid, Place, Spot};
use super::{DRAW, UNTOLD, before, shorten};
use crate::reader::{Counts, PAWN, TURNED};
use crate::rules::{Game, KING, QUEEN};

/// The value of a position whose side to move has lost already, which no move
/// is worse than. A row has it where there is no move.
const LOST: u8 = u8::MAX;
/// The value of a stalemate that is a draw, while its ending is worked out. A
/// move to it is worth `DRAW`.
pub const STALEMATE: u8 = UNTOLD;

/// The side and kind of a piece.
type Piece = (usize, usize);

/// The values of all positions of an ending with one side to move, those too
/// that a table doesn't tell.
pub struct Values {
    pub grid: Arc<Grid>,
    /// In memory or in a file.
    pub values: MmapMut,
}

/// A row with a side to move.
pub struct Row<'a> {
    /// The pieces but the rows' own, and their squares.
    place: &'a Place,
    taken: Bitboard,
    /// Where the rows' piece may stand, or the first bit without one.
    free: u64,
    piece: Option<Piece>,
    side: usize,
}

impl<'a> Row<'a> {
    pub fn new(grid: &Grid, spot: &'a Spot, side: usize) -> Row<'a> {
        Row {
            place: &spot.place,
            taken: spot.taken,
            free: grid.free(spot),
            piece: grid.piece,
            side,
        }
    }
}

/// A row's values for one side to move, as far as they are known from outside
/// its slice.
pub struct Start {
    /// Final but where `quiet`. There, the best that captures and pawn moves
    /// give, or `LOST` without any.
    pub values: [u8; 64],
    /// The squares of the rows' piece where other moves count too.
    pub quiet: u64,
}

/// The values that an ending's moves lead to.
pub struct Around<'a> {
    pub game: Game,
    /// By key, whether the sides are the other way around in the values.
    all: Vec<(u64, bool, &'a Values)>,
}

/// A number for the pieces of an ending and its side to move.
fn key(counts: impl Iterator<Item = u64>, to_move: usize) -> u64 {
    counts.fold(0, |key, count| key << 3 | count) << 1 | to_move as u64
}

impl<'a> Around<'a> {
    pub fn new(game: Game) -> Around<'a> {
        let all = Vec::new();
        Around { game, all }
    }

    /// Adds the values of an ending with a side to move.
    pub fn add(&mut self, counts: &Counts, to_move: usize, flip: bool, values: &'a Values) {
        let key = key(counts.as_flattened().iter().map(|&n| n.into()), to_move);
        self.all.push((key, flip, values));
    }

    #[inline]
    fn find(&self, place: &Place, to_move: usize) -> (bool, &'a Values) {
        let counts = place.as_flattened().iter().map(|set| set.count() as u64);
        let key = key(counts, to_move);
        let found = self.all.iter().find(|entry| entry.0 == key);
        let &(_, flip, values) = found.expect("the ending was asked for");
        (flip, values)
    }

    /// The value of a position that has no table.
    #[inline]
    fn without_table(&self, place: &Place, to_move: usize) -> Option<u8> {
        let (sides, kinds, value) = match self.game {
            // A side without a piece has won.
            Game::Antichess => (to_move..to_move + 1, 0..KING + 1, 0),
            // The kings alone draw.
            Game::Atomic => (0..2, 0..KING, DRAW),
        };
        let mut sets = place[sides].iter().flat_map(|side| &side[kinds.clone()]);
        sets.all(|set| set.is_empty()).then_some(value)
    }

    /// The value of a position, for the side to move.
    fn value(&self, place: &Place, to_move: usize) -> u8 {
        self.without_table(place, to_move).unwrap_or_else(|| {
            let (flip, values) = self.find(place, to_move);
            values.values[values.grid.position(place, flip)]
        })
    }

    /// Gives `f` the values of the positions with the rows' piece on each of the
    /// squares, for the side to move there. `place` leaves out that piece.
    #[inline(always)]
    fn each(
        &self,
        squares: u64,
        place: &Place,
        piece: Option<Piece>,
        to_move: usize,
        mut f: impl FnMut(usize, u8),
    ) {
        if squares == 0 {
            return;
        }
        let Some((side, kind)) = piece else {
            return f(0, self.value(place, to_move));
        };
        let mut with = *place;
        with[side][kind] |= Square::new(squares.trailing_zeros());
        let squares = Bitboard(squares).into_iter();
        if let Some(value) = self.without_table(&with, to_move) {
            return squares.for_each(|square| f(square as usize, value));
        }
        let (flip, values) = self.find(&with, to_move);
        if values.grid.piece == Some((side ^ usize::from(flip), kind)) {
            let (row, symmetry) = values.grid.row(place, flip);
            let row: &[u8; 64] = values.values[64 * row..].first_chunk().expect("a row");
            let turned = &TURNED[symmetry];
            for square in squares {
                let square = square as usize;
                f(square, row[usize::from(turned[square])]);
            }
            return;
        }
        for square in squares {
            with[side][kind] = place[side][kind] | square;
            let value = values.values[values.grid.position(&with, flip)];
            f(square as usize, value);
        }
    }

    /// Betters a row's values by a move to `place`, which leaves out the rows'
    /// piece, wherever that is in `squares`.
    fn better(
        &self,
        best: &mut [u8; 64],
        squares: u64,
        place: &Place,
        piece: Option<Piece>,
        to_move: usize,
    ) {
        self.each(squares, place, piece, to_move, |square, value| {
            best[square] = best[square].min(before(value));
        });
    }

    /// The best that a row's captures give, or `LOST` without any, and the
    /// squares of the rows' piece where other moves count too.
    pub fn captures(&self, row: &Row) -> ([u8; 64], u64) {
        match self.game {
            Game::Antichess => self.antichess_captures(row, true),
            Game::Atomic => self.atomic_captures(row),
        }
    }

    /// The best that those of a row's moves give that a reader looks up, or
    /// `LOST` without any, and the squares of the rows' piece where the table
    /// counts too.
    pub fn looked_up(&self, row: &Row) -> ([u8; 64], u64) {
        let (mut values, open) = self.captures(row);
        if self.game == Game::Atomic {
            self.queens(row, open, &mut values);
        }
        (values, open)
    }

    /// What a row's values start from.
    pub fn start(&self, row: &Row) -> Start {
        let (mut values, mut quiet) = self.captures(row);
        if self.game == Game::Antichess {
            quiet = antichess::goes_on(row, quiet, &mut values);
        }
        self.pushes(row, quiet, &mut values);
        for square in Bitboard(!row.free) {
            values[square as usize] = DRAW;
        }
        Start { values, quiet }
    }

    /// The same by the 50-move rule, in half-moves up to the next capture or
    /// pawn's move.
    pub fn start_by_rule(&self, row: &Row) -> Start {
        let mut start = self.start(row);
        start.values = start.values.map(|value| anew(self.game, value));
        start
    }

    /// Betters a row's values by what the pawns do without a capture, wherever
    /// the rows' piece is in `quiet`.
    fn pushes(&self, row: &Row, quiet: u64, values: &mut [u8; 64]) {
        let &Row {
            place,
            taken,
            piece,
            side,
            ..
        } = row;
        let other = 1 - side;
        // Without a rows' piece, a row is one position, and nothing is in the
        // way.
        let bit = |square: Square| u64::from(piece.is_some()) << square as u64;
        for from in place[side][PAWN] {
            let to = ahead(side, from);
            if taken.contains(to) {
                continue;
            }
            let squares = quiet & !bit(to);
            let mut after = *place;
            after[side][PAWN].toggle(from);
            for becomes in self.becomes(to) {
                let mut after = after;
                after[side][becomes].toggle(to);
                self.better(values, squares, &after, piece, other);
            }
            let first = if side == 0 { 1 } else { 6 };
            if from.rank() as u32 != first || taken.contains(ahead(side, to)) {
                continue;
            }
            let twice = ahead(side, to);
            let squares = squares & !bit(twice);
            after[side][PAWN].toggle(twice);
            let beside = pawn_attacks(side, to) & place[other][PAWN];
            if beside.is_empty() {
                self.better(values, squares, &after, piece, other);
                continue;
            }
            // Each of these pawns may take it as it passes. What is left without
            // the two:
            let left = beside.into_iter().map(|by| {
                let mut left = after;
                left[side][PAWN].toggle(twice);
                left[other][PAWN].toggle(by);
                left
            });
            let row = Row {
                place: &after,
                taken: taken ^ Bitboard::from_square(from) | twice,
                free: squares,
                piece,
                side: other,
            };
            let answers = match self.game {
                Game::Antichess => self.antichess_answers(&row, to, left),
                Game::Atomic => self.atomic_answers(&row, to, left),
            };
            for square in Bitboard(squares) {
                let value = &mut values[square as usize];
                *value = (*value).min(before(answers[square as usize]));
            }
        }
    }

    /// Betters a row's values by its promotions to a queen without a capture,
    /// wherever the rows' piece is in `open`.
    fn queens(&self, row: &Row, open: u64, values: &mut [u8; 64]) {
        let side = row.side;
        for from in row.place[side][PAWN] {
            let to = ahead(side, from);
            if row.taken.contains(to) || !Bitboard::BACKRANKS.contains(to) {
                continue;
            }
            let squares = open & !(u64::from(row.piece.is_some()) << to as u64);
            let mut after = *row.place;
            after[side][PAWN].toggle(from);
            after[side][QUEEN].toggle(to);
            self.better(values, squares, &after, row.piece, 1 - side);
        }
    }

    /// What a pawn may be once it has come to a square.
    fn becomes(&self, to: Square) -> std::ops::Range<usize> {
        match self.game {
            _ if !Bitboard::BACKRANKS.contains(to) => PAWN..PAWN + 1,
            Game::Antichess => 1..KING + 1,
            Game::Atomic => 1..KING,
        }
    }

    /// The squares of the rows' piece where the side to move loses if every move
    /// leads to a position that is won already. Elsewhere that is a stalemate.
    pub fn loses(&self, row: &Row) -> u64 {
        match self.game {
            Game::Antichess => !0,
            Game::Atomic => atomic::checks(row, row.side),
        }
    }

    /// The squares of a row that a table has to tell. And those where it may tell
    /// anything worse than these final values, since a move that is looked up is
    /// as good as any other: in a table of lengths, and in one of outcomes. The
    /// values are lengths, or `by_rule`.
    pub fn leave_out(&self, row: &Row, values: &[u8], by_rule: bool) -> (u64, [u64; 2]) {
        let (looked_up, open) = match self.game {
            // A capture has to be made, whatever it is worth.
            Game::Antichess => self.antichess_captures(row, false),
            Game::Atomic => self.looked_up(row),
        };
        let mut worse = [0; 2];
        for (square, (&value, best)) in values.iter().zip(looked_up).enumerate() {
            if best == LOST || open >> square & 1 == 0 {
                continue;
            }
            let outcomes = [best, value].map(|value| shorten(self.game, by_rule, value));
            let settled = [best == value, outcomes[0] == outcomes[1]];
            for (worse, settled) in worse.iter_mut().zip(settled) {
                *worse |= u64::from(settled) << square;
            }
        }
        (open, worse)
    }
}

/// What a row's value starts from by the 50-move rule, by the best that its
/// captures and pawn moves lead to. After one of these the rule's count begins
/// anew. So that is a win or loss in one half-move if it stands, and else a draw.
fn anew(game: Game, value: u8) -> u8 {
    match (shorten(game, true, value), game) {
        // It is won already.
        _ if value == 0 => 0,
        (0, _) => 1,
        // It is lost already, unless there is another move. In Antichess it takes
        // one to lose.
        (LOST, Game::Atomic) if value == LOST => LOST,
        (LOST, _) => !1,
        _ => DRAW,
    }
}

/// The square ahead of a side's pawn. The first side's go up the board.
fn ahead(side: usize, square: Square) -> Square {
    let square = square as u32;
    Square::new(if side == 0 { square + 8 } else { square - 8 })
}

fn pawn_attacks(side: usize, from: Square) -> Bitboard {
    attacks::pawn_attacks(Color::from_white(side == 0), from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::CURSED;

    /// A win or loss that stands is one half-move away, and a cursed one is as
    /// good as a draw.
    #[test]
    fn a_capture_begins_the_count_anew() {
        for (game, lost) in [(Game::Antichess, !1), (Game::Atomic, LOST)] {
            let values = [0, 1, 101, CURSED, DRAW, !CURSED, !100, !1, LOST];
            let expected = [0, 1, 1, DRAW, DRAW, DRAW, !1, !1, lost];
            assert_eq!(values.map(|value| anew(game, value)), expected);
        }
    }
}
