//! Makes tables.
//!
//! An ending is worked out from those that its captures and promotions lead to
//! (`read`, `around`), 64 positions at a time (`grid`, `solve`): first the lengths
//! of its wins, and then by the 50-move rule which ones stand, and within how many
//! half-moves the next capture or pawn's move comes. Each table is packed in the
//! order that takes the least room (`arrange`).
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
use arrange::{Known, TOLD};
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

/// By the 50-move rule, a value counts the half-moves up to the next capture,
/// pawn's move or game's end instead. A win that the rule draws counts as the
/// longest. All else goes the same way as with lengths. A table of outcomes
/// doesn't tell the half-moves, so there a win that stands counts as one in so
/// many.
const STANDS: u8 = 1;
const CURSED: u8 = LONGEST;

/// Whether the 50-move rule may draw a win or loss of this length.
fn is_long(game: Game, value: u8) -> bool {
    match value {
        UNTOLD | DRAW => false,
        moves if moves < DRAW => game.is_long(Dtw::Win(moves.into())),
        moves => game.is_long(Dtw::Loss((!moves).into())),
    }
}

/// What a value becomes for a table of outcomes: the length of a win or loss
/// goes, and 0 moves stand for it, or 1 for one that the 50-move rule draws. In a
/// table these have the values that `Wdl::of` reads. Without `by_rule` the value is
/// a length, and the rule draws what is long.
fn shorten(game: Game, by_rule: bool, value: u8) -> u8 {
    let drawn = u8::from(match by_rule {
        true => [CURSED, !CURSED].contains(&value),
        false => is_long(game, value),
    });
    match value {
        UNTOLD | DRAW => value,
        moves if moves < DRAW => drawn,
        _ => !drawn,
    }
}

/// What a value by the 50-move rule becomes for a `dtz` table, where it tells `wins` or
/// losses: the half-moves, unless a look at the moves finds them. That the rule draws
/// one is told by the outcomes.
fn half_moves(game: Game, value: u8, wins: bool) -> u8 {
    let (half_moves, soon) = if wins {
        (value, game.soon())
    } else {
        (!value, game.soon() + 1)
    };
    if half_moves < CURSED && u16::from(half_moves) > soon {
        half_moves
    } else {
        UNTOLD
    }
}

/// By each value, what it becomes for a table of a kind, and what stands for that
/// in the file. Where no length is long, outcomes come from lengths as well. In a
/// `dtz` table `wins` are told, or losses.
fn told(game: Game, kind: Kind, wins: bool) -> ([u8; 256], [u16; 256]) {
    let plain = std::array::from_fn(|value| match kind {
        Kind::Dtw => value as u8,
        Kind::Wdl => shorten(game, true, value as u8),
        Kind::Dtz => half_moves(game, value as u8, wins),
    });
    let told = plain.map(|value| match kind {
        Kind::Dtz if value != UNTOLD => value.into(),
        _ => TOLD[usize::from(value)],
    });
    (plain, told)
}

/// A position's value by the 50-move rule, from its length and from what the
/// solver finds by the rule, which is a draw also where only the rule makes it one.
/// It stays one where the length is `UNTOLD`, and no table tells it there either.
fn by_rule(length: u8, found: u8) -> u8 {
    match found {
        DRAW if length < UNTOLD => CURSED,
        DRAW if length > DRAW => !CURSED,
        _ => found,
    }
}

/// Whether these two are of one position: the same side wins, and what the rule
/// draws is long. A table tells a stalemate as a draw.
fn agree(game: Game, length: u8, half_moves: u8) -> bool {
    match half_moves {
        _ if length == UNTOLD => true,
        DRAW => length == DRAW || is_long(game, length),
        STALEMATE => length == DRAW,
        0 => length == 0,
        won if won < DRAW => (1..=LONGEST).contains(&length),
        _ => length > DRAW,
    }
}

/// The lengths of endings of so many pieces stay in memory once they are read. All
/// else goes when no ending needs it.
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
    /// By kind of table, where it may tell anything worse. In `dtz` that is nowhere.
    worse: [[Vec<u64>; 2]; 3],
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
            if pieces(counts) <= STAY && kind == Kind::Dtw {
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
        let mut left = self.leave_out(&grid, &next, &own, false, threads);
        drop(next);
        let [win, loss] = longest(&grid, &own, threads);
        if win == LONGEST {
            return Err(format!(
                "{}: a win takes {LONGEST} moves or more, too many for this program",
                name(&counts)
            ));
        }
        // Each table is written as soon as it can be, and then goes what no other
        // needs, as packing takes the most time.
        let mut written = Vec::new();
        let mut write = |kind: Kind, own: &[MmapMut; 2], left: &Left| {
            if lacks[kind as usize] {
                let bytes = self.write(&grid, kind, own, left, threads)?;
                written.push(format!("{bytes} bytes for {}", kind.word()));
            }
            Ok::<_, String>(())
        };
        finish(&grid, &mut own, &left.told, threads);
        write(Kind::Dtw, &own, &left)?;
        // Where no win is long, the lengths tell the outcomes.
        let long = [win, !loss].iter().any(|&value| is_long(self.game, value));
        if !long {
            write(Kind::Wdl, &own, &left)?;
        }
        if lacks[1] && long || lacks[2] {
            let began = Instant::now();
            if pieces(&counts) > self.together && grid.slices == 1 && !known {
                // The lengths wait in files, so that what follows gets their memory.
                for own in &mut own {
                    let mut waits = self.room(&counts, grid.positions())?;
                    waits.copy_from_slice(own);
                    *own = waits;
                }
            }
            let next = self.next(self.game.next(&counts), Kind::Wdl, threads)?;
            let mut ruled = self.work_out(&grid, &next, Some(&own), threads)?;
            solved += began.elapsed();
            drop(own);
            if lacks[1] && long {
                let by_rule = self.leave_out(&grid, &next, &ruled, true, threads);
                [_, left.worse[1], _] = by_rule.worse;
            }
            drop(next);
            finish(&grid, &mut ruled, &left.told, threads);
            if long {
                write(Kind::Wdl, &ruled, &left)?;
            }
            write(Kind::Dtz, &ruled, &left)?;
        }
        println!(
            "{} {} positions, a win in {win} at most, {}, {:.1} s to solve, {:.1} s in all",
            name(&counts),
            2 * grid.positions(),
            written.join(", "),
            solved.as_secs_f64(),
            started.elapsed().as_secs_f64()
        );
        Ok(())
    }

    /// What a table may leave out of an ending with these values, which are lengths
    /// or `by_rule`. `next` is by tables of the same kind as they are.
    fn leave_out(
        &self,
        grid: &Grid,
        next: &Next,
        own: &[MmapMut; 2],
        by_rule: bool,
        threads: usize,
    ) -> Left {
        let (around, width) = (next.around(), grid.width());
        let none = || [(); 2].map(|()| vec![0; grid.slices * grid.rows]);
        let mut left = Left {
            told: none(),
            worse: [none(), none(), none()],
        };
        let Left {
            told,
            worse: [lengths, outcomes, _],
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
                            (*told, settled) = around.leave_out(&row, values, by_rule);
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
    /// many threads. Gives its size.
    fn write(
        &self,
        grid: &Grid,
        kind: Kind,
        own: &[MmapMut; 2],
        left: &Left,
        threads: usize,
    ) -> Result<usize, String> {
        let told = [true, false].map(|wins| told(self.game, kind, wins));
        let known = |side: usize, wins: bool| {
            let (plain, told) = &told[usize::from(!wins)];
            Known {
                values: &own[side],
                worse: &left.worse[kind as usize][side],
                plain,
                told,
            }
        };
        // Where both sides have the same pieces, the first is always the one to move.
        let alike = grid.counts[0] == grid.counts[1];
        let mut sides = Vec::new();
        for side in 0..if alike { 1 } else { 2 } {
            if kind != Kind::Dtz {
                let (_, packed) = arrange::pack(grid, &[known(side, true)], threads);
                sides.push((0, packed));
                continue;
            }
            // A side's wins, at its own turns or as the other's losses.
            let other = if alike { side } else { 1 - side };
            let either = [(side, true), (other, false)];
            let all = either.map(|(to_move, wins)| known(to_move, wins));
            // Where one of these has nothing to tell, the other follows from the moves.
            if all.iter().all(|known| known.tells(threads)) {
                let (which, packed) = arrange::pack(grid, &all, threads);
                let (to_move, wins) = either[which];
                sides.push((1 << (2 * to_move + usize::from(!wins)), packed));
            }
        }
        sides.sort_by_key(|&(bit, _)| bit);
        let has = sides.iter().map(|&(bit, _)| bit).sum();
        let sides: Vec<_> = sides.into_iter().map(|(_, packed)| packed).collect();
        let bytes = file(self.game.word(), &grid.counts, kind, has, &sides);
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

/// Leaves of an ending's values those that a table tells, the squares `told` of
/// each row.
fn finish(grid: &Grid, own: &mut [MmapMut; 2], told: &[Vec<u64>; 2], threads: usize) {
    let width = grid.width();
    for (own, told) in own.iter_mut().zip(told) {
        let blocks = own.chunks_mut(BLOCK * width).zip(told.chunks(BLOCK));
        share(threads, blocks, |(values, told)| {
            for (values, &told) in values.chunks_mut(width).zip(told) {
                for (square, value) in values.iter_mut().enumerate() {
                    *value = match *value {
                        _ if told >> square & 1 == 0 => UNTOLD,
                        STALEMATE => DRAW,
                        value => value,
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
    use shakmaty::variant::VariantPosition;
    use shakmaty::{Bitboard, EnPassantMode, Position, Square};

    use super::*;
    use crate::check::check;
    use crate::pack::{FREE, Packer};
    use crate::reader::{Side, Table, Wdl};
    use crate::tables::{LATE, Tables, held};
    use crate::unpack::unpack;

    /// Tables made anew follow from the rules, and don't depend on the number
    /// of threads or on whether these work on one ending together, nor on the
    /// machine. A change to what the maker or the packer chooses changes the
    /// checksums, one of all lengths and outcomes and one of all half-moves. Gives a
    /// folder with these tables.
    fn made(game: Game, words: &[&str], count: usize, checksums: [&str; 2]) -> PathBuf {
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
            (dir, files)
        });
        let [(dir, files), (other, same)] = &sets[..] else {
            unreachable!("two ways");
        };
        assert_eq!(files.len(), Kind::ALL.len() * count);
        assert!(files == same);
        std::fs::remove_dir_all(other).unwrap();
        let mut all = [Sha256::new(), Sha256::new()];
        for (name, bytes) in files {
            let half_moves = name.to_str().unwrap().ends_with(".dtz.vbt");
            all[usize::from(half_moves)].update(bytes);
            if half_moves {
                // It holds nothing else, also where it may tell anything.
                for side in &Table::open(bytes).unwrap().sides {
                    let values = unpack(bytes, side, 0, |value| value);
                    let told = |&value: &u16| (1..LATE).contains(&value);
                    assert!(values.iter().all(told), "{name:?}");
                }
            }
        }
        let all = all.map(|all| {
            let digits = all.finalize();
            let digits: Vec<_> = digits.iter().map(|byte| format!("{byte:02x}")).collect();
            digits.concat()
        });
        assert_eq!(all, checksums);
        dir.clone()
    }

    /// The least half-moves that a move of a side that wins takes, or the most of one that
    /// loses, by those of the positions that they lead to, if `then` tells them.
    fn by_moves(
        tables: &Tables,
        pos: &VariantPosition,
        wins: bool,
        then: impl Fn(&VariantPosition) -> Option<u16>,
    ) -> Option<u16> {
        let each = pos.legal_moves().into_iter().filter_map(|m| {
            let mut after = pos.clone();
            after.play_unchecked(m);
            let stands = !wins || tables.look::<Wdl>(&after).unwrap() == Wdl::Loss;
            stands.then(|| match m.is_zeroing() {
                true => Some(1),
                false => then(&after).map(|then| then + 1),
            })
        });
        if wins {
            each.flatten().min()
        } else {
            each.collect::<Option<Vec<_>>>()?.into_iter().max()
        }
    }

    /// The half-moves of a win or a loss, if they are no more than `most`.
    fn within(tables: &Tables, pos: &VariantPosition, wins: bool, most: u16) -> Option<u16> {
        if tables.game.ended(pos, &pos.legal_moves()).is_some() {
            return Some(0);
        }
        let then = |after: &_| within(tables, after, !wins, most - 1);
        (most > 0).then(|| by_moves(tables, pos, wins, then))?
    }

    /// The reader finds half-moves as the format's page says, whichever turns a table has.
    /// Here it tells 77 for each, and 4 of 7 wins and losses in the ending's outcomes are
    /// now such that the 50-move rule draws. So it shows which ones come from the moves,
    /// and that no win goes by a blessed loss.
    fn reads_half_moves(game: Game, dir: &Path, ending: &str) {
        let counts = named(game, ending).unwrap()[0];
        let [outcomes, half_moves] =
            [Kind::Wdl, Kind::Dtz].map(|kind| path(game, dir, &counts, kind));
        let bytes = std::fs::read(&outcomes).unwrap();
        let sides = Table::open(&bytes).unwrap().sides;
        let write = |path, kind, has, values: &dyn Fn(&Side) -> Vec<u16>| {
            let packed = |side| vec![Packer::default().pack(&values(side))];
            let sides = sides.iter().map(|side| (side.order.clone(), packed(side)));
            let bytes = file(game.word(), &counts, kind, has, &sides.collect::<Vec<_>>());
            std::fs::write(path, bytes).unwrap();
        };
        write(&outcomes, Kind::Wdl, 0, &|side| {
            let values = unpack(&bytes, side, 0, |value| value);
            let each = values.into_iter().enumerate();
            let each = each.map(|(at, value)| match value {
                1 | 2 if at % 7 > 2 => value + 2,
                _ => value,
            });
            each.collect()
        });
        let grid = Grid::new(counts);
        // How many are told by a look at the moves, by the table, by the moves that it tells,
        // and not at all.
        let mut seen = [0; 4];
        for (has, winners) in [(0b0101, true), (0b1010, false)] {
            write(&half_moves, Kind::Dtz, has, &|side| {
                vec![77; side.order.positions()]
            });
            let tables = Tables::open(game, dir).unwrap();
            let mut compare = |pos: &VariantPosition| {
                let outcome: Wdl = tables.look(pos).unwrap();
                let wins = outcome == Wdl::Win;
                let alone =
                    |pos: &_, wins| within(&tables, pos, wins, game.soon() + u16::from(!wins));
                let own = |pos: &_, wins| alone(pos, wins).or((wins == winners).then_some(77));
                let expected = match outcome {
                    Wdl::Draw => Some(None),
                    Wdl::CursedWin | Wdl::BlessedLoss => Some(Some(LATE)),
                    _ => {
                        let found = own(pos, wins);
                        let found = found
                            .or_else(|| by_moves(&tables, pos, wins, |after| own(after, !wins)));
                        seen[match found {
                            Some(77) => 1,
                            Some(78) => 2,
                            Some(_) => 0,
                            None => 3,
                        }] += 1;
                        found.map(Some)
                    }
                };
                assert_eq!(tables.half_moves(pos).ok(), expected, "{has:#b} {pos:?}");
            };
            for (at, to_move) in (0..grid.positions())
                .step_by(17)
                .flat_map(|at| [(at, 0), (at, 1)])
            {
                let square = Square::new((at % 64) as u32);
                let spot = grid
                    .spot(at / 64)
                    .filter(|spot| !spot.taken.contains(square));
                let place = spot.map(|spot| grid.with(&spot.place, square));
                let Some(Some(pos)) =
                    place.map(|place| game.position(grid::setup(&place, to_move)).unwrap())
                else {
                    continue;
                };
                compare(&pos);
                // A pawn's double step may be taken in passing.
                for m in pos.legal_moves() {
                    let mut after = pos.clone();
                    after.play_unchecked(m);
                    if after.ep_square(EnPassantMode::Legal).is_some() {
                        compare(&after);
                    }
                }
            }
        }
        assert!(seen.iter().all(|&seen| seen > 50), "{seen:?}");
    }

    /// Endings with alike pieces, with pawns of one side and of both, whose best
    /// move may be to take one in passing, and with the same pieces on both
    /// sides: all 21 of two pieces, and the knight with each side's pawn or one
    /// of the five that it promotes to.
    #[test]
    fn antichess_tables_follow_from_the_rules() {
        let checksums = [
            "551d27aca9ff21b575624e4bd9edeb5637f6b3dd849a95b920a72cccfae2df2e",
            "30d4c036e03d1cdb49106969e05f140eb9b1a59608ead1207543611e43d82d74",
        ];
        let dir = made(Game::Antichess, &["2", "NPvP"], 21 + 6 * 6, checksums);
        reads_half_moves(Game::Antichess, &dir, "NPvP");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Mates, stalemates, and kings next to each other.
    #[test]
    fn atomic_tables_follow_from_the_rules() {
        let checksums = [
            "f204882a2693bb174a22697324b8122bfa61a8e54e4043253688012fb3675a9a",
            "07f40f2432a917cb09282fcbd997cb149caa1ca4deeeaca71d1d61ba1d5e06db",
        ];
        let dir = made(Game::Atomic, &["3"], 5, checksums);
        reads_half_moves(Game::Atomic, &dir, "KPvK");
        std::fs::remove_dir_all(dir).unwrap();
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
                let [lengths, outcomes] = [Kind::Dtw, Kind::Wdl].map(read);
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
                        let outcome = shorten(game, true, outcomes.values[at]);
                        assert_eq!(outcome, shorten(game, false, found), "{pos:?}");
                        seen += 1;
                    }
                }
                assert!(seen > 1000, "{seen}");
            }
            drop((store, tables));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Files that are gone come back as they were, and outcomes and half-moves also
    /// from the lengths that are there.
    #[test]
    fn makes_what_is_missing() {
        let dir = std::env::temp_dir().join(format!("make-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let game = Game::Antichess;
        let run = || make(game, &dir, named(game, "KvP").unwrap(), 1).unwrap();
        run();
        // The pawn, and the five that it promotes to.
        assert_eq!(held(game, &dir).unwrap().len(), 3 * 6);
        let gone = [
            ("KvP", Kind::Wdl),
            ("KvP", Kind::Dtz),
            ("KvR", Kind::Dtw),
            ("KvQ", Kind::Wdl),
            ("KvB", Kind::Dtz),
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
    /// rule leaves as many as in Syzygy's tables. By this rule each position without
    /// a capture is worth what its best move leads to, a half-move later.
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
            let mut seen = 0;
            for (at, side) in (0..grid.positions()).flat_map(|at| [(at, 0), (at, 1)]) {
                let (length, outcome) = (lengths[side][at], outcomes[side][at]);
                if is_long(game, length) {
                    let all = if length < DRAW { &mut won } else { &mut lost };
                    all[usize::from([CURSED, !CURSED].contains(&outcome))] += 1;
                    assert_eq!(length < DRAW, outcome < DRAW);
                } else {
                    let [length, outcome] = [(false, length), (true, outcome)]
                        .map(|(by_rule, value)| shorten(game, by_rule, value));
                    assert_eq!(length, outcome);
                    if at % 97 > 0 {
                        continue;
                    }
                }
                let Some(spot) = grid.spot(at / 64).filter(|_| threads == 1) else {
                    continue;
                };
                let square = Square::new((at % 64) as u32);
                if spot.taken.contains(square) {
                    continue;
                }
                let setup = grid::setup(&grid.with(&spot.place, square), side);
                let pos = game.position(setup).unwrap().unwrap();
                let moves = pos.legal_moves();
                if moves[0].is_capture() {
                    continue;
                }
                let later = moves.iter().map(|&m| {
                    let mut after = pos.clone();
                    after.play_unchecked(m);
                    let at = grid.position(&grid::place(after.board()), false);
                    let worth = |half_moves| {
                        if half_moves < 100 {
                            half_moves + 1
                        } else {
                            CURSED
                        }
                    };
                    match outcomes[1 - side][at] {
                        DRAW => DRAW,
                        won if won < DRAW => !worth(won),
                        lost => worth(!lost),
                    }
                });
                assert_eq!(outcome, later.min().unwrap(), "{pos:?}");
                seen += 1;
            }
            assert_eq!([won, lost], [[157, 8], [187, 13]]);
            assert!(threads > 1 || seen > 10_000, "{seen}");
        }
        drop(store);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Without its length a win or loss has the outcome that this comes down to. By
    /// the 50-move rule only the longest are drawn, and `dtz` tells the half-moves of
    /// wins or of losses.
    #[test]
    fn tables_tell_what_the_values_stand_for() {
        for game in Game::ALL {
            let of = |kind, wins, value: u8| told(game, kind, wins).1[usize::from(value)];
            let [lengths, outcomes] =
                [Kind::Dtw, Kind::Wdl].map(|kind| move |value| of(kind, true, value));
            for value in (0..=u8::MAX).filter(|&value| value != UNTOLD) {
                let length = Dtw::of(lengths(value));
                let long = game.is_long(length);
                let expected = match (length, long) {
                    (Dtw::Win(_), false) => Wdl::Win,
                    (Dtw::Win(_), true) => Wdl::CursedWin,
                    (Dtw::Draw, _) => Wdl::Draw,
                    (Dtw::Loss(_), true) => Wdl::BlessedLoss,
                    (Dtw::Loss(_), false) => Wdl::Loss,
                };
                let short = TOLD[usize::from(shorten(game, false, value))];
                assert_eq!(Wdl::of(short), expected, "{length:?}");
                assert!(long || outcomes(value) == short, "{length:?}");
            }
            let values = [0, STANDS, 100, CURSED, DRAW, !CURSED, !100, !STANDS, !0];
            assert_eq!(values.map(outcomes), [1, 1, 1, 3, 0, 4, 2, 2, 2]);
            // A look at the moves finds the least half-moves. All others are told once.
            for half_moves in (0..=100).chain([CURSED]) {
                let told = |wins| [half_moves, !half_moves].map(|own| of(Kind::Dtz, wins, own));
                let own = |soon| match u16::from(half_moves) {
                    own if (soon + 1..LATE).contains(&own) => own,
                    _ => FREE,
                };
                let (win, loss) = (own(game.soon()), own(game.soon() + 1));
                assert_eq!([true, false].map(told), [[win, FREE], [FREE, loss]]);
            }
            for value in [UNTOLD, DRAW] {
                assert_eq!(
                    [true, false].map(|wins| of(Kind::Dtz, wins, value)),
                    [FREE; 2]
                );
            }
            assert_eq!([lengths(UNTOLD), outcomes(UNTOLD)], [FREE; 2]);
        }
    }

    /// A win is a move longer than the loss that it leads to, but the longest
    /// stands for all beyond it.
    #[test]
    fn values_count_the_moves() {
        assert_eq!([0, 1, 125, LONGEST].map(before), [255, 254, 130, !LONGEST]);
        assert_eq!([255, 254, 130, !LONGEST].map(before), [1, 2, 126, LONGEST]);
        assert_eq!(before(DRAW), DRAW);
        assert_eq!([CURSED, !CURSED].map(before), [!CURSED, CURSED]);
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
