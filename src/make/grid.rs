//! How the maker numbers an ending's positions, and how pieces go from one to
//! another.
//!
//! One piece that is no pawn makes the rows: a row is its 64 squares, with the
//! other pieces where they stand. So the solver goes through 64 positions at
//! once, as the bits of a word. The other pieces are numbered as in a table,
//! the pawns first, or without any a group that the symmetries turn. Positions
//! with the same pawns are a slice, which only a pawn's move leaves.

use std::cmp::Reverse;

use shakmaty::{Bitboard, Board, Color, Role, Setup, Square};

use crate::reader::{self, Counts, Group, Leaders, OVER, TURNED};

/// Where the pieces of each side and kind stand.
pub type Place = [[Bitboard; 6]; 2];

/// The pieces of a board, White's first.
pub fn place(board: &Board) -> Place {
    [Color::White, Color::Black].map(|color| Role::ALL.map(|role| board.by_piece(role.of(color))))
}

/// A board with these pieces and a side to move.
pub fn setup(place: &Place, to_move: usize) -> Setup {
    let mut setup = Setup::empty();
    setup.turn = Color::from_white(to_move == 0);
    for (color, side) in [Color::White, Color::Black].into_iter().zip(place) {
        for (role, &set) in Role::ALL.into_iter().zip(side) {
            for square in set {
                setup.board.set_piece_at(square, role.of(color));
            }
        }
    }
    setup
}

/// The squares that a symmetry takes a set to.
pub fn turn(symmetry: usize, set: Bitboard) -> Bitboard {
    Bitboard(reader::turn(symmetry, set.0))
}

/// The squares for each way that a group's pieces may stand in, numbered by an
/// order of the squares.
pub fn sets(group: Group, squares: &[u8]) -> Vec<Bitboard> {
    let square = |place: Square| Square::new(squares[place as usize].into());
    let sets = group.sets().into_iter();
    sets.map(|places| Bitboard(places).into_iter().map(square).collect())
        .collect()
}

/// The number of the way that a group's pieces stand in, by the natural order
/// of the squares.
#[inline]
fn way(group: Group, set: Bitboard) -> usize {
    group.way(set.0 >> group.board().start)
}

/// By a group's way and by symmetry, the way that the symmetry makes of it.
/// Pawns allow the first two alone, and the others stay 0.
pub fn images(group: Group, sets: &[Bitboard], way: impl Fn(Bitboard) -> usize) -> Vec<[u32; 8]> {
    let symmetries = if group.is_pawns() { 2 } else { 8 };
    let image = |set, symmetry| {
        if symmetry < symmetries {
            way(turn(symmetry, set)) as u32
        } else {
            0
        }
    };
    let images = sets
        .iter()
        .map(|&set| std::array::from_fn(|i| image(set, i)));
    images.collect()
}

/// So many rows that follow each other are one thread's work at a time.
pub const BLOCK: usize = 4096;

/// The kinds in the order of `Role::ALL`, by how far they go.
const REACH: [u8; 6] = [0, 1, 3, 4, 5, 2];

/// For the four directions of a bishop, the four of a rook and the eight jumps
/// of a knight: the files and ranks of a step.
const STEPS: [(i8, i8); 16] = [
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 2),
    (2, 1),
    (2, -1),
    (1, -2),
    (-1, -2),
    (-2, -1),
    (-2, 1),
    (-1, 2),
];

/// The squares from each one on in each direction, and how many there are.
static RAYS: [[([u8; 7], u8); 64]; 16] = {
    let mut rays = [[([0; 7], 0); 64]; 16];
    let mut at = 0;
    while at < 16 * 64 {
        let (direction, from) = (at / 64, at % 64);
        let (files, ranks) = STEPS[direction];
        let (mut file, mut rank) = ((from % 8) as i8 + files, (from / 8) as i8 + ranks);
        let ray = &mut rays[direction][from];
        while file >= 0 && file < 8 && rank >= 0 && rank < 8 && ray.1 < 7 {
            ray.0[ray.1 as usize] = (8 * rank + file) as u8;
            ray.1 += 1;
            file += files;
            rank += ranks;
        }
        at += 1;
    }
    rays
};

/// By direction, how far a step goes in square numbers, and from which squares
/// it stays on the board.
const SHIFTS: [(u32, u64); 16] = {
    let mut shifts = [(0, 0); 16];
    let mut at = 0;
    while at < 16 * 64 {
        let (direction, from) = (at / 64, at % 64);
        let (files, ranks) = STEPS[direction];
        shifts[direction].0 = (8 * ranks + files).rem_euclid(64) as u32;
        let (file, rank) = ((from % 8) as i8 + files, (from / 8) as i8 + ranks);
        if file >= 0 && file < 8 && rank >= 0 && rank < 8 {
            shifts[direction].1 |= 1 << from;
        }
        at += 1;
    }
    shifts
};

/// The directions of a piece that is no pawn, and how many steps it goes.
#[inline(always)]
fn directions(kind: usize) -> (std::ops::Range<usize>, usize) {
    match kind {
        1 => (8..16, 1),
        2 => (0..4, 7),
        3 => (4..8, 7),
        4 => (0..8, 7),
        _ => (0..8, 1),
    }
}

/// Goes along each ray of a piece on `from`, with each square as a bit, to the
/// first that is taken, that one too. `f` gets the squares passed before it,
/// and whether it is the ray's first; it returns whether to go on, as this
/// does.
#[inline(always)]
pub fn rays(
    kind: usize,
    from: Square,
    taken: Bitboard,
    mut f: impl FnMut(Square, u64) -> bool,
) -> bool {
    let (directions, steps) = directions(kind);
    for direction in directions {
        let (squares, count) = &RAYS[direction][from as usize];
        let mut passed = 0;
        for &to in &squares[..usize::from(*count).min(steps)] {
            let to = Square::new(to.into());
            if !f(to, passed) {
                return false;
            }
            if taken.contains(to) {
                break;
            }
            passed |= 1 << to as u64;
        }
    }
    true
}

/// The squares that a piece on one of `set` goes to over free ones, `steps` at
/// most.
#[inline(always)]
pub fn slide(kind: usize, set: u64, free: u64, steps: usize) -> u64 {
    let (directions, most) = directions(kind);
    let mut all = 0;
    for direction in directions {
        let (by, from) = SHIFTS[direction];
        let mut at = set;
        for _ in 0..most.min(steps) {
            at = (at & from).rotate_left(by) & free;
            if at == 0 {
                break;
            }
            all |= at;
        }
    }
    all
}

/// The symmetry that undoes one.
#[inline]
pub fn back(symmetry: usize) -> usize {
    if symmetry & 4 != 0 {
        4 | (symmetry & 1) << 1 | (symmetry & 2) >> 1
    } else {
        symmetry
    }
}

/// `turn` for a row's squares.
#[inline]
pub fn turn_row(symmetry: usize, mut squares: u64) -> u64 {
    if symmetry & 1 != 0 {
        squares = squares.reverse_bits().swap_bytes();
    }
    if symmetry & 2 != 0 {
        squares = squares.swap_bytes();
    }
    if symmetry & 4 != 0 {
        squares = Bitboard(squares).flip_diagonal().0;
    }
    squares
}

pub struct Grid {
    pub counts: Counts,
    /// The side and kind of the piece that makes the rows. None if there are
    /// only pawns, and a row is one position.
    pub piece: Option<(usize, usize)>,
    /// The other pieces. Of several of the rows' kind, all but one are here.
    groups: Vec<Group>,
    /// How many of the groups are pawns.
    pawns: usize,
    /// By group, the ways it stands, and how many rows a step from one to the
    /// next goes.
    sets: Vec<Vec<Bitboard>>,
    strides: Vec<usize>,
    /// The ways of the first group that stand for others.
    leaders: &'static Leaders,
    /// Where there are no pawns, by group and way, the way that each symmetry
    /// makes of it.
    turned: Vec<Vec<[u32; 8]>>,
    pub slices: usize,
    /// The rows of a slice.
    pub rows: usize,
}

/// The pieces of a row but its own.
pub struct Spot {
    pub place: Place,
    pub taken: Bitboard,
    ways: [usize; 6],
}

impl Grid {
    pub fn new(counts: Counts) -> Grid {
        let mut groups = Group::all(&counts);
        let reach = |group: &Group| Reverse(REACH[usize::from(group.kind)]);
        // The piece that goes the farthest among those alone of their kind.
        let piece = groups
            .iter_mut()
            .filter(|group| !group.is_pawns())
            .min_by_key(|group| (group.count > 1, reach(group)))
            .map(|group| {
                group.count -= 1;
                (usize::from(group.side), usize::from(group.kind))
            });
        groups.retain(|group| group.count > 0);
        groups.sort_by_key(|group| {
            let pawns = group.is_pawns();
            (!pawns, group.count > 1, Reverse(reach(group)))
        });
        let pawns = groups.iter().filter(|group| group.is_pawns()).count();
        let natural = |&group: &Group| sets(group, &group.board().collect::<Vec<_>>());
        let mut sets: Vec<Vec<Bitboard>> = groups.iter().map(natural).collect();
        let mut turned = Vec::new();
        if pawns == 0 {
            let each = groups.iter().zip(&sets);
            turned.extend(each.map(|(&group, sets)| images(group, sets, |set| way(group, set))));
        }
        let leaders = Leaders::of(groups[0]);
        sets[0] = leaders
            .kept
            .iter()
            .map(|&way| sets[0][way as usize])
            .collect();
        let mut strides = vec![1; groups.len()];
        for i in (1..groups.len()).rev() {
            strides[i - 1] = strides[i] * sets[i].len();
        }
        let rows = strides[0] * sets[0].len();
        let slices = sets[..pawns].iter().map(Vec::len).product();
        Grid {
            counts,
            piece,
            groups,
            pawns,
            sets,
            strides,
            leaders,
            turned,
            slices,
            rows: rows / slices,
        }
    }

    /// How many sides have pawns.
    pub fn pawns(&self) -> usize {
        self.pawns
    }

    /// The positions of a row.
    pub fn width(&self) -> usize {
        if self.piece.is_some() { 64 } else { 1 }
    }

    pub fn positions(&self) -> usize {
        self.slices * self.rows * self.width()
    }

    /// The pieces of a row, the first of all from 0. None if two share a square.
    #[inline]
    pub fn spot(&self, mut row: usize) -> Option<Spot> {
        let mut spot = Spot {
            place: Place::default(),
            taken: Bitboard::EMPTY,
            ways: [0; 6],
        };
        for (i, group) in self.groups.iter().enumerate() {
            let way = row / self.strides[i];
            row %= self.strides[i];
            let set = self.sets[i][way];
            if spot.taken.intersect(set).any() {
                return None;
            }
            spot.taken |= set;
            spot.ways[i] = way;
            spot.place[usize::from(group.side)][usize::from(group.kind)] = set;
        }
        Some(spot)
    }

    /// The row of a place, which leaves out the rows' piece, and the symmetry
    /// that turns the board to it. `flip`: the sides are in the other order.
    #[inline]
    pub fn row(&self, place: &Place, flip: bool) -> (usize, usize) {
        let set = |group: &Group| {
            place[usize::from(group.side) ^ usize::from(flip)][usize::from(group.kind)]
        };
        let over = if flip { OVER } else { 0 };
        let first = &self.groups[0];
        let (leader, symmetries) = self.leaders.to[way(*first, turn(over, set(first)))];
        // Any of them will do: the rows that they lead to have the same values.
        let symmetry = symmetries.trailing_zeros() as usize ^ over;
        let mut row = leader as usize * self.strides[0];
        for (group, stride) in self.groups.iter().zip(&self.strides).skip(1) {
            row += way(*group, turn(symmetry, set(group))) * stride;
        }
        (row, symmetry)
    }

    /// The number of a position by where all its pieces stand.
    #[inline]
    pub fn position(&self, place: &Place, flip: bool) -> usize {
        let Some((side, kind)) = self.piece else {
            return self.row(place, flip).0;
        };
        let mut others = *place;
        let square = others[side ^ usize::from(flip)][kind]
            .pop_front()
            .expect("the rows' piece");
        let (row, symmetry) = self.row(&others, flip);
        64 * row + usize::from(TURNED[symmetry][square as usize])
    }

    /// What all the pieces of a kind add to `position`, for one of their ways
    /// and by the symmetry that turns the board. Those that hold the first
    /// group settle that symmetry, and add nothing for another.
    pub fn adds(&self, group: Group, mut set: Bitboard) -> ([usize; 8], Option<usize>) {
        let (side, kind) = (usize::from(group.side), usize::from(group.kind));
        let mut adds = [0; 8];
        if self.piece == Some((side, kind)) {
            let square = set.pop_front().expect("the rows' piece");
            adds = std::array::from_fn(|symmetry| TURNED[symmetry][square as usize].into());
        }
        let alike = |other: &Group| (other.side, other.kind) == (group.side, group.kind);
        let Some(at) = self.groups.iter().position(alike) else {
            return (adds, None);
        };
        let (group, step) = (self.groups[at], self.width() * self.strides[at]);
        if at == 0 {
            let (leader, symmetries) = self.leaders.to[way(group, set)];
            let symmetry = symmetries.trailing_zeros() as usize;
            adds[symmetry] += leader as usize * step;
            return (adds, Some(symmetry));
        }
        // Pawns only allow the mirror image.
        let symmetries = if self.pawns > 0 { 2 } else { 8 };
        for (symmetry, add) in adds.iter_mut().enumerate().take(symmetries) {
            *add += way(group, turn(symmetry, set)) * step;
        }
        (adds, None)
    }

    /// Where the rows' piece may stand in a row, or the first bit for a row
    /// without one.
    pub fn free(&self, spot: &Spot) -> u64 {
        if self.piece.is_some() {
            !spot.taken.0
        } else {
            1
        }
    }

    /// A place with the rows' piece on a square too.
    pub fn with(&self, place: &Place, square: Square) -> Place {
        let mut place = *place;
        if let Some((side, kind)) = self.piece {
            place[side][kind] |= square;
        }
        place
    }

    /// Goes through the moves without a capture that a side's pieces make from
    /// a row, or made to it, but its pawns and the rows' piece. `f` gets the
    /// other row, the symmetry that turns the board to it and the squares of
    /// the rows' piece that leave the way free, and returns whether to go on.
    #[inline(always)]
    pub fn moves(
        &self,
        row: usize,
        spot: &Spot,
        side: usize,
        mut f: impl FnMut(usize, usize, u64) -> bool,
    ) {
        for (i, group) in self.groups.iter().enumerate().skip(self.pawns) {
            if usize::from(group.side) != side {
                continue;
            }
            let kind = usize::from(group.kind);
            let set = spot.place[side][kind];
            let base = row - spot.ways[i] * self.strides[i];
            for from in set {
                let others = set ^ Bitboard::from_square(from);
                let go_on = rays(kind, from, spot.taken, |to, passed| {
                    if spot.taken.contains(to) {
                        return true;
                    }
                    let free = !(passed | 1 << to as u64);
                    let way = way(*group, others | to);
                    if i > 0 || self.pawns > 0 {
                        return f(base + way * self.strides[i], 0, free);
                    }
                    let (leader, turns) = self.leaders.to[way];
                    (0..8)
                        .filter(|symmetry| turns >> symmetry & 1 != 0)
                        .all(|symmetry| {
                            let mut row = leader as usize * self.strides[0];
                            for j in 1..self.groups.len() {
                                let way = self.turned[j][spot.ways[j]][symmetry];
                                row += way as usize * self.strides[j];
                            }
                            f(row, symmetry, free)
                        })
                });
                if !go_on {
                    return;
                }
            }
        }
    }

    /// How far a slice's pawns have gone, which each move of one adds to.
    pub fn advance(&self, slice: usize) -> u32 {
        let mut left = slice * self.rows;
        let mut ranks = 0;
        for i in 0..self.pawns {
            let set = self.sets[i][left / self.strides[i]];
            left %= self.strides[i];
            for square in set {
                let rank = square.rank() as u32;
                ranks += if self.groups[i].side == 0 {
                    rank
                } else {
                    7 - rank
                };
            }
        }
        ranks
    }
}
