//! Reads the values of an ending back from its table, and works out those that
//! a move settles which a reader looks up, as a table leaves them out.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use shakmaty::{Bitboard, Square};

use super::around::{Around, Row};
use super::grid::{BLOCK, Grid, Place};
use super::{CURSED, DRAW, LONGEST, STANDS};
use crate::reader::{Dtw, Kind, Order, PART, TURNED, Wdl};
use crate::tables::Mapped;
use crate::threads::{each, share};
use crate::unpack::unpack;

/// Writes the values with a side to move in the grid's order, on so many
/// threads. `around` knows what the moves to look up lead to. They are those that
/// solving the ending gives, also where there is no position, but for stalemates,
/// which are draws here.
pub fn read(
    own: &Mapped,
    to_move: usize,
    grid: &Grid,
    around: &Around,
    values: &mut [u8],
    threads: usize,
) -> Result<(), String> {
    let side = &own.table.sides[to_move];
    let positions = side.order.positions();
    // Where one side alone has pawns, both orders begin with them, and slices
    // that follow each other in one do so in the other. So many are gone
    // through at once as fill a part for each thread.
    let step = if grid.pawns() == 1 {
        (threads * PART * grid.slices / positions).clamp(1, grid.slices)
    } else {
        grid.slices
    };
    let too_long = AtomicBool::new(false);
    let length = |value| match Dtw::of(value) {
        Dtw::Draw => DRAW,
        Dtw::Win(moves) if moves < LONGEST.into() => moves as u8,
        Dtw::Loss(moves) if moves < LONGEST.into() => !(moves as u8),
        _ => {
            too_long.store(true, Relaxed);
            DRAW
        }
    };
    let known = |value| match own.table.kind {
        Kind::Dtw => length(value),
        Kind::Wdl => match Wdl::of(value) {
            Wdl::Win => STANDS,
            Wdl::CursedWin => CURSED,
            Wdl::Draw => DRAW,
            Wdl::BlessedLoss => !CURSED,
            Wdl::Loss => !STANDS,
        },
        Kind::Dtz => unreachable!("no ending is worked out from these"),
    };
    let places = Places::new(&side.order, grid);
    let width = grid.width();
    let slices = values.chunks_mut(step * grid.rows * width);
    for (slices, values) in (0..grid.slices).step_by(step).zip(slices) {
        let number = |slice: usize| positions * slice / grid.slices;
        let first = number(slices) / PART;
        let last = number(grid.slices.min(slices + step)).div_ceil(PART);
        let parts: Vec<usize> = (first..last).collect();
        let told = each(threads, &parts, |&part| {
            unpack(&own.bytes, side, part, known)
        });
        let blocks = values.chunks_mut(BLOCK * width).enumerate();
        share(threads, blocks, |(block, values)| {
            for (i, values) in values.chunks_mut(width).enumerate() {
                let Some(spot) = grid.spot(slices * grid.rows + block * BLOCK + i) else {
                    values.fill(DRAW);
                    continue;
                };
                let (mut row, open) = around.looked_up(&Row::new(grid, &spot, to_move));
                places.each(&spot.place, open, |square, number| {
                    let value = &mut row[square as usize];
                    *value = (*value).min(told[number / PART - first][number % PART]);
                });
                for square in Bitboard(!grid.free(&spot)) {
                    row[square as usize] = DRAW;
                }
                values.copy_from_slice(&row[..width]);
            }
        });
    }
    if too_long.into_inner() {
        return Err(format!(
            "a win takes {LONGEST} moves or more, too many for this program"
        ));
    }
    Ok(())
}

/// Finds a row's positions in a table.
struct Places<'a> {
    grid: &'a Grid,
    order: &'a Order,
    /// How far apart the ways of each group are.
    strides: Vec<usize>,
    /// Which group is the rows' piece, if it is the only one of its kind.
    piece: Option<usize>,
}

impl<'a> Places<'a> {
    fn new(order: &'a Order, grid: &'a Grid) -> Places<'a> {
        let groups = order.groups();
        let mut strides = vec![1; groups.len()];
        for i in (1..groups.len()).rev() {
            strides[i - 1] = strides[i] * groups[i].ways as usize;
        }
        let alone = |(side, kind): (usize, usize)| {
            groups.iter().position(|own| {
                let group = own.group;
                (group.side.into(), group.kind.into(), group.count) == (side, kind, 1)
            })
        };
        Places {
            grid,
            order,
            strides,
            piece: grid.piece.and_then(alone),
        }
    }

    /// Gives `f` the numbers of the positions with the rows' piece on each of
    /// the squares.
    fn each(&self, place: &Place, squares: u64, mut f: impl FnMut(Square, usize)) {
        let Some(piece) = self.piece else {
            for square in Bitboard(squares) {
                let place = self.grid.with(place, square);
                f(
                    square,
                    self.order.number(false, |side, kind| place[side][kind].0),
                );
            }
            return;
        };
        let groups = self.order.groups();
        let set = |i: usize| {
            let group = groups[i].group;
            place[usize::from(group.side)][usize::from(group.kind)].0
        };
        let last = groups.len() - 1;
        // The last group's order may depend on where the rows' piece stands.
        let near = self.order.near.as_ref().filter(|near| near.to == piece);
        let moves = |symmetry: usize, square: usize| {
            let places = near.map(|near| near.places(symmetry, 1 << square));
            places.map_or(0, |places| groups[last].way_by(places, symmetry, set(last)))
        };
        // What the other pieces add but for the first group.
        let others = |symmetry: usize| -> usize {
            (1..groups.len())
                .filter(|&i| i != piece && (i != last || near.is_none()))
                .map(|i| self.order.way(i, symmetry, set) * self.strides[i])
                .sum()
        };
        let first = |set: u64| {
            let (leader, symmetries) = self.order.leaders.to[self.order.way(0, 0, |_| set)];
            let symmetries = Bitboard(symmetries.into()).into_iter();
            (
                leader as usize * self.strides[0],
                symmetries.map(usize::from),
            )
        };
        if piece == 0 {
            let others: [usize; 8] = std::array::from_fn(others);
            for square in Bitboard(squares) {
                let (leader, symmetries) = first(1 << square as u64);
                let each = symmetries.map(|own| others[own] + moves(own, square as usize));
                f(square, leader + each.min().expect("a symmetry"));
            }
            return;
        }
        let mut least = [usize::MAX; 64];
        let (leader, symmetries) = first(set(0));
        for symmetry in symmetries {
            let base = leader + others(symmetry);
            let places = self.order.places(piece, symmetry, set);
            let turned = &TURNED[symmetry];
            for square in Bitboard(squares) {
                let square = square as usize;
                let place = usize::from(places[usize::from(turned[square])]);
                let number = base + place * self.strides[piece] + moves(symmetry, square);
                least[square] = least[square].min(number);
            }
        }
        for square in Bitboard(squares) {
            f(square, least[square as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::{Group, counts};

    /// A row's numbers are those of its positions, whatever the table's order:
    /// with the rows' piece first, after another and beside one of its kind,
    /// with pawns of either side, and with pawns alone. The last group may be
    /// near to any other, the rows' piece too.
    #[test]
    fn a_row_has_the_numbers_of_its_positions() {
        for name in ["KRvN", "RRvK", "KKvK", "KPvK", "KvPP", "PPvP"] {
            let grid = Grid::new(counts(name).unwrap());
            let mut groups = Group::all(&grid.counts);
            for turn in 0..groups.len() {
                groups.rotate_left(1);
                // The squares in another order too.
                let ordered = groups.iter().enumerate().map(|(i, &group)| {
                    let orders = (0..if i > 0 { 64 } else { 1 }).flat_map(|other| {
                        let mut squares: Vec<u8> = group.board().collect();
                        if i > 0 {
                            squares.rotate_left((5 * turn + i + 7 * other) % 48);
                            squares.reverse();
                        }
                        squares
                    });
                    (group, orders.collect())
                });
                let ordered: Vec<_> = ordered.collect();
                let single = |&i: &usize| groups[i].count == 1;
                let near = (0..groups.len() - 1).filter(single).map(Some);
                for near in [None].into_iter().chain(near) {
                    let Some(order) = Order::new(&ordered, near) else {
                        assert!(name.contains('P'));
                        continue;
                    };
                    let places = Places::new(&order, &grid);
                    let mut seen = 0;
                    for row in (0..grid.slices * grid.rows).step_by(7) {
                        let Some(spot) = grid.spot(row) else {
                            continue;
                        };
                        places.each(&spot.place, grid.free(&spot), |square, number| {
                            let place = grid.with(&spot.place, square);
                            let expected = order.number(false, |side, kind| place[side][kind].0);
                            assert_eq!(number, expected, "{name} {row} {square} {near:?}");
                            seen += 1;
                        });
                    }
                    assert!(seen > 80, "{name}: {seen}");
                }
            }
        }
    }
}
