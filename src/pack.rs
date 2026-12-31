//! Packs the values of a table: the opposite of `reader`.

use std::cmp::Reverse;

use sha2::{Digest, Sha256};

use crate::reader::{
    ALIGNED, Counts, Group, Kind, MOST_COVERED, MOST_SYMBOLS, Order, PART, Places, SPAN, VERSION,
    name,
};

/// The value of a position that a table doesn't tell. A reader never asks for
/// it, so any value will do.
pub const FREE: u16 = u16::MAX;
/// With a value: this one, or any that is worse for the side to move.
pub const WORSE: u16 = 1 << 12;

/// So many symbols choose the free values, and then all of them pack.
const FIRST: usize = 1023;
/// A pair that stands less often doesn't become a symbol, which takes seven
/// bytes itself.
const LEAST_PAIRS: u32 = 6;

/// A part of a table, packed.
#[derive(PartialEq)]
pub struct Packed {
    codes: u32,
    symbols: u16,
    index_bits: u8,
    bytes: Vec<u8>,
}

impl Packed {
    /// How many bytes it takes in a file.
    pub fn size(&self) -> usize {
        self.bytes.len()
    }
}

#[derive(Clone, Copy)]
struct Symbol {
    /// The two that make it, or none for a value.
    pair: Option<(u16, u16)>,
    /// The one value that it stands for, if it is one.
    value: Option<u16>,
    /// How many values it covers.
    covers: usize,
}

/// A step that makes symbols of pairs: by symbol, whether it is the first of
/// such pairs, and whether it is the second. Only a pair of two alike has a
/// symbol that is both, and then no other pair has it, so that no two of a
/// step's pairs overlap.
type Step = Vec<(bool, bool)>;

/// The number of a pair of symbols.
fn pair(one: u16, two: u16) -> usize {
    usize::from(one) << 12 | usize::from(two)
}

/// Packs one part after another.
pub struct Packer {
    /// By pair, how often it stands, and the symbol that it becomes or 0.
    counts: Vec<u32>,
    becomes: Vec<u16>,
    cover: Cover,
}

impl Default for Packer {
    fn default() -> Packer {
        let pairs = 1 << 24;
        Packer {
            counts: vec![0; pairs],
            becomes: vec![0; pairs],
            cover: Cover::default(),
        }
    }
}

impl Packer {
    /// Packs the values of a part: 1 to `PART` of them, and up to
    /// `MOST_SYMBOLS` different ones, as each has a symbol. The same values
    /// always give the same bytes.
    pub fn pack(&mut self, values: &[u16]) -> Packed {
        assert!((1..=PART).contains(&values.len()));
        // Where there is a choice, the value before stands on at first. Symbols
        // learnt from that choose better ones, and those the symbols to keep.
        let symbols = self.learn(&fill(values), FIRST);
        let codes = self.cover.cover(values, &symbols);
        let stands = stands(&symbols);
        let each = codes.iter().flat_map(|&code| &stands[usize::from(code)]);
        let chosen: Vec<u16> = each.copied().collect();
        let symbols = self.learn(&chosen, MOST_SYMBOLS);
        let codes = self.cover.cover(values, &symbols);
        encode(&symbols, &codes, values.len())
    }

    /// Learns the symbols to pack values with, `room` at most: each value, and
    /// then pairs of symbols that often stand together.
    fn learn(&mut self, values: &[u16], room: usize) -> Vec<Symbol> {
        let mut seen = vec![false; MOST_VALUES + 1];
        values
            .iter()
            .for_each(|&value| seen[usize::from(value)] = true);
        let (mut symbols, mut of) = (Vec::new(), vec![0; MOST_VALUES + 1]);
        for value in (0..=MOST_VALUES as u16).filter(|&value| seen[usize::from(value)]) {
            of[usize::from(value)] = symbols.len() as u16;
            symbols.push(Symbol {
                pair: None,
                value: Some(value),
                covers: 1,
            });
        }
        let mut packed: Vec<u16> = values.iter().map(|&value| of[usize::from(value)]).collect();
        while let Some(step) = self.choose(&mut symbols, &packed, room) {
            self.join(&step, &mut packed);
        }
        for (one, two) in symbols.iter().filter_map(|symbol| symbol.pair) {
            self.becomes[pair(one, two)] = 0;
        }
        symbols
    }

    /// Makes symbols of the pairs that stand most often: all those that stand at
    /// least half as often as the first, but for any that may overlap with one
    /// before it. None if there is no such pair, or no room.
    fn choose(&mut self, symbols: &mut Vec<Symbol>, packed: &[u16], room: usize) -> Option<Step> {
        let mut pairs = Vec::new();
        let mut alike = false;
        for window in packed.windows(2) {
            let (one, two) = (window[0], window[1]);
            // Of three alike, the first two are a pair.
            alike = one == two && !alike;
            if one == two && !alike {
                continue;
            }
            let count = &mut self.counts[pair(one, two)];
            if *count == 0 {
                pairs.push((one, two));
            }
            *count += 1;
        }
        let covers = |symbol: u16| symbols[usize::from(symbol)].covers;
        let mut often = Vec::new();
        for (one, two) in pairs {
            let count = std::mem::take(&mut self.counts[pair(one, two)]);
            if count >= LEAST_PAIRS && covers(one) + covers(two) <= MOST_COVERED {
                often.push((count, one, two));
            }
        }
        often.sort_unstable_by_key(|&pair| Reverse(pair));
        let &(most, ..) = often.first()?;
        let mut step = vec![(false, false); MOST_SYMBOLS];
        let before = symbols.len();
        for (count, one, two) in often {
            if 2 * count < most || symbols.len() >= room {
                break;
            }
            let (a, b) = (usize::from(one), usize::from(two));
            if step[a].1 || step[b].0 {
                continue;
            }
            step[a].0 = true;
            step[b].1 = true;
            self.becomes[pair(one, two)] = symbols.len() as u16;
            let (a, b) = (symbols[a], symbols[b]);
            symbols.push(Symbol {
                pair: Some((one, two)),
                value: a.value.filter(|_| a.value == b.value),
                covers: a.covers + b.covers,
            });
        }
        (symbols.len() > before).then_some(step)
    }

    /// Joins the pairs of a step wherever they stand.
    fn join(&self, step: &Step, packed: &mut Vec<u16>) {
        let (mut from, mut to) = (0, 0);
        while from < packed.len() {
            let mut symbol = packed[from];
            from += 1;
            if step[usize::from(symbol)].0
                && let Some(&two) = packed.get(from)
                && step[usize::from(two)].1
            {
                let becomes = self.becomes[pair(symbol, two)];
                if becomes != 0 {
                    symbol = becomes;
                    from += 1;
                }
            }
            packed[to] = symbol;
            to += 1;
        }
        packed.truncate(to);
    }
}

/// The greatest value of a table.
const MOST_VALUES: usize = 4095;

/// A number for how bad a value is for the side to move: the slower win is
/// worse, and the quicker loss.
fn badness(value: u16) -> u16 {
    match value {
        0 => WORSE,
        win if win % 2 == 1 => win,
        loss => 3 * WORSE - loss,
    }
}

/// The values, each the same as that before it where this will do.
pub fn fill(values: &[u16]) -> Vec<u16> {
    let first = values.iter().find(|&&value| value != FREE);
    let mut last = first.map_or(0, |value| value & !WORSE);
    let each = values.iter().map(|&value| {
        let own = value & !WORSE;
        let stands = value == FREE || value != own && badness(last) >= badness(own);
        if !stands {
            last = own;
        }
        last
    });
    each.collect()
}

/// The values that each symbol stands for.
fn stands(symbols: &[Symbol]) -> Vec<Vec<u16>> {
    let mut all: Vec<Vec<u16>> = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let values = match (symbol.pair, symbol.value) {
            (Some((one, two)), _) => [&all[usize::from(one)][..], &all[usize::from(two)]].concat(),
            (None, value) => vec![value.expect("a symbol is a value or a pair")],
        };
        all.push(values);
    }
    all
}

/// So many positions are looked at together, as bits. What a thread then goes
/// through fits in its processor's cache.
const ROW: usize = 1024;
const WORDS: usize = ROW / 64;
type Row = [u64; WORDS];
/// So many rows are covered at a time. No symbol goes on from one lot to the
/// next.
const ROWS: usize = 64;
/// So many rows are remembered. The longest symbol goes on for five.
const RING: usize = 8;
/// So many of the longest symbols that fit at a position are tried.
const KEPT: usize = 4;
/// None is kept.
const NONE: u16 = u16::MAX;

/// Covers values with symbols.
struct Cover {
    /// By row, modulo `RING`, and symbol: where it fits.
    fits: Vec<Row>,
}

impl Default for Cover {
    fn default() -> Cover {
        Cover {
            fits: vec![[0; WORDS]; RING * MOST_SYMBOLS],
        }
    }
}

/// The symbols that stand for one value.
struct Single {
    /// By value, its symbol, or `NONE`.
    of: Vec<u16>,
    /// The symbols, that of the best value first.
    ordered: Vec<u16>,
    /// By value, the place among them from which on they stand for one that is
    /// no better.
    from: Vec<u16>,
}

impl Single {
    fn new(symbols: &[Symbol]) -> Single {
        let mut own: Vec<(u16, u16)> = Vec::new();
        for (i, symbol) in symbols.iter().enumerate() {
            if let (None, Some(value)) = (symbol.pair, symbol.value) {
                own.push((value, i as u16));
            }
        }
        own.sort_by_key(|&(value, _)| badness(value));
        let mut of = vec![NONE; MOST_VALUES + 1];
        for &(value, symbol) in &own {
            of[usize::from(value)] = symbol;
        }
        let from = (0..=MOST_VALUES as u16)
            .map(|value| own.partition_point(|&(other, _)| badness(other) < badness(value)) as u16);
        Single {
            of,
            from: from.collect(),
            ordered: own.into_iter().map(|(_, symbol)| symbol).collect(),
        }
    }
}

impl Cover {
    /// About the fewest symbols that stand for these values, whatever they give
    /// the free ones.
    fn cover(&mut self, values: &[u16], symbols: &[Symbol]) -> Vec<u16> {
        let single = Single::new(symbols);
        let mut longest: Vec<u16> = (0..symbols.len() as u16).collect();
        longest.sort_by_key(|&symbol| Reverse(symbols[usize::from(symbol)].covers));
        let mut codes = Vec::new();
        // By position, the fewest symbols from there to the end, and the first
        // of those.
        let mut best = vec![0u32; ROWS * ROW + 1];
        let mut which = vec![0u16; ROWS * ROW];
        for values in values.chunks(ROWS * ROW) {
            best[values.len()] = 0;
            // Nothing fits past the end.
            self.fits.fill([0; WORDS]);
            for (row, own) in values.chunks(ROW).enumerate().rev() {
                self.fit(row, own, symbols, &single);
                let kept = self.keep(row, own.len(), &longest);
                for (i, kept) in kept[..own.len()].iter().enumerate().rev() {
                    let at = row * ROW + i;
                    let mut least = (u32::MAX, NONE);
                    for &symbol in kept.iter().take_while(|&&symbol| symbol != NONE) {
                        let after = best[at + symbols[usize::from(symbol)].covers];
                        if after < least.0 {
                            least = (after, symbol);
                        }
                    }
                    (best[at], which[at]) = (least.0 + 1, least.1);
                }
            }
            let mut at = 0;
            while at < values.len() {
                codes.push(which[at]);
                at += symbols[usize::from(which[at])].covers;
            }
        }
        codes
    }

    /// Finds where the symbols fit in a row, once that is known for those after
    /// it.
    fn fit(&mut self, row: usize, values: &[u16], symbols: &[Symbol], single: &Single) {
        let place = |row: usize| row % RING * MOST_SYMBOLS;
        let own = place(row);
        for &symbol in &single.ordered {
            self.fits[own + usize::from(symbol)] = [0; WORDS];
        }
        // Where every symbol fits, and by place in their order, where they do
        // from that one on.
        let mut free = [0u64; WORDS];
        let mut from = vec![[0u64; WORDS]; single.ordered.len()];
        for (at, &value) in values.iter().enumerate() {
            let (word, bit) = (at / 64, 1 << (at % 64));
            if value == FREE {
                free[word] |= bit;
            } else if value & WORSE != 0 {
                from[usize::from(single.from[usize::from(value & !WORSE)])][word] |= bit;
            } else {
                self.fits[own + usize::from(single.of[usize::from(value)])][word] |= bit;
            }
        }
        for (&symbol, from) in single.ordered.iter().zip(&from) {
            let fits = &mut self.fits[own + usize::from(symbol)];
            for (word, fits) in fits.iter_mut().enumerate() {
                free[word] |= from[word];
                *fits |= free[word];
            }
        }
        for (i, symbol) in symbols.iter().enumerate() {
            let Some((one, two)) = symbol.pair else {
                continue;
            };
            // It fits where its first half does, and its second after that.
            let (one, two) = (usize::from(one), usize::from(two));
            let by = symbols[one].covers;
            let first = &self.fits[place(row + by / ROW) + two];
            let second = &self.fits[place(row + by / ROW + 1) + two];
            let (words, bits) = (by % ROW / 64, by % 64);
            let word = |at: usize| {
                if at < WORDS {
                    first[at]
                } else {
                    second[at - WORDS]
                }
            };
            let after: [u64; WORDS + 1] = std::array::from_fn(|at| word(at + words));
            let one = &self.fits[own + one];
            self.fits[own + i] = std::array::from_fn(|at| {
                one[at] & (after[at] >> bits | after[at + 1] << 1 << (63 - bits))
            });
        }
    }

    /// Finds the longest symbols that fit at each position of a row, the
    /// longest first.
    fn keep(&self, row: usize, positions: usize, longest: &[u16]) -> [[u16; KEPT]; ROW] {
        let fits = &self.fits[row % RING * MOST_SYMBOLS..][..MOST_SYMBOLS];
        let mut kept = [[NONE; KEPT]; ROW];
        // By rank, the positions that have none yet.
        let mut open = [[0u64; WORDS]; KEPT];
        for (word, open) in open[0].iter_mut().enumerate() {
            let left = positions.saturating_sub(64 * word);
            *open = if left < 64 { (1 << left) - 1 } else { u64::MAX };
        }
        for rank in 1..KEPT {
            open[rank] = open[0];
        }
        for &symbol in longest {
            let fits = &fits[usize::from(symbol)];
            let new: Row = std::array::from_fn(|word| fits[word] & open[KEPT - 1][word]);
            if new.iter().fold(0, |any, new| any | new) == 0 {
                continue;
            }
            for (word, mut left) in new.into_iter().enumerate() {
                while left != 0 {
                    let bit = left.isolate_lowest_one();
                    left ^= bit;
                    let rank = open.iter().take_while(|open| open[word] & bit == 0).count();
                    open[rank][word] ^= bit;
                    kept[64 * word + bit.trailing_zeros() as usize][rank] = symbol;
                }
            }
            if open[KEPT - 1] == [0; WORDS] {
                break;
            }
        }
        kept
    }
}

/// The bytes that `reader::Part` reads.
fn encode(symbols: &[Symbol], codes: &[u16], positions: usize) -> Packed {
    let mut often = vec![0u32; symbols.len()];
    for &code in codes {
        often[usize::from(code)] += 1;
    }
    // The symbols are numbered anew, the most frequent first, so that what a
    // lookup reads of them often lies close together.
    let mut order: Vec<usize> = (0..symbols.len()).collect();
    order.sort_by_key(|&symbol| Reverse(often[symbol]));
    let mut number = vec![0u16; symbols.len()];
    for (new, &symbol) in order.iter().enumerate() {
        number[symbol] = new as u16;
    }

    // An entry of the index stands for the positions in 64 to 128 bytes of
    // codes. Half as many would take 2% off a table, and a lookup 4 to 18%
    // longer.
    let entries = codes.len() * 3 / 2 / 64;
    let index_bits = (4..16)
        .find(|&bits: &u32| positions >> bits <= entries)
        .unwrap_or(16);
    let (mut spans, mut index) = (Vec::new(), Vec::new());
    // A code's place, and how many values come before it.
    let (mut at, mut before) = (0, 0);
    let covers = |at: usize| symbols[usize::from(codes[at])].covers;
    for range in (0..positions).step_by(1 << index_bits) {
        if range % (1 << SPAN) == 0 {
            let (mut at, mut before) = (at, before);
            while before + covers(at) <= range {
                before += covers(at);
                at += 1;
            }
            spans.push(at as u32);
        }
        let middle = (range + (1 << index_bits >> 1)).min(positions - 1);
        while before + covers(at) <= middle {
            before += covers(at);
            at += 1;
        }
        let span = spans[range >> SPAN];
        index.push((at as u32 - span) | ((middle - before) as u32) << SPAN);
    }

    let mut bytes = Vec::new();
    bytes.extend(spans.iter().copied().flat_map(u32::to_le_bytes));
    bytes.extend(index.iter().copied().flat_map(u32::to_le_bytes));
    for &symbol in &order {
        bytes.extend((symbols[symbol].covers as u16 - 1).to_le_bytes());
    }
    for &symbol in &order {
        let twelve = |numbers: [usize; 3]| {
            numbers
                .iter()
                .rev()
                .fold(0, |all, &number| all << 12 | number as u64)
        };
        let rule = match (symbols[symbol].value, symbols[symbol].pair) {
            (Some(value), _) => twelve([value.into(), MOST_SYMBOLS, 0]),
            (None, Some((one, two))) => {
                let (one, two) = (usize::from(one), usize::from(two));
                twelve([
                    number[one].into(),
                    number[two].into(),
                    symbols[one].covers - 1,
                ])
            }
            (None, None) => unreachable!("a symbol is a value or a pair"),
        };
        bytes.extend(&rule.to_le_bytes()[..5]);
    }
    for two in codes.chunks(2) {
        let number = |at: usize| {
            two.get(at)
                .map_or(0, |&code| u32::from(number[usize::from(code)]))
        };
        let both = (number(0) | number(1) << 12).to_le_bytes();
        bytes.extend(&both[..1 + two.len()]);
    }
    Packed {
        codes: codes.len() as u32,
        symbols: symbols.len() as u16,
        index_bits: index_bits as u8,
        bytes,
    }
}

/// The squares of a group in the order of these places.
pub fn squares(group: Group, places: &Places) -> Vec<u8> {
    let mut squares: Vec<u8> = group.board().collect();
    squares.sort_by_key(|&square| places[usize::from(square)]);
    squares
}

/// The bytes of a table: for each side to move, the order of its positions and
/// their values, packed. `has` says which ones a `dtz` table has: see `Table`.
pub fn file(
    game: &str,
    counts: &Counts,
    kind: Kind,
    has: u8,
    sides: &[(Order, Vec<Packed>)],
) -> Vec<u8> {
    let (ending, word) = (name(counts), kind.word());
    let mut bytes = format!("varibases {VERSION} {game} {ending} {word}\n").into_bytes();
    bytes.extend((kind == Kind::Dtz).then_some(has));
    let mut starts = Vec::new();
    for (order, parts) in sides {
        let groups = order.groups();
        for (i, own) in groups.iter().enumerate() {
            let near = order.near.as_ref().filter(|_| i + 1 == groups.len());
            let near = near.map(|near| (groups[near.to].group, near));
            bytes.extend(near.map(|(other, _)| other.letter()));
            bytes.push(own.group.letter());
            match near {
                _ if i == 0 => (),
                None => bytes.extend(squares(own.group, &own.places)),
                Some((other, near)) => {
                    let each = other
                        .board()
                        .map(|square| &near.places[usize::from(square)]);
                    bytes.extend(each.flat_map(|places| squares(own.group, places)));
                }
            }
        }
        for part in parts {
            starts.push(bytes.len());
            bytes.extend([0; 8]);
            bytes.extend(part.codes.to_le_bytes());
            bytes.extend(part.symbols.to_le_bytes());
            bytes.extend([part.index_bits, 0]);
        }
    }
    for (part, start) in sides.iter().flat_map(|(_, parts)| parts).zip(starts) {
        bytes.resize(bytes.len().next_multiple_of(ALIGNED), 0);
        let own = (bytes.len() as u64).to_le_bytes();
        bytes[start..start + 8].copy_from_slice(&own);
        bytes.extend(&part.bytes);
    }
    bytes.resize(bytes.len().next_multiple_of(ALIGNED), 0);
    let checksum = Sha256::digest(&bytes);
    bytes.extend(checksum);
    bytes
}
