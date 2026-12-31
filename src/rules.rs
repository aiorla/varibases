//! What the games' rules on Lichess say beyond shakmaty's: which endings have a
//! table and which others they lead to, when a game has ended, and which wins
//! the 50-move rule may take.

use shakmaty::variant::{Variant, VariantPosition};
use shakmaty::{
    Bitboard, CastlingMode, Color, EnPassantMode, Move, MoveList, Position, PositionError,
    PositionErrorKinds, Role, Setup,
};

use crate::reader::{Counts, Dtw, PAWN};

/// The kinds of queens and kings.
pub const QUEEN: usize = 4;
pub const KING: usize = 5;

/// After so many half-moves without a capture or a pawn's move, the 50-move rule
/// draws a game.
pub const COUNT: u32 = 100;

/// A game with tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Game {
    Antichess,
    Atomic,
}

impl Game {
    pub const ALL: [Game; 2] = [Game::Antichess, Game::Atomic];

    /// Its name in tables and their files.
    pub fn word(self) -> &'static str {
        match self {
            Game::Antichess => "antichess",
            Game::Atomic => "atomic",
        }
    }

    /// Whether an ending has a table. In Atomic each side has one king, and the
    /// kings alone draw.
    pub fn has(self, counts: &Counts) -> bool {
        match self {
            Game::Antichess => true,
            Game::Atomic => {
                let others = counts.map(|side| side[..KING].iter().sum::<u8>());
                counts.map(|side| side[KING]) == [1, 1] && others != [0, 0]
            }
        }
    }

    /// The endings with a table that one's captures and promotions lead to, with
    /// the side to move there. Some come more than once.
    pub fn next(self, counts: &Counts) -> Vec<(Counts, usize)> {
        let mut all = Vec::new();
        for side in 0..2 {
            let other = 1 - side;
            let next = match self {
                Game::Antichess => after_antichess(counts, side),
                Game::Atomic => after_atomic(counts, side),
            };
            all.extend(next.into_iter().map(|after| (after, other)));
        }
        all
    }

    /// Whether a reader looks up what a move leads to, since a table needn't tell
    /// what it settles: a capture, and in Atomic also a promotion to a queen.
    pub fn looks_up(self, m: Move) -> bool {
        m.is_capture() || self == Game::Atomic && m.promotion() == Some(Role::Queen)
    }

    /// Whether such a move of a side leads from an ending to another, among
    /// those that `next` gives.
    pub fn looks_into(self, counts: &Counts, side: usize, next: &Counts) -> bool {
        let pieces = |counts: &Counts| counts.as_flattened().iter().sum::<u8>();
        let queens = |counts: &Counts| counts[side][QUEEN];
        pieces(next) < pieces(counts) || self == Game::Atomic && queens(next) > queens(counts)
    }

    /// A `dtz` table doesn't tell wins within so many half-moves, nor losses within one
    /// more, as a look at the moves finds them. With one half-move a move begins the count
    /// anew or ends the game. In Antichess, where captures have to be made, one often forces
    /// the other side to do so, and that takes two.
    pub fn soon(self) -> u16 {
        match self {
            Game::Antichess => 2,
            Game::Atomic => 1,
        }
    }

    /// The position that a setup without castling rights stands for. None if
    /// the side to move could take the king.
    pub fn position(self, setup: Setup) -> Result<Option<VariantPosition>, String> {
        let variant = match self {
            Game::Antichess => Variant::Antichess,
            Game::Atomic => Variant::Atomic,
        };
        let pos = VariantPosition::from_setup(variant, setup, CastlingMode::Standard);
        match pos.or_else(PositionError::ignore_invalid_ep_square) {
            Ok(pos) => Ok(Some(pos)),
            Err(error) if error.kinds() == PositionErrorKinds::OPPOSITE_CHECK => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    /// How a game has ended in a position with these moves, for the side to
    /// move. None if it goes on.
    pub fn ended(self, pos: &VariantPosition, moves: &MoveList) -> Option<Dtw> {
        match self {
            // Without a move, a side has won.
            Game::Antichess if moves.is_empty() => Some(Dtw::Win(0)),
            Game::Antichess => is_dead(pos).then_some(Dtw::Draw),
            // Its king is gone, or can't escape.
            Game::Atomic if pos.is_variant_end() => Some(Dtw::Loss(0)),
            Game::Atomic if moves.is_empty() && pos.is_check() => Some(Dtw::Loss(0)),
            // Lichess also ends a game that neither side can win. The tables of up
            // to five pieces tell a draw there anyway. shakmaty's rule for that goes
            // too far: a king that two bishops of its own hem in may be mated by one
            // on the other color.
            Game::Atomic => {
                let drawn = moves.is_empty() || pos.board().occupied() == pos.board().kings();
                drawn.then_some(Dtw::Draw)
            }
        }
    }

    /// Whether a win or loss takes so many half-moves that the 50-move rule may
    /// draw the game first. The loser makes the last move of a game in Antichess,
    /// and so a win in n moves takes 2n half-moves and a loss 2n + 1. In Atomic
    /// both take one less.
    pub fn is_long(self, length: Dtw) -> bool {
        let last = u32::from(self == Game::Antichess);
        match length {
            Dtw::Win(moves) => 2 * moves + last > COUNT + 1,
            Dtw::Draw => false,
            Dtw::Loss(moves) => 2 * moves + last > COUNT,
        }
    }
}

/// The endings that a side's captures and promotions lead to.
fn after_antichess(counts: &Counts, side: usize) -> Vec<Counts> {
    let other = 1 - side;
    let mut all = Vec::new();
    for taken in (0..6).map(Some).chain([None]) {
        for promoted in (1..6).map(Some).chain([None]) {
            let mut after = *counts;
            if let Some(kind) = taken {
                // No pawn stands where another promotes.
                if after[other][kind] == 0 || kind == PAWN && promoted.is_some() {
                    continue;
                }
                after[other][kind] -= 1;
            }
            if let Some(kind) = promoted {
                if after[side][PAWN] == 0 {
                    continue;
                }
                after[side][PAWN] -= 1;
                after[side][kind] += 1;
            }
            if after != *counts && after[other] != [0; 6] {
                all.push(after);
            }
        }
    }
    all
}

/// The same for Atomic. A capture takes the piece that makes it too, and any of
/// the others but pawns. If it takes a king, the game is over.
fn after_atomic(counts: &Counts, side: usize) -> Vec<Counts> {
    let other = 1 - side;
    let mut all = Vec::new();
    for by in (0..KING).filter(|&kind| counts[side][kind] > 0) {
        for taken in (0..KING).filter(|&kind| counts[other][kind] > 0) {
            let mut after = *counts;
            after[side][by] -= 1;
            after[other][taken] -= 1;
            let mut left = vec![after];
            for (side, kind) in (0..2).flat_map(|side| (1..KING).map(move |kind| (side, kind))) {
                let fewer = left.iter().flat_map(|after| {
                    (0..after[side][kind]).map(move |count| {
                        let mut fewer = *after;
                        fewer[side][kind] = count;
                        fewer
                    })
                });
                left.extend(fewer.collect::<Vec<_>>());
            }
            all.extend(left.into_iter().filter(|left| Game::Atomic.has(left)));
        }
    }
    if counts[side][PAWN] > 0 {
        all.extend((1..KING).map(|kind| {
            let mut after = *counts;
            after[side][PAWN] -= 1;
            after[side][kind] += 1;
            after
        }));
    }
    all
}

/// Whether Lichess draws Antichess for insufficient material: only bishops and
/// pawns, each side's bishops on one color of square and the two colors
/// different, and every pawn stuck behind a pawn, on its own bishops' color,
/// with no en passant capture to make. shakmaty's rule leaves out the pawns.
pub fn is_dead(pos: &impl Position) -> bool {
    let board = pos.board();
    let pawns = board.pawns();
    if board.occupied() != board.bishops() | pawns {
        return false;
    }
    // The color of square that all of a side's bishops stand on.
    let color = |side: Color| {
        let bishops = board.bishops() & board.by_color(side);
        [Bitboard::LIGHT_SQUARES, Bitboard::DARK_SQUARES]
            .into_iter()
            .find(|&squares| bishops.any() && bishops.is_subset(squares))
    };
    let (Some(white), Some(black)) = (color(Color::White), color(Color::Black)) else {
        return false;
    };
    let white_pawns = pawns & board.white();
    let black_pawns = pawns & board.black();
    // On their own bishops' color, pawns can neither capture nor be captured.
    white != black
        && white_pawns.is_subset(white)
        && black_pawns.is_subset(black)
        && white_pawns.shift(8).is_subset(pawns)
        && black_pawns.shift(-8).is_subset(pawns)
        && pos.ep_square(EnPassantMode::Legal).is_none()
}

#[cfg(test)]
mod tests {
    use shakmaty::fen::Fen;

    use super::*;
    use crate::reader::{counts, name};

    /// Every ending that a side may leave behind, by the pieces that it and the
    /// other side lose or get.
    #[test]
    fn an_ending_leads_to_these() {
        let next = |game: Game, ending: &str| {
            let next = game.next(&counts(ending).unwrap()).into_iter();
            let mut all: Vec<_> = next
                .map(|(after, to_move)| format!("{} {to_move}", name(&after)))
                .collect();
            all.sort();
            all.dedup();
            all.join(", ")
        };
        assert_eq!(
            next(Game::Antichess, "RPvK"),
            "KRvK 1, PvK 0, QRvK 1, RBvK 1, RNvK 1, RRvK 1, RvK 0"
        );
        // The rook takes the knight, and maybe the bishop with it. The knight
        // takes one, and maybe the other.
        assert_eq!(
            next(Game::Atomic, "KRBvKN"),
            "KBvK 0, KBvK 1, KRvK 0, KRvK 1"
        );
        assert_eq!(
            next(Game::Atomic, "KRPvKP"),
            "KPvK 0, KPvK 1, KQRvKP 1, KRBvKP 1, KRNvKP 1, KRPvKB 0, KRPvKN 0, KRPvKQ 0, \
             KRPvKR 0, KRRvKP 1, KRvK 0, KRvK 1"
        );
        assert_eq!(next(Game::Atomic, "KQvK"), "");
    }

    /// Mate, stalemate and the kings alone end a game of Atomic. Bishops that
    /// can't blow each other up don't: here Black mates on e5.
    #[test]
    fn atomic_ends_with_these() {
        let ended = |fen: &str| {
            let fen: Fen = fen.parse().unwrap();
            let pos = Game::Atomic.position(fen.into_setup()).unwrap().unwrap();
            Game::Atomic.ended(&pos, &pos.legal_moves())
        };
        assert_eq!(ended("8/8/3k4/8/8/8/B6b/KB6 b - - 0 1"), None);
        let mate = ended("8/8/3k4/4b3/8/8/B7/KB6 w - - 0 1");
        assert_eq!(mate, Some(Dtw::Loss(0)));
        let stalemate = ended("8/8/8/8/8/1q6/3k4/K7 w - - 0 1");
        assert_eq!(stalemate, Some(Dtw::Draw));
        assert_eq!(ended("8/8/3k4/8/8/8/8/K7 w - - 0 1"), Some(Dtw::Draw));
    }

    /// What takes more than 100 half-moves is long.
    #[test]
    fn the_rule_may_draw_what_is_long() {
        for (game, win, loss) in [(Game::Antichess, 50, 49), (Game::Atomic, 50, 50)] {
            let ends = [win, win + 1].map(Dtw::Win);
            assert_eq!(ends.map(|length| game.is_long(length)), [false, true]);
            let ends = [loss, loss + 1].map(Dtw::Loss);
            assert_eq!(ends.map(|length| game.is_long(length)), [false, true]);
            assert!(!game.is_long(Dtw::Draw));
        }
    }
}
