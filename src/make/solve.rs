//! Works out the values of a slice.
//!
//! What captures and pawn moves lead to is known (`around`). From there each
//! side's wins are found by themselves, a move longer at a time: a position
//! that the other side loses gives wins to those before it, and one from which
//! every move leads to such wins is lost in turn. What neither side wins is
//! drawn.
//!
//! In Atomic a position counts as won too if the side to move could take the
//! king, so that no move to it counts. Without a move that does, a side has lost
//! if it is in check, and else it is a draw.
//!
//! By the 50-move rule it goes the same way, but in half-moves, and only up to
//! the next capture or pawn's move, which begins the rule's count anew, or to
//! the game's end. What nobody has won by the last one that counts is drawn.
//!
//! Several threads go through the same steps together, each with rows of its
//! own. Where one's rows tell something of another's, it leaves a note, which
//! is read in the step after. So the values don't depend on their number.

use std::sync::Barrier;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use shakmaty::Bitboard;

use super::around::{Around, Row, STALEMATE};
use super::grid::{BLOCK, Grid, Spot, back, slide, turn_row};
use super::{DRAW, LONGEST};
use crate::rules::COUNT;

/// Some of the rows, which one thread works on.
struct Block<'a> {
    /// The first, among those of the slice.
    first: usize,
    values: [&'a mut [u8]; 2],
    /// For the attacker's and the defender's values, when a row's next one from
    /// outside counts.
    next: [Vec<u8>; 2],
    /// The defender to move: the squares with a capture or a pawn's move that
    /// doesn't lose yet.
    held: Vec<u64>,
}

/// What the threads read of each other's rows: squares, by row.
struct Notes {
    /// Where the game goes on and nothing is settled yet, by the side to move.
    open: [Vec<AtomicU64>; 2],
    /// The attacker to move: what it wins within the moves gone through, and
    /// what it has come to win since, by whether the moves are odd that the
    /// losses took.
    won: Vec<AtomicU64>,
    fresh: [Vec<AtomicU64>; 2],
    /// The defender to move: what may have come to be lost.
    asked: Vec<AtomicU64>,
    /// Whether several threads write at once.
    shared: bool,
}

/// The squares with a value.
#[inline]
fn equal(row: &[u8; 64], value: u8) -> u64 {
    let mut all = 0;
    for (i, eight) in row.as_chunks::<8>().0.iter().enumerate() {
        // A byte that is 0 here gets its highest bit, and the product gathers
        // those.
        let other = u64::from_le_bytes(*eight) ^ u64::from_le_bytes([value; 8]);
        let low = 0x7f7f_7f7f_7f7f_7f7f;
        let same = !(((other & low) + low) | other | low);
        all |= (same >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56 << (8 * i);
    }
    all
}

/// In how many moves, `from` at least, the next of a row's wins comes, or for
/// `losses` the next of its losses. `u8::MAX` if there is none.
#[inline]
fn upcoming(row: &[u8; 64], from: u8, losses: bool) -> u8 {
    let flip = if losses { u8::MAX } else { 0 };
    let moves = row.iter().map(|&value| {
        let moves = value ^ flip;
        if (from..=LONGEST).contains(&moves) {
            moves
        } else {
            u8::MAX
        }
    });
    moves.fold(u8::MAX, u8::min)
}

fn set(row: &mut [u8; 64], squares: u64, value: u8) {
    for square in Bitboard(squares) {
        row[square as usize] = value;
    }
}

/// Takes the squares of a note, which nobody writes to meanwhile.
#[inline]
fn take(note: &AtomicU64) -> u64 {
    let squares = note.load(Relaxed);
    if squares != 0 {
        note.store(0, Relaxed);
    }
    squares
}

impl Notes {
    /// Adds squares to a note.
    #[inline]
    fn add(&self, note: &AtomicU64, squares: u64) {
        if self.shared {
            note.fetch_or(squares, Relaxed);
        } else {
            note.store(note.load(Relaxed) | squares, Relaxed);
        }
    }
}

/// Works out the values of a slice by the side to move, on so many threads.
/// `by_rule`: in how many half-moves a side wins by the 50-move rule, up to the
/// next capture or pawn's move.
pub fn solve(
    grid: &Grid,
    around: &Around,
    slice: usize,
    by_rule: bool,
    threads: usize,
    [first, second]: [&mut [u8]; 2],
) {
    let none = || (0..grid.rows).map(|_| AtomicU64::new(0)).collect();
    let notes = Notes {
        open: [none(), none()],
        won: none(),
        fresh: [none(), none()],
        asked: none(),
        shared: threads > 1,
    };
    let mut parts: Vec<Vec<Block>> = (0..threads).map(|_| Vec::new()).collect();
    let size = BLOCK * grid.width();
    let values = first.chunks_mut(size).zip(second.chunks_mut(size));
    for (i, (first, second)) in values.enumerate() {
        // The blocks of a thread lie all over the slice, as some parts of one
        // take longer than others.
        parts[i % threads].push(Block {
            first: i * BLOCK,
            values: [first, second],
            next: [Vec::new(), Vec::new()],
            held: Vec::new(),
        });
    }
    let steps = Steps {
        grid,
        around,
        slice,
        by_rule,
        notes: &notes,
        barrier: Barrier::new(threads),
        last: [AtomicU32::new(0), AtomicU32::new(0)],
    };
    let run = |mut blocks: Vec<Block>| {
        for block in &mut blocks {
            steps.start(block);
        }
        // Pawns alone only make moves whose values are known.
        if grid.piece.is_some() {
            steps.settle(&mut blocks, 0);
            steps.settle(&mut blocks, 1);
            for block in &mut blocks {
                steps.draw(block);
            }
        }
    };
    std::thread::scope(|scope| {
        let own = parts.pop().expect("a thread");
        for part in parts {
            scope.spawn(|| run(part));
        }
        run(own);
    });
}

struct Steps<'a> {
    grid: &'a Grid,
    around: &'a Around<'a>,
    slice: usize,
    by_rule: bool,
    notes: &'a Notes,
    barrier: Barrier,
    /// By attacker, the moves to go through at least, as far as is known.
    last: [AtomicU32; 2],
}

impl Steps<'_> {
    /// The pieces of one of the slice's rows but its own.
    #[inline]
    fn spot(&self, row: usize) -> Option<Spot> {
        self.grid.spot(self.slice * self.grid.rows + row)
    }

    /// What the rows start from, with either side to move.
    fn start(&self, block: &mut Block) {
        let width = self.grid.width();
        for i in 0..block.values[0].len() / width {
            let row = block.first + i;
            let spot = self.spot(row);
            for side in 0..2 {
                let start = spot.as_ref().map(|spot| {
                    let row = Row::new(self.grid, spot, side);
                    match self.by_rule {
                        true => self.around.start_by_rule(&row),
                        false => self.around.start(&row),
                    }
                });
                let (values, quiet) =
                    start.map_or(([DRAW; 64], 0), |start| (start.values, start.quiet));
                block.values[side][i * width..][..width].copy_from_slice(&values[..width]);
                self.notes.open[side][row].store(quiet, Relaxed);
            }
        }
    }

    /// Settles the positions that `attacker` wins, whichever side is to move.
    fn settle(&self, blocks: &mut [Block], attacker: usize) {
        let open = &self.notes.open[1 - attacker];
        for block in &mut *blocks {
            let next = |side: usize, losses| {
                let rows = block.values[side].as_chunks().0.iter();
                rows.map(|row| upcoming(row, 0, losses)).collect()
            };
            block.next = [next(attacker, false), next(1 - attacker, true)];
            let rows = block.first..block.first + block.next[0].len();
            block.held.clear();
            block
                .held
                .extend(open[rows.clone()].iter().map(|open| open.load(Relaxed)));
            let Notes {
                won, fresh, asked, ..
            } = self.notes;
            for note in [won, asked, &fresh[0], &fresh[1]] {
                note[rows.clone()]
                    .iter()
                    .for_each(|note| note.store(0, Relaxed));
            }
        }
        let last = &self.last[attacker];
        for moves in 0.. {
            // A loss takes as many moves as the win that it leads to, which is
            // found first. In half-moves it takes one more, and so what is won
            // in this step has to wait for the next.
            let losses_first = self.by_rule && moves > 0;
            for losses in [losses_first, !losses_first] {
                let mut more = false;
                for block in &mut *blocks {
                    more |= match losses {
                        true => self.losses(block, attacker, moves),
                        false => self.wins(block, attacker, moves),
                    };
                }
                if more {
                    last.fetch_max(moves + 1, Relaxed);
                }
                self.barrier.wait();
            }
            if last.load(Relaxed) <= moves || self.by_rule && moves == COUNT {
                break;
            }
        }
    }

    /// What the attacker wins in so many moves, and which of the defender's
    /// positions may be lost for it. Returns whether there is more to come.
    fn wins(&self, block: &mut Block, attacker: usize, moves: u32) -> bool {
        let (grid, notes) = (self.grid, self.notes);
        let (owner, kind) = grid.piece.expect("a rows' piece");
        let defender = 1 - attacker;
        let told = moves.min(LONGEST.into()) as u8;
        let mut more = false;
        let values = block.values[attacker].as_chunks_mut::<64>().0;
        for (i, (values, next)) in values.iter_mut().zip(&mut block.next[0]).enumerate() {
            let row = block.first + i;
            let (open, won) = (&notes.open[attacker][row], &notes.won[row]);
            // Those of the step before, but what the rest of that one won.
            let mut new = take(&notes.fresh[(moves as usize + 1) % 2][row]) & open.load(Relaxed);
            if new != 0 {
                set(values, new, told);
            }
            if u32::from(*next) == moves {
                new |= equal(values, told);
                *next = upcoming(values, told + 1, false);
            }
            more |= *next != u8::MAX || self.by_rule && new != 0;
            if new == 0 {
                continue;
            }
            open.store(open.load(Relaxed) & !new, Relaxed);
            won.store(won.load(Relaxed) | new, Relaxed);
            if moves == 0 {
                // All that lead there are gone through in this step anyway.
                continue;
            }
            let spot = self.spot(row).expect("a position of the row");
            let ask = |row: usize, squares: u64| notes.add(&notes.asked[row], squares);
            if owner == defender {
                ask(row, slide(kind, new, !spot.taken.0, 7));
            }
            grid.moves(row, &spot, defender, |row, symmetry, free| {
                ask(row, turn_row(symmetry, new & free));
                true
            });
        }
        more
    }

    /// What the defender loses in so many moves, and which of the attacker's
    /// positions are won for it. Returns whether there is more to come.
    fn losses(&self, block: &mut Block, attacker: usize, moves: u32) -> bool {
        let (grid, notes) = (self.grid, self.notes);
        let (owner, kind) = grid.piece.expect("a rows' piece");
        let defender = 1 - attacker;
        let told = moves.min(LONGEST.into()) as u8;
        let mut more = false;
        let values = block.values[defender].as_chunks_mut::<64>().0;
        let rows = values.iter_mut().zip(&mut block.next[1]);
        for (i, ((values, next), held)) in rows.zip(&mut block.held).enumerate() {
            let row = block.first + i;
            let mut asked = take(&notes.asked[row]);
            let mut lost = 0;
            if u32::from(*next) == moves {
                let new = equal(values, !told);
                lost = new & !*held;
                asked |= new & *held;
                *held &= !new;
                *next = upcoming(values, told + 1, true);
            }
            more |= *next != u8::MAX;
            let open = &notes.open[defender][row];
            let mut new = asked & open.load(Relaxed) & !*held;
            if new | lost == 0 {
                continue;
            }
            let spot = self.spot(row).expect("a position of the row");
            if new != 0 {
                let won = |row: usize| notes.won[row].load(Relaxed);
                if owner == defender {
                    let free = !spot.taken.0;
                    new &= !slide(kind, free & !won(row), free, 7);
                }
                if new != 0 {
                    grid.moves(row, &spot, defender, |row, symmetry, free| {
                        new &= turn_row(back(symmetry), won(row)) | !free;
                        new != 0
                    });
                }
                open.store(open.load(Relaxed) ^ new, Relaxed);
                if moves == 0 {
                    let loses = self.around.loses(&Row::new(grid, &spot, defender));
                    set(values, new & !loses, STALEMATE);
                    new &= loses;
                }
                set(values, new, !told);
                lost |= new;
            }
            if lost == 0 {
                continue;
            }
            let mut win = |row: usize, squares: u64| {
                let new = squares & notes.open[attacker][row].load(Relaxed);
                if new != 0 {
                    notes.add(&notes.fresh[moves as usize % 2][row], new);
                    more = true;
                }
            };
            if owner == attacker {
                win(row, slide(kind, lost, !spot.taken.0, 7));
            }
            grid.moves(row, &spot, attacker, |row, symmetry, free| {
                win(row, turn_row(symmetry, lost & free));
                true
            });
        }
        more
    }

    /// What nobody has won is drawn.
    fn draw(&self, block: &mut Block) {
        for (values, open) in block.values.iter_mut().zip(&self.notes.open) {
            let rows = values.as_chunks_mut().0.iter_mut();
            for (row, open) in rows.zip(&open[block.first..]) {
                set(row, open.load(Relaxed), DRAW);
            }
        }
    }
}
