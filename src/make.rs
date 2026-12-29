//! Makes tables.
//!
//! An ending is worked out from those that its captures and promotions lead to
//! (`read`, `around`), 64 positions at a time (`grid`, `solve`), and then packed
//! in the order that takes the least room (`arrange`), first the lengths of its
//! wins and then only the outcomes. Where a win is long enough for the 50-move
//! rule, the ending is worked out again by that rule, to tell which ones stand.
//!
//! Endings of up to five pieces are worked on side by side, each on one thread.
//! Larger ones take all threads, one after another. The games differ only in
//! `around`, and in what `rules` says.

mod around;
mod arrange;
pub mod grid;
mod path;
mod read;
mod solve;

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use memmap2::MmapMut;

use crate::pack::file;
use crate::reader::{Counts, Dtw, Kind, MOST_PIECES, counts, name, upright};
use crate::rules::Game;
use crate::tables::{Mapped, path};
use crate::threads::{each, share};

use around::{Around, Row, STALEMATE, Values};
use arrange::Known;
use grid::{BLOCK, Grid};
use solve::solve;

/// While an ending is worked out, a position's value is a byte: the moves of
/// the win for the side to move, `DRAW`, or 255 less the moves of its loss. The
/// least is the best.
const DRAW: u8 = 128;
/// A win of so many moves stands for all longer ones too. A table with one
/// isn't written.
const LONGEST: u8 = 126;
/// The value of a position that a table doesn't tell.
const UNTOLD: u8 = 127;

/// What a value is worth to the side that moves to it.
#[inline]
fn before(value: u8) -> u8 {
    !value + u8::from(value >= DRAW && value != !LONGEST)
}

/// By the 50-move rule, a win is long only if the rule draws the game. One that
/// stands counts as one in so many moves here, whatever it takes, and a cursed
/// one as one in so many. So all else goes the same way as with lengths.
const STANDS: u8 = 1;
const CURSED: u8 = 100;

fn is_long(game: Game, value: u8) -> bool {
    match value {
        UNTOLD | DRAW => false,
        moves if moves < DRAW => game.is_long(Dtw::Win(moves.into())),
        moves => game.is_long(Dtw::Loss((!moves).into())),
    }
}

/// What a value becomes for a table of outcomes: the length of a win or loss
/// goes, and 0 moves stand for it, or 1 for a long one. In a table these have
/// the values that `Wdl::of` reads.
fn shorten(game: Game, value: u8) -> u8 {
    let long = u8::from(is_long(game, value));
    match value {
        UNTOLD | DRAW => value,
        moves if moves < DRAW => long,
        _ => !long,
    }
}

/// A position's value by the 50-move rule, from its length and from the
/// half-moves of its win or loss by the rule.
fn by_rule(length: u8, half_moves: u8) -> u8 {
    match half_moves {
        // The rule draws the game, if it isn't a draw anyway.
        DRAW => length,
        0 | STALEMATE => half_moves,
        won if won < DRAW => STANDS,
        _ => !STANDS,
    }
}

/// Whether these two are of one position: the same side wins, and what the rule
/// draws is long. A length from a table tells a stalemate as a draw.
fn agree(game: Game, length: u8, half_moves: u8) -> bool {
    match half_moves {
        DRAW => length == DRAW || is_long(game, length),
        STALEMATE => [STALEMATE, DRAW].contains(&length),
        0 => length == 0,
        won if won < DRAW => (1..=LONGEST).contains(&length),
        _ => length > DRAW,
    }
}

/// The endings of so many pieces stay in memory once they are read. Larger ones
/// go when no ending needs them.
const STAY: usize = 4;
/// Endings of so many pieces are made side by side, each on one thread. A larger
/// one takes all threads, and most of its values are in files.
const TOGETHER: usize = 5;

/// Makes the tables of these endings in a folder, and of all that they lead to,
/// but those that it holds already.
pub fn make(game: Game, dir: &Path, endings: Vec<Counts>, threads: usize) -> Result<(), String> {
    Store::new(game, dir)?.make_all(endings, threads)
}

fn pieces(counts: &Counts) -> usize {
    counts
        .as_flattened()
        .iter()
        .map(|&count| usize::from(count))
        .sum()
}

/// The endings of a game that a word stands for, as they are written: `KRPvK`
/// for itself, `4` for all of up to four pieces, and `4vK` for up to four
/// against a king.
pub fn named(game: Game, text: &str) -> Result<Vec<Counts>, String> {
    let bad = || format!("{text} is no ending of {}", game.word());
    let (most, king) = match text.strip_suffix("vK") {
        Some(most) => (most, true),
        None => (text, false),
    };
    if let Ok(most) = most.parse::<usize>() {
        if !(1 + usize::from(!king)..MOST_PIECES).contains(&most) {
            return Err(bad());
        }
        // Every side of up to so many pieces.
        let mut sides = vec![[0u8; 6]];
        for _ in 0..most {
            let more = sides.iter().flat_map(|side| {
                (0..6).map(|kind| {
                    let mut more = *side;
                    more[kind] += 1;
                    more
                })
            });
            let more: Vec<_> = more.collect();
            sides.extend(more);
            sides.sort();
            sides.dedup();
        }
        let few = |side: &[u8; 6]| side.iter().sum::<u8>();
        let pairs = sides
            .iter()
            .flat_map(|&one| sides.iter().map(move |&two| [one, two]));
        let pairs = pairs.filter(|[one, two]| {
            few(one) > 0
                && few(two) > 0
                && if king {
                    *two == [0, 0, 0, 0, 0, 1]
                } else {
                    usize::from(few(one) + few(two)) <= most
                }
        });
        let pairs = pairs.filter(|counts| game.has(counts));
        let mut all: Vec<Counts> = pairs.map(|counts| upright(&counts, 0).0).collect();
        all.sort();
        all.dedup();
        return if all.is_empty() { Err(bad()) } else { Ok(all) };
    }
    let counts = counts(text).filter(|counts| game.has(counts));
    Ok(vec![upright(&counts.ok_or_else(bad)?, 0).0])
}

/// The values of an ending with a side to move, once they are read.
type Cell = OnceLock<Result<Values, String>>;

/// What a table may leave out of an ending, by the side to move and by row.
struct Left {
    /// The squares that it has to tell.
    told: [Vec<u64>; 2],
    /// Where it may tell anything worse, by kind of table.
    worse: [[Vec<u64>; 2]; 2],
}

/// The tables of a folder, and the values of those in use.
struct Store {
    game: Game,
    dir: PathBuf,
    /// `TOGETHER`, but in tests.
    together: usize,
    cells: Mutex<HashMap<(Counts, usize, Kind), Weak<Cell>>>,
    /// Those that stay.
    kept: Mutex<Vec<Arc<Cell>>>,
}

impl Store {
    fn new(game: Game, dir: &Path) -> Result<Store, String> {
        std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Store {
            game,
            dir: dir.into(),
            together: TOGETHER,
            cells: Mutex::default(),
            kept: Mutex::default(),
        })
    }

    /// See `make`.
    fn make_all(&self, mut endings: Vec<Counts>, threads: usize) -> Result<(), String> {
        let is_there = |counts: &Counts, kind: Kind| self.path(counts, kind).exists();
        // By how many pieces and pawns they have: an ending leads only to those
        // before it.
        let mut all: BTreeMap<(usize, u8), Vec<Counts>> = BTreeMap::new();
        while let Some(counts) = endings.pop() {
            let pawns = counts[0][0] + counts[1][0];
            let same = all.entry((pieces(&counts), pawns)).or_default();
            if !same.contains(&counts) {
                same.push(counts);
                let next = self.game.next(&counts).into_iter();
                endings.extend(next.map(|(next, to_move)| upright(&next, to_move).0));
            }
        }
        for ((pieces, _), mut endings) in all {
            endings.retain(|counts| !Kind::ALL.iter().all(|&kind| is_there(counts, kind)));
            // The largest first, so that the threads end together.
            endings.sort_by_cached_key(|counts| Reverse(Grid::new(*counts).positions()));
            let (at_once, threads) = if pieces > self.together {
                (1, threads)
            } else {
                (threads, 1)
            };
            for made in each(at_once, &endings, |counts| self.make(*counts, threads)) {
                made?;
            }
        }
        Ok(())
    }

    fn path(&self, counts: &Counts, kind: Kind) -> PathBuf {
        path(self.game, &self.dir, counts, kind)
    }

    /// Room for so many values of an ending, all 0. That of a larger ending is
    /// in a file without a name, of which the system keeps in memory what there
    /// is room for, and which goes with the values or the process.
    fn room(&self, counts: &Counts, positions: usize) -> Result<MmapMut, String> {
        if pieces(counts) <= self.together {
            return MmapMut::map_anon(positions).map_err(|error| error.to_string());
        }
        let path = self.path(counts, Kind::Dtw).with_extension("values");
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(true);
        let room = options.open(&path).and_then(|file| {
            std::fs::remove_file(&path)?;
            file.set_len(positions as u64)?;
            // SAFETY: nobody else opens a file without a name.
            unsafe { MmapMut::map_mut(&file) }
        });
        room.map_err(|error| format!("{}: {error}", path.display()))
    }

    /// The values of an ending with a side to move, from its table of a kind.
    fn values(&self, counts: &Counts, to_move: usize, kind: Kind, threads: usize) -> Arc<Cell> {
        let mut cells = self.cells.lock().expect("no panic while it is held");
        let cell = cells.entry((*counts, to_move, kind)).or_default();
        let cell = cell.upgrade().unwrap_or_else(|| {
            let new = Arc::new(Cell::new());
            *cell = Arc::downgrade(&new);
            if pieces(counts) <= STAY {
                self.kept
                    .lock()
                    .expect("no panic while it is held")
                    .push(new.clone());
            }
            new
        });
        drop(cells);
        cell.get_or_init(|| self.read(counts, to_move, kind, threads));
        cell
    }

    /// The values that an ending's moves lead to, with the side to move there, by
    /// the tables of a kind.
    fn next(
        &self,
        next: impl IntoIterator<Item = (Counts, usize)>,
        kind: Kind,
        threads: usize,
    ) -> Result<Next, String> {
        let mut all = Next(self.game, Vec::new());
        for (counts, to_move) in next {
            if all
                .1
                .iter()
                .any(|next| (next.0, next.1) == (counts, to_move))
            {
                continue;
            }
            let (written, side, flip) = upright(&counts, to_move);
            let values = self.values(&written, side, kind, threads);
            if let Some(Err(error)) = values.get() {
                return Err(error.clone());
            }
            all.1.push((counts, to_move, flip, values));
        }
        Ok(all)
    }

    /// The values of an ending from its table of a kind.
    fn read(
        &self,
        counts: &Counts,
        to_move: usize,
        kind: Kind,
        threads: usize,
    ) -> Result<Values, String> {
        let own = Mapped::open(self.game, &self.dir, counts, kind)?;
        let path = self.path(counts, kind);
        let bad = |error: &str| format!("{}: {error}", path.display());
        if !own.is_whole() {
            return Err(bad("the file is damaged"));
        }
        let grid = Arc::new(Grid::new(*counts));
        let looked_into = |(next, side): &(Counts, usize)| {
            *side != to_move && self.game.looks_into(counts, to_move, next)
        };
        let next = self.game.next(counts).into_iter().filter(looked_into);
        let next = self.next(next, kind, threads)?;
        let mut values = self.room(counts, grid.positions())?;
        read::read(&own, to_move, &grid, &next.around(), &mut values, threads)
            .map_err(|error| bad(&error))?;
        Ok(Values { grid, values })
    }

    /// Makes the tables that an ending lacks, from those of the endings that it
    /// leads to, on so many threads.
    fn make(&self, counts: Counts, threads: usize) -> Result<(), String> {
        let started = Instant::now();
        let grid = Arc::new(Grid::new(counts));
        let lacks = Kind::ALL.map(|kind| !self.path(&counts, kind).exists());
        // Where both sides have the same pieces, a table has only one to move.
        let known = !lacks[0] && counts[0] != counts[1];
        let looked_into =
            |(next, to_move): &(Counts, usize)| self.game.looks_into(&counts, 1 - to_move, next);
        let next = self.game.next(&counts).into_iter();
        let next = next.filter(|next| !known || looked_into(next));
        let next = self.next(next, Kind::Dtw, threads)?;
        let mut own = if known {
            let read = |side| self.read(&counts, side, Kind::Dtw, threads);
            [read(0)?.values, read(1)?.values]
        } else {
            self.work_out(&grid, &next, None, threads)?
        };
        let mut solved = started.elapsed();
        let mut left = self.leave_out(&grid, &next, &own, threads);
        drop(next);
        let [win, loss] = longest(&grid, &own, threads);
        if win == LONGEST {
            return Err(format!(
                "{}: a win takes {LONGEST} moves or more, too many for this program",
                name(&counts)
            ));
        }
        let mut outcomes = None;
        if lacks[1] && [win, !loss].iter().any(|&value| is_long(self.game, value)) {
            let began = Instant::now();
            if pieces(&counts) > self.together && grid.slices == 1 && !known {
                // The lengths wait in files, so that the outcomes get their memory.
                for own in &mut own {
                    let mut waits = self.room(&counts, grid.positions())?;
                    waits.copy_from_slice(own);
                    *own = waits;
                }
            }
            let next = self.next(self.game.next(&counts), Kind::Wdl, threads)?;
            let ruled = self.work_out(&grid, &next, Some(&own), threads)?;
            solved += began.elapsed();
            [_, left.worse[1]] = self.leave_out(&grid, &next, &ruled, threads).worse;
            outcomes = Some(ruled);
        }

        let mut written = Vec::new();
        if lacks[0] {
            finish(&grid, &mut own, &left.told, threads, |value| value);
            let bytes = self.write(&grid, Kind::Dtw, &own, &left.worse[0], threads)?;
            written.push(format!("{bytes} bytes for lengths"));
        }
        if lacks[1] {
            let mut own = outcomes.unwrap_or(own);
            let short = |value| shorten(self.game, value);
            finish(&grid, &mut own, &left.told, threads, short);
            let bytes = self.write(&grid, Kind::Wdl, &own, &left.worse[1], threads)?;
            written.push(format!("{bytes} bytes for outcomes"));
        }
        println!(
            "{} {} positions, a win in {win} at most, {}, {:.1} s to solve, {:.1} s in all",
            name(&counts),
            2 * grid.positions(),
            written.join(" and "),
            solved.as_secs_f64(),
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    /// What a table may leave out of an ending with these values. `next` is by
    /// tables of the same kind as they are.
    fn leave_out(&self, grid: &Grid, next: &Next, own: &[MmapMut; 2], threads: usize) -> Left {
        let (around, width) = (next.around(), grid.width());
        let none = || [(); 2].map(|()| vec![0; grid.slices * grid.rows]);
        let mut left = Left {
            told: none(),
            worse: [none(), none()],
        };
        let Left {
            told,
            worse: [lengths, outcomes],
        } = &mut left;
        for side in 0..2 {
            let told = told[side].chunks_mut(BLOCK);
            let worse = lengths[side]
                .chunks_mut(BLOCK)
                .zip(outcomes[side].chunks_mut(BLOCK));
            let blocks = own[side].chunks(BLOCK * width).zip(told.zip(worse));
            share(
                threads,
                blocks.enumerate(),
                |(block, (values, (told, worse)))| {
                    let worse = worse.0.iter_mut().zip(worse.1);
                    let rows = values.chunks(width).zip(told.iter_mut().zip(worse));
                    for (i, (values, (told, worse))) in rows.enumerate() {
                        if let Some(spot) = grid.spot(block * BLOCK + i) {
                            let row = Row::new(grid, &spot, side);
                            let settled;
                            (*told, settled) = around.leave_out(&row, values);
                            // In Antichess there is never any, and what stays
                            // unwritten takes no memory.
                            if settled != [0; 2] {
                                (*worse.0, *worse.1) = settled.into();
                            }
                        }
                    }
                },
            );
        }
        left
    }

    /// Writes a table of an ending from its values with each side to move, on so
    /// many threads. `worse`: where it may tell anything worse. Gives its size.
    fn write(
        &self,
        grid: &Grid,
        kind: Kind,
        own: &[MmapMut; 2],
        worse: &[Vec<u64>; 2],
        threads: usize,
    ) -> Result<usize, String> {
        let own = [0, 1].map(|side| Known {
            values: &own[side],
            worse: &worse[side],
        });
        let sides = arrange::pack(grid, own, threads);
        let bytes = file(self.game.word(), &grid.counts, kind, &sides);
        let path = self.path(&grid.counts, kind);
        let part = path.with_extension("part");
        // It gets its name once it is whole on the disk, as another run makes
        // no table that is there.
        let written = File::create(&part).and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&part, &path)
        });
        written.map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(bytes.len())
    }

    /// Works out the values of an ending, or from its lengths those by the
    /// 50-move rule. `next` is by the tables of the same kind.
    fn work_out(
        &self,
        grid: &Arc<Grid>,
        next: &Next,
        lengths: Option<&[MmapMut; 2]>,
        threads: usize,
    ) -> Result<[MmapMut; 2], String> {
        if grid.slices > 1 {
            return self.slices(grid, next, lengths, threads);
        }
        // Its values change all over until they are known, so they stay in
        // memory.
        let room = || MmapMut::map_anon(grid.positions()).map_err(|error| error.to_string());
        let mut own = [room()?, room()?];
        let values = own.each_mut().map(|own| &mut own[..]);
        slice(grid, &next.around(), 0, lengths, threads, values);
        Ok(own)
    }

    /// The same for an ending with pawns, slice after slice.
    fn slices(
        &self,
        grid: &Arc<Grid>,
        next: &Next,
        lengths: Option<&[MmapMut; 2]>,
        threads: usize,
    ) -> Result<[MmapMut; 2], String> {
        let room = || -> Result<Values, String> {
            let values = self.room(&grid.counts, grid.positions())?;
            Ok(Values {
                grid: grid.clone(),
                values,
            })
        };
        let mut own = [room()?, room()?];
        let (size, block) = (grid.rows * grid.width(), BLOCK * grid.width());
        // The slices whose pawns have gone the farthest first: others lead to
        // them.
        let mut slices: Vec<usize> = (0..grid.slices).collect();
        slices.sort_by_cached_key(|&slice| Reverse(grid.advance(slice)));
        for equal in slices.chunk_by(|&one, &two| grid.advance(one) == grid.advance(two)) {
            // None of these leads to another. Few slices are large ones, which
            // take all threads each.
            let at_once = if equal.len() < threads { 1 } else { threads };
            for slices in equal.chunks(at_once) {
                let mut around = next.around();
                around.add(&grid.counts, 0, false, &own[0]);
                around.add(&grid.counts, 1, false, &own[1]);
                let done = each(at_once, slices, |&number| {
                    let mut values = [(); 2].map(|()| vec![0; size]);
                    let all = values.each_mut().map(|values| &mut values[..]);
                    slice(grid, &around, number, lengths, threads / at_once, all);
                    values
                });
                for (&slice, values) in slices.iter().zip(done) {
                    for side in 0..2 {
                        let own = own[side].values[slice * size..][..size].chunks_mut(block);
                        let blocks = own.zip(values[side].chunks(block));
                        share(threads / at_once, blocks, |(own, values)| {
                            own.copy_from_slice(values);
                        });
                    }
                }
            }
        }
        Ok(own.map(|own| own.values))
    }
}

/// Works out the values of a slice, or from an ending's lengths those by the
/// 50-move rule.
fn slice(
    grid: &Grid,
    around: &Around,
    slice: usize,
    lengths: Option<&[MmapMut; 2]>,
    threads: usize,
    mut values: [&mut [u8]; 2],
) {
    let own = values.each_mut().map(|values| &mut values[..]);
    solve(grid, around, slice, lengths.is_some(), threads, own);
    let block = BLOCK * grid.width();
    for (lengths, values) in lengths.into_iter().flatten().zip(values) {
        let lengths = lengths[slice * values.len()..].chunks(block);
        share(
            threads,
            values.chunks_mut(block).zip(lengths),
            |(values, lengths)| {
                let mut all_agree = true;
                for (value, &length) in values.iter_mut().zip(lengths) {
                    all_agree &= agree(around.game, length, *value);
                    *value = by_rule(length, *value);
                }
                assert!(all_agree, "{}: not as by the lengths", name(&grid.counts));
            },
        );
    }
}

/// In how many moves the longest win and the longest loss of these values come.
fn longest(grid: &Grid, own: &[MmapMut; 2], threads: usize) -> [u8; 2] {
    let longest = [AtomicU8::new(0), AtomicU8::new(0)];
    let blocks = own.iter().flat_map(|own| own.chunks(BLOCK * grid.width()));
    share(threads, blocks, |values| {
        let (mut win, mut loss) = (0, 0);
        for &value in values {
            win = win.max(if value <= LONGEST { value } else { 0 });
            loss = loss.max(if value > DRAW { !value } else { 0 });
        }
        longest[0].fetch_max(win, Relaxed);
        longest[1].fetch_max(loss, Relaxed);
    });
    longest.map(AtomicU8::into_inner)
}

/// Makes of an ending's values those for a table, which tells the squares `told`
/// of each row.
fn finish(
    grid: &Grid,
    own: &mut [MmapMut; 2],
    told: &[Vec<u64>; 2],
    threads: usize,
    each: impl Fn(u8) -> u8 + Sync,
) {
    let width = grid.width();
    for (own, told) in own.iter_mut().zip(told) {
        let blocks = own.chunks_mut(BLOCK * width).zip(told.chunks(BLOCK));
        share(threads, blocks, |(values, told)| {
            for (values, &told) in values.chunks_mut(width).zip(told) {
                for (square, value) in values.iter_mut().enumerate() {
                    *value = match *value {
                        _ if told >> square & 1 == 0 => UNTOLD,
                        STALEMATE => DRAW,
                        value => each(value),
                    };
                }
            }
        });
    }
}

/// Endings of a game with a side to move, whether the sides are the other way
/// around in their values, and those.
struct Next(Game, Vec<(Counts, usize, bool, Arc<Cell>)>);

impl Next {
    fn around(&self) -> Around<'_> {
        let mut around = Around::new(self.0);
        for (counts, to_move, flip, values) in &self.1 {
            if let Some(Ok(values)) = values.get() {
                around.add(counts, *to_move, *flip, values);
            }
        }
        around
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};
    use shakmaty::Bitboard;

    use super::*;
    use crate::check::check;
    use crate::reader::Wdl;
    use crate::tables::{Tables, held};

    /// Tables made anew follow from the rules, and don't depend on the number
    /// of threads or on whether these work on one ending together, nor on the
    /// machine. A change to what the maker or the packer chooses changes the
    /// checksum of them all.
    fn made(game: Game, words: &[&str], count: usize, checksum: &str) {
        let ways = [(3, TOGETHER), (5, 1)];
        let sets = each(ways.len(), &ways, |&(threads, together)| {
            let (word, id) = (game.word(), std::process::id());
            let name = format!("make-{word}-{id}-{threads}-{together}");
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            let mut store = Store::new(game, &dir).unwrap();
            store.together = together;
            let endings = words.iter().map(|text| named(game, text).unwrap());
            store
                .make_all(endings.flatten().collect(), threads)
                .unwrap();
            if together == 1 {
                let all = held(game, &dir).unwrap();
                check(game, &dir, &all, 1500, threads).unwrap();
            }
            let files = std::fs::read_dir(&dir).unwrap();
            let files = files.map(|entry| {
                let path = entry.unwrap().path();
                let bytes = std::fs::read(&path).unwrap();
                (path.file_name().unwrap().to_owned(), bytes)
            });
            let files: BTreeMap<_, _> = files.collect();
            // Windows removes no folder while the store maps files of it.
            drop(store);
            std::fs::remove_dir_all(&dir).unwrap();
            files
        });
        assert_eq!(sets[0].len(), 2 * count);
        assert!(sets[0] == sets[1]);
        let mut all = Sha256::new();
        sets[0].values().for_each(|bytes| all.update(bytes));
        let all: Vec<_> = all
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(all.concat(), checksum);
    }

    /// Endings with alike pieces, with pawns of one side and of both, whose best
    /// move may be to take one in passing, and with the same pieces on both
    /// sides: all 21 of two pieces, and the knight with each side's pawn or one
    /// of the five that it promotes to.
    #[test]
    fn antichess_tables_follow_from_the_rules() {
        let checksum = "551d27aca9ff21b575624e4bd9edeb5637f6b3dd849a95b920a72cccfae2df2e";
        made(Game::Antichess, &["2", "NPvP"], 21 + 6 * 6, checksum);
    }

    /// Mates, stalemates, and kings next to each other.
    #[test]
    fn atomic_tables_follow_from_the_rules() {
        let checksum = "f204882a2693bb174a22697324b8122bfa61a8e54e4043253688012fb3675a9a";
        made(Game::Atomic, &["3"], 5, checksum);
    }

    /// The values read back from a table are those that a reader finds, though
    /// the table leaves out what captures and promotions settle. All are as they
    /// were solved, also where there is no position.
    #[test]
    fn reads_back_what_a_reader_finds() {
        for (game, ending) in [(Game::Antichess, "KvP"), (Game::Atomic, "KPvK")] {
            let name = format!("make-read-{}-{}", game.word(), std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            let ending = named(game, ending).unwrap();
            make(game, &dir, ending.clone(), 2).unwrap();
            let store = Store::new(game, &dir).unwrap();
            let tables = Tables::open(game, &dir).unwrap();
            for to_move in 0..2 {
                let read = |kind| store.read(&ending[0], to_move, kind, 1).unwrap();
                let [lengths, outcomes] = Kind::ALL.map(read);
                let grid = &lengths.grid;
                let next = store.next(game.next(&ending[0]), Kind::Dtw, 1).unwrap();
                let solved = store.work_out(grid, &next, None, 1).unwrap();
                let solved = solved[to_move].iter().map(|&value| match value {
                    STALEMATE => DRAW,
                    value => value,
                });
                assert!(solved.eq(lengths.values.iter().copied()));
                let mut seen = 0;
                for row in 0..grid.slices * grid.rows {
                    let Some(spot) = grid.spot(row) else {
                        continue;
                    };
                    for square in Bitboard(grid.free(&spot)) {
                        let setup = grid::setup(&grid.with(&spot.place, square), to_move);
                        let Some(pos) = game.position(setup).unwrap() else {
                            continue;
                        };
                        let found = match tables.look(&pos).unwrap() {
                            Dtw::Win(moves) => moves as u8,
                            Dtw::Draw => DRAW,
                            Dtw::Loss(moves) => !(moves as u8),
                        };
                        let at = 64 * row + square as usize;
                        assert_eq!(lengths.values[at], found, "{pos:?}");
                        let short = [outcomes.values[at], found].map(|value| shorten(game, value));
                        assert_eq!(short[0], short[1], "{pos:?}");
                        seen += 1;
                    }
                }
                assert!(seen > 1000, "{seen}");
            }
            drop((store, tables));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Files that are gone come back as they were, and outcomes also from the
    /// lengths that are there.
    #[test]
    fn makes_what_is_missing() {
        let dir = std::env::temp_dir().join(format!("make-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let game = Game::Antichess;
        let run = || make(game, &dir, named(game, "KvP").unwrap(), 1).unwrap();
        run();
        // The pawn, and the five that it promotes to.
        assert_eq!(held(game, &dir).unwrap().len(), 2 * 6);
        let gone = [
            ("KvP", Kind::Wdl),
            ("KvR", Kind::Dtw),
            ("KvQ", Kind::Wdl),
            ("KvK", Kind::Wdl),
        ];
        let files = gone.map(|(text, kind)| path(game, &dir, &named(game, text).unwrap()[0], kind));
        let read = || files.each_ref().map(|file| std::fs::read(file).unwrap());
        let before = read();
        for file in &files {
            std::fs::remove_file(file).unwrap();
        }
        run();
        assert!(before == read());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Of an ending's wins and losses of more than 100 half-moves, the 50-move
    /// rule leaves as many as in Syzygy's tables.
    #[test]
    fn the_rule_draws_what_comes_too_late() {
        let dir = std::env::temp_dir().join(format!("make-rule-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let game = Game::Antichess;
        let named = |text| named(game, text).unwrap();
        make(game, &dir, [named("KKvK"), named("KNvK")].concat(), 2).unwrap();
        let store = Store::new(game, &dir).unwrap();
        let counts = named("KKNvK")[0];
        let grid = Arc::new(Grid::new(counts));
        let next = |kind| store.next(game.next(&counts), kind, 1).unwrap();
        for threads in [1, 3] {
            let work_out = |kind, lengths| store.work_out(&grid, &next(kind), lengths, threads);
            let lengths = work_out(Kind::Dtw, None).unwrap();
            let outcomes = work_out(Kind::Wdl, Some(&lengths)).unwrap();
            let [mut won, mut lost] = [[0; 2]; 2];
            let both = lengths.iter().zip(&outcomes);
            for (length, outcome) in both.flat_map(|(one, other)| one.iter().zip(&other[..])) {
                let (length, outcome) = (*length, *outcome);
                let drawn = is_long(game, outcome);
                if is_long(game, length) {
                    let all = if length < DRAW { &mut won } else { &mut lost };
                    all[usize::from(drawn)] += 1;
                    assert_eq!(length < DRAW, outcome < DRAW);
                } else {
                    assert_eq!(shorten(game, length), shorten(game, outcome));
                }
            }
            assert_eq!([won, lost], [[157, 8], [187, 13]]);
        }
        drop(store);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Without its length a win or loss has the outcome that this comes down to.
    /// By the 50-move rule, those that are left long are drawn.
    #[test]
    fn outcomes_follow_from_the_lengths() {
        let told = |value: u8| arrange::TOLD[usize::from(value)];
        for game in Game::ALL {
            for value in (0..=u8::MAX).filter(|&value| value != UNTOLD) {
                let length = Dtw::of(told(value));
                let expected = match (length, game.is_long(length)) {
                    (Dtw::Win(_), false) => Wdl::Win,
                    (Dtw::Win(_), true) => Wdl::CursedWin,
                    (Dtw::Draw, _) => Wdl::Draw,
                    (Dtw::Loss(_), true) => Wdl::BlessedLoss,
                    (Dtw::Loss(_), false) => Wdl::Loss,
                };
                let outcome = Wdl::of(told(shorten(game, value)));
                assert_eq!(outcome, expected, "{length:?}");
            }
            assert_eq!(shorten(game, UNTOLD), UNTOLD);
            let kinds = [STANDS, !STANDS, CURSED, !CURSED, before(CURSED)];
            let long = kinds.map(|value| is_long(game, value));
            assert_eq!(long, [false, false, true, true, true]);
        }
    }

    /// A win is a move longer than the loss that it leads to, but the longest
    /// stands for all beyond it.
    #[test]
    fn values_count_the_moves() {
        assert_eq!([0, 1, 125, LONGEST].map(before), [255, 254, 130, !LONGEST]);
        assert_eq!([255, 254, 130, !LONGEST].map(before), [1, 2, 126, LONGEST]);
        assert_eq!(before(DRAW), DRAW);
    }

    #[test]
    fn a_word_names_every_ending_once() {
        fn counts(game: Game, words: [&str; 5]) -> [usize; 5] {
            words.map(|text| named(game, text).unwrap().len())
        }
        let words = ["2", "3", "4", "4vK", "KRPvK"];
        assert_eq!(counts(Game::Antichess, words), [21, 21 + 126, 714, 209, 1]);
        // Two or three pieces beside the kings, or up to three against a king.
        let words = ["3", "4", "5", "4vK", "KRPvK"];
        assert_eq!(
            counts(Game::Atomic, words),
            [5, 5 + 30, 5 + 30 + 110, 5 + 15 + 35, 1]
        );
        for (game, text, same) in [
            (Game::Antichess, "RvK", "KvR"),
            (Game::Atomic, "KNvKR", "KRvKN"),
        ] {
            assert_eq!(named(game, text), named(game, same));
        }
        for text in ["", "1", "6", "6vK", "KRP", "KRPvX"] {
            assert!(named(Game::Antichess, text).is_err(), "{text}");
        }
        for text in ["2", "1vK", "6", "KvK", "RvK", "KKRvK"] {
            assert!(named(Game::Atomic, text).is_err(), "{text}");
        }
    }
}
