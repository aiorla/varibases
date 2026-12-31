//! Packs the values of an ending in the order that takes about the least room.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use shakmaty::Bitboard;

use super::grid::{Grid, images, sets};
use super::path::{Care, squares};
use super::{DRAW, UNTOLD};
use crate::pack::{FREE, Packed, Packer, WORSE, fill};
use crate::reader::{Group, Leaders, Order, PART};
use crate::threads::{each, share};

/// How an order of squares is looked for that stands for all places of the other
/// pieces, one of many for a square of another piece, and such a one in a hurry.
const ALONE: Care = Care {
    places: 8192,
    starts: 4,
};
const NEAR: Care = Care {
    places: 2048,
    starts: 4,
};
const ROUGH: Care = Care {
    places: 512,
    starts: 1,
};

/// A look at some of a table, or all of a small one: at runs of so many
/// positions from all over it, which make up a share of it within these bounds.
#[derive(Clone, Copy)]
struct Look {
    run: usize,
    share: usize,
    least: usize,
    most: usize,
}

/// Every order of the groups gets a quick look. What that finds is packed for so
/// many of the best, and what a closer look finds for fewer. The last few get the
/// closest.
const QUICK: Look = Look {
    run: 1 << 12,
    share: 32,
    least: 32,
    most: 160,
};
const PACKED: usize = 16;
const CLOSER: Look = Look {
    run: 1 << 16,
    share: 16,
    least: 6,
    most: 64,
};
const AGAIN: usize = 4;
const CLOSEST: Look = Look {
    run: 1 << 16,
    share: 1,
    least: 1,
    most: 512,
};
const LAST: usize = 3;

/// A smaller table isn't worth more than one order of the last group.
const WORTH: usize = 1 << 15;

/// More pieces alike than these at the front take a reader long to begin with.
/// Pawns stand in fewer ways.
const ALIKE: u8 = 3;
/// No more than these get an order of their squares for each of another piece's.
const ALIKE_NEAR: u8 = 2;

thread_local! {
    static PACKER: RefCell<Packer> = RefCell::default();
}

/// What is known of an ending's positions with one side to move.
#[derive(Clone, Copy)]
pub struct Known<'a> {
    /// `UNTOLD` where a table may tell anything.
    pub values: &'a [u8],
    /// By row, the squares where it may tell anything worse as well.
    pub worse: &'a [u64],
    /// By one of those values, what it comes down to in a table of this kind.
    pub plain: &'a [u8; 256],
    /// And what stands for that in the table.
    pub told: &'a [u16; 256],
}

impl Known<'_> {
    /// A position's value, and whether anything worse will do.
    #[inline]
    pub fn of(&self, position: usize) -> (u8, bool) {
        let worse = self.worse[position / 64] >> (position % 64) & 1 == 1;
        (self.values[position], worse)
    }

    /// Whether there is anything to tell, by so many threads.
    pub fn tells(&self, threads: usize) -> bool {
        let found = AtomicBool::new(false);
        share(threads, self.values.chunks(1 << 20), |values| {
            let told = |&value: &u8| self.told[usize::from(value)] != FREE;
            if !found.load(Relaxed) && values.iter().any(told) {
                found.store(true, Relaxed);
            }
        });
        found.into_inner()
    }
}

/// Positions with one side to move, packed by so many threads from what is known of
/// them. Of several that would do, these are the ones that take the least room, and it
/// gives which ones they are.
pub fn pack(grid: &Grid, own: &[Known], threads: usize) -> (usize, (Order, Vec<Packed>)) {
    let each = own.iter().map(|&known| {
        let orders = Orders::new(grid, known, threads);
        let tried = orders.alone(threads);
        (orders, tried)
    });
    let mut all: Vec<_> = each.enumerate().collect();
    // What takes over a quarter more room than another by then hardly ever ends up smaller,
    // and these first orders take a sixth of the time.
    let least = all.iter().map(|(_, (_, tried))| tried[0].0).min();
    let least = least.expect("one at least");
    all.retain(|(_, (_, tried))| 4 * tried[0].0 <= 5 * least);
    let each = all.into_iter().map(|(at, (orders, tried))| {
        let chosen = orders.choose(tried, threads);
        (at, orders, chosen)
    });
    let best = each.min_by_key(|(_, _, (bytes, _))| *bytes);
    let (at, orders, (_, (choice, last))) = best.expect("one at least");
    let finder = orders.finder(&choice, &last);
    (at, (finder.order(), parts(&finder, PART, threads)))
}

/// An order of an ending's groups, each by its number among all.
#[derive(Clone)]
struct Choice {
    groups: Vec<usize>,
    /// The place in the order of a piece on whose square that of the last
    /// group's depends.
    near: Option<usize>,
}

/// Orders that were tried, each with the ways of the last group in it and about how many
/// bytes it takes, the least first.
type Tried = Vec<(usize, (Choice, Vec<Ways>))>;

/// The ways of an ending's groups, in the orders of their squares that a table
/// may have.
struct Orders<'a> {
    grid: &'a Grid,
    known: Known<'a>,
    groups: Vec<Group>,
    /// By group, in the natural order of its squares, which the first has.
    natural: Vec<Ways>,
    /// The same in an order for all places of the other pieces.
    alone: Vec<Ways>,
}

impl<'a> Orders<'a> {
    fn new(grid: &'a Grid, known: Known<'a>, threads: usize) -> Orders<'a> {
        let groups = Group::all(&grid.counts);
        let natural = each(threads, &groups, |&group| {
            Ways::new(grid, group, group.board().collect())
        });
        let alone = each(threads, &groups, |&group| {
            Ways::new(grid, group, squares(grid, known, group, &[], ALONE))
        });
        Orders {
            grid,
            known,
            groups,
            natural,
            alone,
        }
    }

    /// The last group by the square of another, or with one order.
    fn finder<'b>(&'b self, choice: &Choice, last: &'b [Ways]) -> Finder<'b> {
        let (_, outer) = choice.groups.split_last().expect("a group");
        let own = |(i, &group): (usize, &usize)| match i {
            0 => &self.natural[group],
            _ => &self.alone[group],
        };
        Finder {
            known: self.known,
            outer: outer.iter().enumerate().map(own).collect(),
            last,
            near: choice.near,
            leaders: Leaders::of(self.groups[choice.groups[0]]),
        }
    }

    /// A group by the square of another. The first group may only stand where a
    /// table has it.
    fn near(&self, group: usize, to: usize, first: Option<usize>, care: Care) -> Vec<Ways> {
        let (group, to) = (self.groups[group], self.groups[to]);
        let first = first.map(|first| self.groups[first]);
        let first = first.filter(|&first| first != to).map(|first| {
            let ways = sets(first, &first.board().collect::<Vec<_>>());
            let kept = Leaders::of(first).kept.iter();
            (first, kept.map(|&way| ways[way as usize]).collect())
        });
        let each = to.board().map(|square| {
            let square = Bitboard(1 << square);
            let within: Vec<_> = [(to, vec![square])]
                .into_iter()
                .chain(first.clone())
                .collect();
            let squares = squares(self.grid, self.known, group, &within, care);
            Ways::new(self.grid, group, squares)
        });
        each.collect()
    }

    /// Every order of the groups that a table may have.
    fn choices(&self) -> Vec<Choice> {
        let pawns = self.groups.iter().any(|group| group.is_pawns());
        let mut all = orders(self.groups.len());
        all.retain(|order| !pawns || self.groups[order[0]].is_pawns());
        let slow = |order: &Vec<usize>| !pawns && self.groups[order[0]].count > ALIKE;
        if !all.iter().all(slow) {
            all.retain(|order| !slow(order));
        }
        let each = all.into_iter().flat_map(|groups| {
            let (&last, outer) = groups.split_last().expect("a group");
            let near = outer.iter().enumerate().filter(|&(_, &other)| {
                self.groups[other].count == 1 && self.groups[last].count <= ALIKE_NEAR
            });
            let near: Vec<_> = near.map(|(at, _)| Some(at)).collect();
            [None].into_iter().chain(near).map(move |near| Choice {
                groups: groups.clone(),
                near,
            })
        });
        each.collect()
    }

    /// The best with one order of the last group.
    fn alone(&self, threads: usize) -> Tried {
        let mut all = self.choices();
        all.retain(|choice| choice.near.is_none());
        let last = |choice: &Choice| choice.groups[choice.groups.len() - 1];
        self.best(
            threads,
            all,
            |choice| std::slice::from_ref(&self.alone[last(choice)]),
            |choice| vec![self.alone[last(choice)].clone()],
        )
    }

    /// The order that takes about the least room, among these and all with an order of the
    /// last group for each square of another.
    fn choose(&self, mut all: Tried, threads: usize) -> (usize, (Choice, Vec<Ways>)) {
        let mut near = self.choices();
        near.retain(|choice| choice.near.is_some());
        if all[0].0 >= WORTH && !near.is_empty() {
            let two = |choice: &Choice| {
                let last = choice.groups[choice.groups.len() - 1];
                (last, choice.groups[choice.near.expect("one")])
            };
            let mut pairs: Vec<_> = near.iter().map(two).collect();
            pairs.sort_unstable();
            pairs.dedup();
            let pawns = self.groups.iter().position(|group| group.is_pawns());
            let rough = each(threads, &pairs, |&(group, to)| {
                self.near(group, to, pawns, ROUGH)
            });
            all.extend(self.best(
                threads,
                near,
                |choice| &rough[pairs.binary_search(&two(choice)).expect("one of them")],
                |choice| {
                    let (group, to) = two(choice);
                    self.near(group, to, Some(choice.groups[0]), NEAR)
                },
            ));
            all.sort_by_key(|&(bytes, _)| bytes);
        }
        all.truncate(LAST);
        let mut best = first(threads, all, 1, |(_, (choice, last))| {
            self.finder(choice, last).bytes(CLOSEST)
        });
        let (bytes, (_, own)) = best.swap_remove(0);
        (bytes, own)
    }

    /// The best of these, with about how many bytes each takes. The last group's
    /// ways are at first a rough guess.
    fn best<'b>(
        &'b self,
        threads: usize,
        choices: Vec<Choice>,
        rough: impl Fn(&Choice) -> &'b [Ways] + Sync,
        exact: impl Fn(&Choice) -> Vec<Ways> + Sync,
    ) -> Tried {
        let finder = |choice: &Choice| self.finder(choice, rough(choice));
        let all = first(threads, choices, PACKED, |choice| finder(choice).bits());
        let all = all.into_iter().map(|(_, choice)| choice).collect();
        let all = first(threads, all, AGAIN, |choice| finder(choice).bytes(QUICK));
        let mut all = each(threads, &all, |(_, choice)| {
            let last = exact(choice);
            let bytes = self.finder(choice, &last).bytes(CLOSER);
            (bytes, (choice.clone(), last))
        });
        all.sort_by_key(|&(bytes, _)| bytes);
        all
    }
}

/// The first so many of these, the least before the others, with what they are
/// judged by.
fn first<T: Sync, K: Ord + Send>(
    threads: usize,
    all: Vec<T>,
    count: usize,
    by: impl Fn(&T) -> K + Sync,
) -> Vec<(K, T)> {
    let worth = each(threads, &all, by);
    let mut all: Vec<_> = worth.into_iter().zip(all).collect();
    all.sort_by(|(one, _), (two, _)| one.cmp(two));
    all.truncate(count);
    all
}

/// Every order of so many.
fn orders(count: usize) -> Vec<Vec<usize>> {
    (0..count).fold(vec![Vec::new()], |all, next| {
        let with =
            |(order, at): (&Vec<usize>, usize)| [&order[..at], &[next], &order[at..]].concat();
        let places = all
            .iter()
            .flat_map(|order| (0..=next).map(move |at| (order, at)));
        places.map(with).collect()
    })
}

/// The values packed, `part` positions together.
fn parts(finder: &Finder, part: usize, threads: usize) -> Vec<Packed> {
    let positions = finder.positions();
    let starts: Vec<usize> = (0..positions).step_by(part).collect();
    each(threads, &starts, |&from| {
        let to = positions.min(from + part);
        let mut values = Vec::with_capacity(to - from);
        finder.read(from, to, &mut values);
        PACKER.with_borrow_mut(|packer| packer.pack(&values))
    })
}

/// The logarithm of a number from 1, in 2^-16. The standard library's may
/// differ by machine, and a table's bytes with it.
fn log2(number: u32) -> u64 {
    let whole = number.ilog2();
    let mut rest = u64::from(number) << (31 - whole);
    let mut log = u64::from(whole);
    for _ in 0..16 {
        rest = (rest * rest) >> 31;
        let next = rest >> 32;
        log = log << 1 | next;
        rest >>= next;
    }
    log
}

/// The ways that a group stands in, numbered by an order of its squares.
#[derive(Clone)]
struct Ways {
    group: Group,
    squares: Vec<u8>,
    /// By symmetry and way, what it adds to a position's number in the grid.
    adds: [Vec<usize>; 8],
    /// By way, the symmetry that it settles, if this group does.
    settles: Vec<u8>,
    /// By way and symmetry, the way that the symmetry makes of it.
    images: Vec<[u32; 8]>,
}

impl Ways {
    fn new(grid: &Grid, group: Group, squares: Vec<u8>) -> Ways {
        let sets = sets(group, &squares);
        let adds: Vec<_> = sets.iter().map(|&set| grid.adds(group, set)).collect();
        let mut place = [0u8; 64];
        for (at, &square) in squares.iter().enumerate() {
            place[usize::from(square)] = at as u8;
        }
        let way = |set: Bitboard| {
            let places = set.into_iter().map(|square| 1 << place[square as usize]);
            group.way(places.sum())
        };
        Ways {
            group,
            squares,
            adds: std::array::from_fn(|symmetry| {
                adds.iter().map(|(adds, _)| adds[symmetry]).collect()
            }),
            settles: adds
                .iter()
                .filter_map(|&(_, symmetry)| Some(symmetry? as u8))
                .collect(),
            images: images(group, &sets, way),
        }
    }
}

/// By a value of the maker, that of a table of lengths or outcomes.
pub const TOLD: [u16; 256] = {
    let mut all = [0; 256];
    let mut value = 0;
    while value < 256 {
        all[value] = match value as u8 {
            UNTOLD => FREE,
            DRAW => 0,
            moves if moves < DRAW => 2 * moves as u16 + 1,
            moves => 2 * !moves as u16 + 2,
        };
        value += 1;
    }
    all
};

/// Finds the values of a table's positions in its order.
struct Finder<'a> {
    known: Known<'a>,
    /// The groups but the last.
    outer: Vec<&'a Ways>,
    /// The last group. Near to another one, it has an order for each square of
    /// that one's board.
    last: &'a [Ways],
    near: Option<usize>,
    leaders: &'static Leaders,
}

impl Finder<'_> {
    /// The order as a reader has it.
    fn order(&self) -> Order {
        let each = self
            .outer
            .iter()
            .map(|own| (own.group, own.squares.clone()));
        let last = self.last.iter().flat_map(|own| own.squares.clone());
        let last = (self.last[0].group, last.collect());
        let all: Vec<_> = each.chain([last]).collect();
        Order::new(&all, self.near).expect("an order of the ending")
    }

    fn positions(&self) -> usize {
        let others = self.outer[1..].iter().map(|own| own.images.len());
        self.leaders.kept.len() * others.product::<usize>() * self.last[0].images.len()
    }

    /// The values that a look finds, a run at a time.
    fn runs(&self, look: Look) -> impl Iterator<Item = Vec<u16>> {
        let positions = self.positions();
        let run = look.run.min(positions);
        let runs = (positions / look.share).div_ceil(run);
        let runs = runs.clamp(look.least, look.most);
        let runs = runs.min(positions.div_ceil(run));
        (0..runs).map(move |i| {
            let from = (positions - run) as u128 * i as u128 / (runs - 1).max(1) as u128;
            let mut values = Vec::with_capacity(run);
            self.read(from as usize, from as usize + run, &mut values);
            values
        })
    }

    /// How many bytes the squares of the last group take in a file.
    fn squares(&self) -> usize {
        self.last.len() * self.last[0].squares.len()
    }

    /// About how many bits a table takes: those of each value where the one
    /// before it is known.
    fn bits(&self) -> u128 {
        let mut pairs = vec![[0u32; 256]; 256];
        let mut seen = 0;
        for values in self.runs(QUICK) {
            for pair in fill(&values).windows(2) {
                pairs[usize::from(pair[0])][usize::from(pair[1])] += 1;
            }
            seen += values.len();
        }
        let bits = pairs.iter().flat_map(|after| {
            let all = log2(after.iter().sum::<u32>().max(1));
            let told = after.iter().filter(|&&count| count > 0);
            told.map(move |&count| u64::from(count) * (all - log2(count)))
        });
        let bits = u128::from(bits.sum::<u64>()) * self.positions() as u128 / seen as u128;
        bits + ((8 * self.squares() as u128) << 16)
    }

    /// About how many bytes it takes, from what a look finds, packed.
    fn bytes(&self, look: Look) -> usize {
        let values: Vec<Vec<u16>> = self.runs(look).collect();
        let values = values.concat();
        let packed = PACKER.with_borrow_mut(|packer| packer.pack(&values));
        let bytes = packed.size() as u128 * self.positions() as u128 / values.len() as u128;
        bytes as usize + self.squares()
    }

    /// Adds the values from one number on to another to `all`. Free are those
    /// that a table doesn't tell, and positions of which a symmetry makes one
    /// with a lesser number.
    fn read(&self, from: usize, to: usize, all: &mut Vec<u16>) {
        let ways = self.last[0].images.len();
        for before in from / ways..to.div_ceil(ways) {
            let first = before * ways;
            let range = from.max(first) - first..to.min(first + ways) - first;
            let mut left = before;
            let mut own = vec![0; self.outer.len()];
            for (own, outer) in own.iter_mut().zip(&self.outer).skip(1).rev() {
                *own = left % outer.images.len();
                left /= outer.images.len();
            }
            own[0] = self.leaders.kept[left] as usize;
            let by = self.near.map(|to| {
                let near = self.outer[to];
                near.squares[own[to]] - near.group.board().start
            });
            let last = &self.last[by.map_or(0, usize::from)];
            // The symmetries that leave these ways as they are.
            let mut stay = Vec::new();
            let mut lesser = false;
            for symmetry in Bitboard(self.leaders.to[own[0]].1.into())
                .into_iter()
                .skip(1)
            {
                let symmetry = symmetry as usize;
                let ways = own.iter().zip(&self.outer);
                let mut each =
                    ways.map(|(&way, outer)| outer.images[way][symmetry].cmp(&(way as u32)));
                match each.find(|order| order.is_ne()) {
                    None => stay.push(symmetry),
                    Some(order) => lesser |= order == Ordering::Less,
                }
            }
            if lesser {
                all.extend(range.map(|_| FREE));
                continue;
            }
            let start = all.len();
            let own = || own.iter().zip(&self.outer);
            let base = |symmetry: usize| -> usize {
                own().map(|(&way, outer)| outer.adds[symmetry][way]).sum()
            };
            let value = |position: usize| {
                let (value, worse) = self.known.of(position);
                self.known.told[usize::from(value)] | if worse { WORSE } else { 0 }
            };
            if let Some(symmetry) = own().find_map(|(&way, outer)| outer.settles.get(way)) {
                let symmetry = usize::from(*symmetry);
                let base = base(symmetry);
                let adds = &last.adds[symmetry][range.clone()];
                all.extend(adds.iter().map(|add| value(base + add)));
            } else {
                let base: [usize; 8] = std::array::from_fn(base);
                all.extend(range.clone().map(|way| {
                    let symmetry = usize::from(last.settles[way]);
                    value(base[symmetry] + last.adds[symmetry][way])
                }));
            }
            for symmetry in stay {
                for (value, way) in all[start..].iter_mut().zip(range.clone()) {
                    if last.images[way][symmetry] < way as u32 {
                        *value = FREE;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::grid::Place;
    use crate::reader::counts;

    /// Each position has its value at the number that a reader looks at, all
    /// other numbers are free, and parts of any size go on from each other: in
    /// every order of three pieces, and in some of four.
    #[test]
    fn finds_what_a_reader_asks_for() {
        let mut near = 0;
        for (ending, step) in [
            ("KRvN", 1),
            ("NNvK", 1),
            ("KNvKN", 17),
            ("PPvK", 1),
            ("KvPP", 1),
        ] {
            let grid = Grid::new(counts(ending).unwrap());
            let mut groups = Group::all(&grid.counts);
            groups.sort_by_key(|group| !group.is_pawns());
            let natural = groups.iter().map(|group| (*group, group.board().collect()));
            let natural = Order::new(&natural.collect::<Vec<_>>(), None).unwrap();
            let number =
                |order: &Order, place: Place| order.number(false, |side, kind| place[side][kind].0);
            // Any values that stay as they are when the board is turned, and any
            // of them where a worse one will do.
            let mut values = vec![UNTOLD; grid.positions()];
            let mut worse = vec![0; grid.slices * grid.rows];
            let mut places = Vec::new();
            for row in 0..grid.slices * grid.rows {
                let Some(spot) = grid.spot(row) else {
                    continue;
                };
                for square in Bitboard(grid.free(&spot)) {
                    let place = grid.with(&spot.place, square);
                    let number = number(&natural, place);
                    let value = number * 7919 % 120;
                    values[64 * row + square as usize] = value as u8;
                    let mut told = 2 * value as u16 + 1;
                    if number.is_multiple_of(3) {
                        worse[row] |= 1 << square as u64;
                        told |= WORSE;
                    }
                    places.push((place, told));
                }
            }
            let known = Known {
                values: &values,
                worse: &worse,
                plain: &std::array::from_fn(|value| value as u8),
                told: &TOLD,
            };
            let orders = Orders::new(&grid, known, 2);
            for choice in orders.choices().into_iter().step_by(step) {
                let (group, to) = (*choice.groups.last().unwrap(), choice.near);
                near += usize::from(to.is_some());
                let last = match to {
                    Some(to) => {
                        orders.near(group, choice.groups[to], Some(choice.groups[0]), ROUGH)
                    }
                    None => vec![orders.alone[group].clone()],
                };
                let finder = orders.finder(&choice, &last);
                let order = finder.order();
                assert_eq!(finder.positions(), order.positions());
                let mut expected = vec![FREE; order.positions()];
                for &(place, value) in &places {
                    expected[number(&order, place)] = value;
                }
                let mut found = Vec::new();
                for from in (0..order.positions()).step_by(1000) {
                    finder.read(from, order.positions().min(from + 1000), &mut found);
                }
                assert!(found == expected, "{ending} {:?} {to:?}", choice.groups);
            }
            if step > 1 {
                continue;
            }
            // The one that is chosen is packed the same by any number of threads.
            let (_, (choice, last)) = orders.choose(orders.alone(2), 2);
            let finder = orders.finder(&choice, &last);
            let mut values = Vec::new();
            finder.read(0, finder.positions(), &mut values);
            let packed = values.chunks(9000).map(|part| Packer::default().pack(part));
            let packed: Vec<_> = packed.collect();
            for threads in [1, 3] {
                assert!(parts(&finder, 9000, threads) == packed);
            }
        }
        assert!(near > 14, "{near}");
    }

    #[test]
    fn logarithms_are_right_and_never_fall() {
        for number in (1..5000).chain([65_535, 65_536, 655_360, u32::MAX - 1, u32::MAX]) {
            let (log, exact) = (log2(number), f64::from(number).log2() * 65_536.0);
            assert!((log as f64 - exact).abs() < 2.0, "{number}: {log}, {exact}");
            assert!(log2(number - 1 + u32::from(number == 1)) <= log);
        }
    }
}
