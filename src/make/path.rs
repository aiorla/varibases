//! Finds an order of a group's squares in which the values of a table seldom
//! change from one to the next, so that they pack well.

use shakmaty::{Bitboard, Square};

use super::UNTOLD;
use super::arrange::Known;
use super::grid::{Grid, Place};
use crate::reader::Group;

/// How carefully an order is looked for.
#[derive(Clone, Copy)]
pub struct Care {
    /// Two squares are compared with the other pieces in so many places, or
    /// fewer where there are no more.
    pub places: usize,
    /// The order is the best that comes from so many first squares.
    pub starts: usize,
}

/// How far each square is from each other, and one point more, which is next to
/// all of them.
type Apart = [[u32; 65]; 65];

/// The squares of a group along a short path. Two are as far apart as often as
/// it matters on which of them the piece stands. Some of the other groups may
/// only stand in the ways that are given.
pub fn squares(
    grid: &Grid,
    known: Known,
    group: Group,
    within: &[(Group, Vec<Bitboard>)],
    care: Care,
) -> Vec<u8> {
    let columns = columns(grid, known, group, within, care.places);
    let end = columns.len();
    let mut apart: Apart = [[0; 65]; 65];
    for (a, column) in columns.iter().enumerate() {
        for (b, other) in columns[..a].iter().enumerate() {
            let share = differing(column, other);
            (apart[a][b], apart[b][a]) = (share, share);
        }
    }
    let tours = (0..care.starts).map(|start| {
        let mut tour = vec![end, start * end / care.starts];
        while tour.len() <= end {
            let last = tour[tour.len() - 1];
            let left = (0..end).filter(|point| !tour.contains(point));
            tour.extend(left.min_by_key(|&point| apart[last][point]));
        }
        // From the point that is next to all and back to it.
        tour.push(end);
        shorten(&apart, tour)
    });
    let (_, best) = tours.min().expect("a tour");
    let squares: Vec<u8> = group.board().collect();
    best[1..=end].iter().map(|&point| squares[point]).collect()
}

/// By square of a group, its values with the other pieces in the same places,
/// which are drawn the same way every time: the best that a table may tell, and
/// the worst.
fn columns(
    grid: &Grid,
    known: Known,
    group: Group,
    within: &[(Group, Vec<Bitboard>)],
    places: usize,
) -> Vec<[Vec<u8>; 2]> {
    let mut state = 1u64;
    let mut random = |most: usize| {
        state = state
            .wrapping_mul(0x5851_f42d_4c95_7f2d)
            .wrapping_add(0x1405_7b7e_f767_814f);
        (((state >> 33) * most as u64) >> 31) as u32
    };
    let mut others = Group::all(&grid.counts);
    for other in &mut others {
        other.count -= u8::from(*other == group);
    }
    let ways = |other: &Group| within.iter().find(|(own, _)| own == other);
    let each = others.iter().map(|other| match ways(other) {
        Some((_, ways)) => ways.len(),
        None => other.board().len().pow(other.count.into()),
    });
    let places = places.min(each.product());
    let mut columns = vec![[(); 2].map(|()| Vec::with_capacity(places)); group.board().len()];
    while columns[0][0].len() < places {
        let (mut place, mut taken) = (Place::default(), Bitboard::EMPTY);
        let mut apart = true;
        for other in &others {
            let own = &mut place[usize::from(other.side)][usize::from(other.kind)];
            if let Some((_, ways)) = ways(other) {
                let set = ways[random(ways.len()) as usize];
                apart &= taken.is_disjoint(set);
                taken |= set;
                *own |= set;
                continue;
            }
            let board = other.board();
            for _ in 0..other.count {
                let square = Square::new(u32::from(board.start) + random(board.len()));
                apart &= !taken.contains(square);
                taken |= square;
                *own |= square;
            }
        }
        if !apart {
            continue;
        }
        for ([best, worst], square) in columns.iter_mut().zip(group.board()) {
            let square = Square::new(square.into());
            let mut place = place;
            place[usize::from(group.side)][usize::from(group.kind)] |= square;
            let (value, worse) = match taken.contains(square) {
                true => (UNTOLD, false),
                false => known.of(grid.position(&place, false)),
            };
            let value = known.plain[usize::from(value)];
            best.push(value);
            worst.push(if worse { u8::MAX } else { value });
        }
    }
    columns
}

/// How many of the values that two squares both have can't be the same, in
/// 2^-20.
fn differing([a, worst_a]: &[Vec<u8>; 2], [b, worst_b]: &[Vec<u8>; 2]) -> u32 {
    let (mut both, mut differ) = (0, 0);
    // Counts in bytes, which the compiler makes many of at once.
    let a = a.chunks(255).zip(worst_a.chunks(255));
    let b = b.chunks(255).zip(worst_b.chunks(255));
    for ((a, worst_a), (b, worst_b)) in a.zip(b) {
        let (mut told, mut other) = (0u8, 0u8);
        let each = a.iter().zip(worst_a).zip(b.iter().zip(worst_b));
        for ((&a, &worst_a), (&b, &worst_b)) in each {
            let own = (a != UNTOLD) & (b != UNTOLD);
            told = told.wrapping_add(own.into());
            other = other.wrapping_add((own & ((a > worst_b) | (b > worst_a))).into());
        }
        both += u64::from(told);
        differ += u64::from(other);
    }
    ((differ << 20) / both.max(1)) as u32
}

/// Turns stretches of a tour around, and changes the places of two that follow
/// each other, as long as that makes it shorter. It begins and ends at the same
/// point. With its length.
fn shorten(apart: &Apart, mut tour: Vec<usize>) -> (u32, Vec<usize>) {
    let last = tour.len() - 1;
    loop {
        let mut shorter = false;
        for i in 0..last {
            for j in i + 1..last {
                let leg = |a: usize, b: usize| apart[tour[a]][tour[b]];
                let old = leg(i, i + 1) + leg(j, j + 1);
                if leg(i, j) + leg(i + 1, j + 1) < old {
                    tour[i + 1..=j].reverse();
                    shorter = true;
                }
                for k in j + 1..last {
                    let leg = |a: usize, b: usize| apart[tour[a]][tour[b]];
                    let old = leg(i, i + 1) + leg(j, j + 1) + leg(k, k + 1);
                    if leg(i, j + 1) + leg(k, i + 1) + leg(j, k + 1) < old {
                        tour[i + 1..=k].rotate_left(j - i);
                        shorter = true;
                    }
                }
            }
        }
        if !shorter {
            let legs = tour.windows(2).map(|two| apart[two[0]][two[1]]);
            return (legs.sum(), tour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::arrange::TOLD;
    use crate::reader::counts;

    /// Two squares differ where both have a value and none would do for both.
    #[test]
    fn a_worse_value_may_be_the_same() {
        const ANY: u8 = u8::MAX;
        let one = [vec![3, 3, 9, 9, UNTOLD], vec![3, ANY, 9, ANY, UNTOLD]];
        let other = [vec![3, 7, 4, 4, 2], vec![3, 7, 4, 4, 2]];
        assert_eq!(differing(&one, &other), (2 << 20) / 4);
        assert_eq!(differing(&other, &one), (2 << 20) / 4);
        let any = [vec![4; 5], vec![ANY; 5]];
        assert_eq!(differing(&one, &any), (1 << 20) / 4);
        assert_eq!(differing(&any, &any), 0);
    }

    /// Where the values only tell how near the edge a piece stands, its squares
    /// come ring by ring, each of them once.
    #[test]
    fn squares_alike_follow_each_other() {
        let ring = |square: u8| {
            let near = |line: u8| line.min(7 - line);
            near(square % 8).min(near(square / 8))
        };
        for (ending, at) in [("KvR", 0), ("KvR", 1), ("NNvP", 0), ("NNvP", 1)] {
            let grid = Grid::new(counts(ending).unwrap());
            let group = Group::all(&grid.counts)[at];
            let (side, kind) = (usize::from(group.side), usize::from(group.kind));
            let mut values = vec![UNTOLD; grid.positions()];
            for row in 0..grid.slices * grid.rows {
                let Some(spot) = grid.spot(row) else {
                    continue;
                };
                for square in Bitboard(grid.free(&spot)) {
                    let place = grid.with(&spot.place, square);
                    let rings = place[side][kind].into_iter().map(|own| ring(own as u8));
                    values[64 * row + square as usize] = rings.sum();
                }
            }
            let known = Known {
                values: &values,
                worse: &vec![0; grid.slices * grid.rows],
                plain: &std::array::from_fn(|value| value as u8),
                told: &TOLD,
            };
            let care = Care {
                places: 8192,
                starts: 4,
            };
            let squares = squares(&grid, known, group, &[], care);
            let changes = squares.windows(2);
            let changes = changes.filter(|two| ring(two[0]) != ring(two[1]));
            assert_eq!(changes.count(), 3, "{ending} {at}: {squares:?}");
            let mut sorted = squares;
            sorted.sort();
            assert!(sorted.into_iter().eq(group.board()));
        }
    }
}
