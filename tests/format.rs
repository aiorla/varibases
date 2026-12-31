//! The format: what `pack` writes is what `reader` and `unpack` read.

use std::collections::HashMap;

use varibases::pack::{FREE, Packer, WORSE, file};
use varibases::reader::{
    Counts, Dtw, Group, Kind, Leaders, MOST_AHEAD, OVER, Order, PART, Table, Wdl, compare, counts,
    file_name, name, turn, upright,
};
use varibases::unpack::unpack;

/// Random numbers from a fixed start.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    /// Values as tables have them: many alike together, many free, and some that
    /// may be worse.
    fn values(&mut self, count: usize) -> Vec<u16> {
        let mut values = Vec::with_capacity(count);
        while values.len() < count {
            let value = [FREE, self.below(9) as u16, self.below(300) as u16][self.below(3)];
            let longest = [2, 30, 9000][self.below(3)];
            let run = 1 + self.below(longest);
            let worse = self.below(40) as u16 | WORSE;
            values.extend((0..run).map(|i| match i % 7 {
                3 => FREE,
                5 => worse,
                _ => value,
            }));
        }
        values.truncate(count);
        values
    }

    /// An order of an ending's groups and their squares, pawns first. The last
    /// group is near to another one, if it should be and one has a single piece.
    fn order(&mut self, counts: &Counts, near: bool) -> Order {
        let mut groups = Group::all(counts);
        for i in (1..groups.len()).rev() {
            groups.swap(i, self.below(i + 1));
        }
        groups.sort_by_key(|group| !group.is_pawns());
        let last = groups.len() - 1;
        let single = (0..last).filter(|&i| near && groups[i].count == 1);
        let single: Vec<usize> = single.collect();
        let near = (!single.is_empty()).then(|| single[self.below(single.len())]);
        let with_squares = groups.iter().enumerate().map(|(i, &group)| {
            let near = near.filter(|_| i == last);
            let orders = near.map_or(1, |to| groups[to].board().len());
            let mut all = Vec::new();
            for _ in 0..orders {
                let mut squares: Vec<u8> = group.board().collect();
                for at in (1..squares.len()).rev().filter(|_| i > 0) {
                    squares.swap(at, self.below(at + 1));
                }
                all.extend(squares);
            }
            (group, all)
        });
        Order::new(&with_squares.collect::<Vec<_>>(), near).unwrap()
    }

    /// The bytes of a table with such values, and those by side to move.
    fn table(&mut self, ending: &str, near: bool) -> (Vec<u8>, Vec<Vec<u16>>) {
        let counts = counts(ending).unwrap();
        let mut packer = Packer::default();
        let (mut sides, mut all) = (Vec::new(), Vec::new());
        for _ in 0..if counts[0] == counts[1] { 1 } else { 2 } {
            let order = self.order(&counts, near);
            let values = self.values(order.positions());
            let parts = values.chunks(PART).map(|part| packer.pack(part)).collect();
            sides.push((order, parts));
            all.push(values);
        }
        (file("test", &counts, Kind::Dtw, 0, &sides), all)
    }

    /// Where the pieces of an ending stand, by side and kind.
    fn place(&mut self, counts: &Counts) -> [[u64; 6]; 2] {
        let mut place = [[0u64; 6]; 2];
        let mut taken = 0u64;
        for group in Group::all(counts) {
            for _ in 0..group.count {
                let bit = loop {
                    let board = group.board();
                    let square = usize::from(board.start) + self.below(board.len());
                    if taken & 1 << square == 0 {
                        break 1 << square;
                    }
                };
                taken |= bit;
                place[usize::from(group.side)][usize::from(group.kind)] |= bit;
            }
        }
        place
    }
}

/// Whether a value will do for one that was packed.
fn fits(read: u16, value: u16) -> bool {
    let worth = |value| match Dtw::of(value) {
        Dtw::Win(moves) => 5000 - moves as i32,
        Dtw::Draw => 0,
        Dtw::Loss(moves) => moves as i32 - 5000,
    };
    let own = value & !WORSE;
    value == FREE || read == own || value != own && worth(read) < worth(own)
}

/// Every value reads back, one at a time and all at once, also where a table
/// has several spans or a part so short that it holds few symbols. Where a worse
/// one will do, it may be that. The last group may be near to another.
#[test]
fn reads_what_was_packed() {
    let mut random = Random(1);
    let endings = ["KvK", "PvP", "KvP", "KRvK", "RPvN", "KPvPP"];
    for (ending, near) in endings
        .into_iter()
        .flat_map(|own| [(own, false), (own, true)])
    {
        let (bytes, values) = random.table(ending, near);
        let table = Table::open(&bytes).unwrap();
        assert_eq!(
            (table.game.as_str(), name(&table.counts)),
            ("test", ending.into())
        );
        assert_eq!(table.sides.len(), values.len());
        assert!(
            table
                .sides
                .iter()
                .all(|side| side.order.near.is_some() == near)
        );
        for (side, values) in table.sides.iter().zip(&values) {
            let whole = unpack(&bytes, side, 0, |value| value);
            assert_eq!((side.parts.len(), whole.len()), (1, values.len()));
            for (&read, &value) in whole.iter().zip(values) {
                assert!(fits(read, value), "{read} for {value}");
            }
            for _ in 0..20_000 {
                let place = random.place(&table.counts);
                let set = |side: usize, kind: usize| place[side][kind];
                let value = side.get(&bytes, false, set, |_| ());
                assert_eq!(value, whole[side.order.number(false, set)]);
                // The same position with the colours the other way around.
                let over = |side: usize, kind: usize| turn(OVER, place[side][kind]);
                assert_eq!(side.get(&bytes, true, over, |_| ()), value);
            }
        }
    }
}

/// The first lookup in a part, and no other, tells what to read ahead. That holds
/// the part's symbols, and what stands around them unless the index is long.
#[test]
fn tells_once_what_to_read_ahead() {
    let mut random = Random(5);
    for (ending, short) in [("KvK", true), ("PPvPP", true), ("KPvKP", false)] {
        let counts = counts(ending).unwrap();
        let order = random.order(&counts, false);
        let twice = |_| [random.below(1500) as u16; 2];
        let values = (0..order.positions() / 2).flat_map(twice);
        let part = Packer::default().pack(&values.collect::<Vec<_>>());
        let bytes = file("test", &counts, Kind::Dtw, 0, &[(order, vec![part])]);
        let table = Table::open(&bytes).unwrap();
        let side = &table.sides[0];
        let mut told = Vec::new();
        for _ in 0..100 {
            let place = random.place(&counts);
            let set = |side: usize, kind: usize| place[side][kind];
            side.get(&bytes, false, set, |range| told.push(range));
        }
        assert_eq!(told.len(), 1);
        let range = told.remove(0);
        assert!(range.len() <= MOST_AHEAD);
        // Nothing else has been read.
        let mut read = vec![0; bytes.len()];
        read[range.clone()].copy_from_slice(&bytes[range]);
        let part = &side.parts[0];
        let symbol = |at| part.symbol(&bytes, at);
        for symbol in (0..100).map(symbol) {
            assert_eq!(part.covers(&read, symbol), part.covers(&bytes, symbol));
            assert_eq!(part.rule(&read, symbol), part.rule(&bytes, symbol));
        }
        let codes = (0..100).all(|at| part.symbol(&read, at) == symbol(at));
        assert_eq!(codes, short, "{ending}");
    }
}

/// An order has each square of a group once, pawns first. Only the last group may
/// have several, one for each square of a single other piece.
#[test]
fn refuses_what_is_no_order() {
    let order = |ending: &str, letters: &str, near: Option<usize>, change: fn(&mut Vec<u8>)| {
        let all = Group::all(&counts(ending).unwrap());
        let groups = letters.bytes().map(|letter| {
            let group = all.iter().find(|group| group.letter() == letter).unwrap();
            (*group, group.board().collect())
        });
        let mut groups: Vec<(Group, Vec<u8>)> = groups.collect();
        let last = &mut groups.last_mut().unwrap().1;
        *last = last.repeat(if near.is_some() { 64 } else { 1 });
        change(last);
        Order::new(&groups, near).is_some()
    };
    let same = |_: &mut Vec<u8>| ();
    assert!(order("KRRvK", "RKk", None, same) && order("KRRvK", "RKk", Some(1), same));
    assert!(order("KPvK", "PKk", Some(0), same) && !order("KPvK", "KPk", None, same));
    // To two pieces, and to itself.
    assert!(!order("KRRvK", "RKk", Some(0), same) && !order("KRRvK", "RKk", Some(2), same));
    for near in [None, Some(1)] {
        // A square twice, one that isn't on the board, and one too few.
        assert!(!order("KRRvK", "RKk", near, |last| last[3] = 4));
        assert!(!order("KRRvK", "RKk", near, |last| last[3] = 64));
        assert!(!order("KRRvK", "RKk", near, |last| last.truncate(last.len() - 1)));
    }
}

/// A damaged file is refused or gives wrong values, but it never makes a lookup
/// fail or go on for ever.
#[test]
fn damage_does_no_harm() {
    for near in [false, true] {
        damage(near);
    }
}

fn damage(near: bool) {
    let mut random = Random(2);
    let (sound, _) = random.table("KRvK", near);
    let counts = counts("KRvK").unwrap();
    // Where its first part begins is told after the first line, the first group's
    // letter, and those of the others with their squares.
    let line = sound.iter().position(|&byte| byte == b'\n').unwrap() + 1;
    let start = line + 1 + 65 + if near { 2 + 64 * 64 } else { 65 };
    let first = u64::from_le_bytes(sound[start..start + 8].try_into().unwrap());
    let mut bytes = sound.clone();
    bytes[start..start + 8].fill(u8::MAX);
    assert!(Table::open(&bytes).is_err());
    assert!(Table::open(&sound[..sound.len() - 1]).is_err());
    // The second group is the first again.
    let mut bytes = sound.clone();
    bytes[line + 1] = bytes[line];
    assert!(Table::open(&bytes).is_err());
    let (mut refused, mut opened) = (0, 0);
    for i in 0..600 {
        let mut bytes = sound.clone();
        if i % 10 == 0 {
            bytes.truncate(random.below(sound.len()));
        } else {
            // The order of the squares is at the start, and the parts begin after.
            for _ in 0..1 + random.below(8) {
                let (start, parts) = bytes.split_at_mut(first as usize);
                let within = if random.below(3) == 0 { start } else { parts };
                let at = random.below(within.len());
                within[at] = random.below(256) as u8;
            }
        }
        let Ok(table) = Table::open(&bytes) else {
            refused += 1;
            continue;
        };
        opened += 1;
        assert_eq!(bytes.len(), sound.len(), "opens though it was cut off");
        for side in &table.sides {
            if name(&table.counts) == "KRvK" {
                for _ in 0..200 {
                    let place = random.place(&counts);
                    side.get(&bytes, false, |side, kind| place[side][kind], |_| ());
                }
            }
            for (i, part) in side.parts.iter().enumerate() {
                assert_eq!(unpack(&bytes, side, i, |value| value).len(), part.last + 1);
            }
        }
    }
    assert!(
        refused > 60 && opened > 60,
        "{refused} refused, {opened} opened"
    );
}

/// Only what the symmetries make of a position shares its number.
#[test]
fn only_images_share_a_number() {
    let mut random = Random(3);
    for ending in ["KRvK", "QQvK", "RRvN", "KvPP", "PPvP", "RPvN"] {
        let counts = counts(ending).unwrap();
        let symmetries = if ending.contains('P') { 2 } else { 8 };
        for i in 0..6 {
            let order = random.order(&counts, i % 2 == 1);
            let mut seen = HashMap::new();
            for _ in 0..3000 {
                let place = random.place(&counts);
                let image = |i| place.map(|side| side.map(|set| turn(i, set)));
                let least = (0..symmetries).map(image).min();
                for image in (0..symmetries).map(image) {
                    let number = order.number(false, |side, kind| image[side][kind]);
                    assert!(number < order.positions());
                    assert_eq!(*seen.entry(number).or_insert(least), least);
                }
            }
            assert!(seen.len() > 2000);
        }
    }
}

/// The first group stands in as few ways as the symmetries allow, and each way
/// has the symmetries that lead to the one that stands for it.
#[test]
fn leaders_are_as_few_as_can_be() {
    for (ending, kept) in [("PvK", 24), ("PPvK", 576), ("KvK", 10), ("QQvK", 278)] {
        let group = Group::all(&counts(ending).unwrap())[0];
        let leaders = Leaders::of(group);
        assert_eq!((leaders.to.len(), leaders.kept.len()), (group.ways(), kept));
        let (first, sets) = (group.board().start, group.sets());
        for (&(leader, symmetries), set) in leaders.to.iter().zip(&sets) {
            let leader = sets[leaders.kept[leader as usize] as usize] << first;
            let last = if group.is_pawns() { 2 } else { 8 };
            for symmetry in 0..8 {
                let leads = symmetry < last && turn(symmetry, set << first) == leader;
                assert_eq!(symmetries & 1 << symmetry != 0, leads);
            }
            assert_ne!(symmetries, 0);
        }
    }
}

#[test]
fn names_endings_and_what_tables_tell() {
    let ending = counts("KRPvK").unwrap();
    assert_eq!(ending, [[1, 0, 0, 1, 0, 1], [0, 0, 0, 0, 0, 1]]);
    let file = |kind| file_name("antichess", &ending, kind);
    assert_eq!(file(Kind::Dtw), "KRPvK.antichess.dtw.vbt");
    assert_eq!(file(Kind::Wdl), "KRPvK.antichess.wdl.vbt");
    assert_eq!(file(Kind::Dtz), "KRPvK.antichess.dtz.vbt");
    assert_eq!(upright(&ending, 1), (ending, 1, false));
    let [first, second] = ending;
    assert_eq!(upright(&[second, first], 1), (ending, 0, true));
    let alike = counts("RPvRP").unwrap();
    assert_eq!(upright(&alike, 1), (alike, 0, true));
    assert!(compare(&counts("RvPP").unwrap()).is_lt());
    assert!(compare(&counts("QvR").unwrap()).is_gt());
    for wrong in ["", "K", "Kv", "vK", "KvX", "KvKvK", "KQRBNvNP", "KvQRBNPP"] {
        assert_eq!(counts(wrong), None);
    }
    let lengths = [0, 1, 2, 3, 4, 4095].map(Dtw::of);
    let (win, loss) = (Dtw::Win, Dtw::Loss);
    assert_eq!(
        lengths,
        [Dtw::Draw, win(0), loss(0), win(1), loss(1), win(2047)]
    );
    let outcomes = [2, 4, 0, 3, 1].map(Wdl::of);
    use Wdl::{BlessedLoss, CursedWin, Draw, Loss, Win};
    assert_eq!(outcomes, [Loss, BlessedLoss, Draw, CursedWin, Win]);
    assert!(outcomes.is_sorted());
}

/// The first line tells the kind, and a program refuses one that is new to it.
#[test]
fn a_table_tells_its_kind() {
    let counts = counts("KvK").unwrap();
    let mut random = Random(4);
    let order = random.order(&counts, false);
    let values = random.values(order.positions());
    let sides = [(order, vec![Packer::default().pack(&values)])];
    for kind in Kind::ALL {
        let bytes = file("test", &counts, kind, 1, &sides);
        assert!(bytes.starts_with(format!("varibases 1 test KvK {}\n", kind.word()).as_bytes()));
        assert_eq!(Table::open(&bytes).unwrap().kind, kind);
        let at = bytes.iter().position(|&byte| byte == b'\n').unwrap() - 1;
        let mut new = bytes.clone();
        new[at] = b'x';
        let error = Table::open(&new).err().unwrap();
        assert!(error.ends_with("is new to this program"), "{error}");
    }
}

/// A table of half-moves has a side's wins at its own turns or at the other side's, or
/// neither, and a reader finds each where the file has it. No other file opens.
#[test]
fn half_moves_have_the_turns_that_the_file_says() {
    let mut random = Random(5);
    // By ending, how many of the four there are, and which two tell the same side's wins.
    for (ending, most, same) in [("KvN", 4, [0b1001, 0b0110]), ("KvK", 2, [0b11; 2])] {
        let counts = counts(ending).unwrap();
        let all = (0..most).map(|_| {
            let order = random.order(&counts, false);
            let values: Vec<_> = (0..order.positions()).map(|_| random.below(9)).collect();
            let values = values.into_iter().map(|value| value as u16).collect();
            (order, values)
        });
        let all: Vec<(Order, Vec<u16>)> = all.collect();
        for has in 0..1u8 << most {
            let own = |i: &usize| has >> i & 1 == 1;
            let sides = (0..most).filter(own).map(|i| {
                let (order, values) = &all[i];
                (order.clone(), vec![Packer::default().pack(values)])
            });
            let sides: Vec<_> = sides.collect();
            let bytes = file("test", &counts, Kind::Dtz, has, &sides);
            let table = Table::open(&bytes);
            assert_eq!(table.is_err(), same.iter().any(|&two| has & two == two));
            let Ok(table) = table else {
                continue;
            };
            for (i, (_, values)) in all.iter().enumerate() {
                let side = table.dtz(i / 2, i % 2 == 0);
                assert_eq!(side.is_some(), own(&i), "{ending} {has:#b} {i}");
                if let Some(side) = side {
                    assert!(unpack(&bytes, side, 0, |value| value) == *values);
                }
            }
            // One more or one less than there are, or one that this ending doesn't have.
            let at = bytes.iter().position(|&byte| byte == b'\n').unwrap() + 1;
            assert_eq!(bytes[at], has);
            for wrong in (0..8).map(|bit| has ^ 1 << bit) {
                let mut bytes = bytes.clone();
                bytes[at] = wrong;
                assert!(Table::open(&bytes).is_err(), "{ending} {wrong:#b}");
            }
        }
    }
}
