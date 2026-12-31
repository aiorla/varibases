//! The tables of a folder, and what they say of a position.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use sha2::{Digest, Sha256};
use shakmaty::variant::VariantPosition;
use shakmaty::{Move, MoveList, Position};

use crate::make::grid::place;
use crate::reader::{CHECKSUM, Counts, Dtw, Kind, Side, Table, Wdl, counts, file_name, upright};
use crate::rules::{COUNT, Game};

/// The half-moves of a cursed win and of a blessed loss. So many are too late at any count.
pub const LATE: u16 = COUNT as u16 + 1;

/// The path of an ending's table in a folder.
pub fn path(game: Game, dir: &Path, counts: &Counts, kind: Kind) -> PathBuf {
    dir.join(file_name(game.word(), counts, kind))
}

/// A table and the bytes of its file.
pub struct Mapped {
    pub table: Table,
    pub bytes: Mmap,
}

impl Mapped {
    /// Opens the table of an ending in a folder.
    pub fn open(game: Game, dir: &Path, counts: &Counts, kind: Kind) -> Result<Mapped, String> {
        let path = path(game, dir, counts, kind);
        let open = || {
            let bytes = File::open(&path).and_then(|file| {
                // SAFETY: a table gets its name once it is whole, and nothing
                // writes to it after that.
                unsafe { Mmap::map(&file) }
            });
            let bytes = bytes.map_err(|error| error.to_string())?;
            let table = Table::open(&bytes)?;
            if (table.game.as_str(), &table.counts, table.kind) != (game.word(), counts, kind) {
                return Err("another table".into());
            }
            Ok(Mapped { table, bytes })
        };
        open().map_err(|error: String| format!("{}: {error}", path.display()))
    }

    /// Whether the file has the bytes that it was written with.
    pub fn is_whole(&self) -> bool {
        let (bytes, checksum) = self.bytes.split_at(self.bytes.len() - CHECKSUM);
        Sha256::digest(bytes)[..] == *checksum
    }
}

/// The tables of a game that a folder holds, in order.
pub fn held(game: Game, dir: &Path) -> Result<Vec<(Counts, Kind)>, String> {
    let bad = |error| format!("{}: {error}", dir.display());
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(bad)? {
        let name = entry.map_err(bad)?.file_name();
        let ending = name.to_str().and_then(|name| name.split('.').next());
        let Some(ending) = ending.and_then(counts) else {
            continue;
        };
        let own = |&kind: &Kind| *file_name(game.word(), &ending, kind) == *name;
        all.extend(Kind::ALL.into_iter().find(own).map(|kind| (ending, kind)));
    }
    all.sort();
    Ok(all)
}

/// What the tables of a kind tell of who wins.
pub trait Told: Copy + PartialEq + std::fmt::Debug {
    const KIND: Kind;
    fn of_value(value: u16) -> Self;
    /// What a length comes down to, if it isn't too long for the 50-move rule.
    fn of_length(length: Dtw) -> Self;
    /// What it is to the side that moves there. An outcome only stays the same if
    /// that move begins the 50-move rule's count anew.
    fn before(self) -> Self;
    /// The more, the better for the side to move.
    fn worth(self) -> i64;
}

impl Told for Dtw {
    const KIND: Kind = Kind::Dtw;

    fn of_value(value: u16) -> Dtw {
        Dtw::of(value)
    }

    fn of_length(length: Dtw) -> Dtw {
        length
    }

    fn before(self) -> Dtw {
        match self {
            Dtw::Win(moves) => Dtw::Loss(moves),
            Dtw::Draw => Dtw::Draw,
            Dtw::Loss(moves) => Dtw::Win(moves + 1),
        }
    }

    /// The quicker win is better, and the slower loss.
    fn worth(self) -> i64 {
        match self {
            Dtw::Win(moves) => i64::from(u32::MAX) - i64::from(moves),
            Dtw::Draw => 0,
            Dtw::Loss(moves) => i64::from(moves) - i64::from(u32::MAX),
        }
    }
}

impl Told for Wdl {
    const KIND: Kind = Kind::Wdl;

    fn of_value(value: u16) -> Wdl {
        Wdl::of(value)
    }

    fn of_length(length: Dtw) -> Wdl {
        match length {
            Dtw::Win(_) => Wdl::Win,
            Dtw::Draw => Wdl::Draw,
            Dtw::Loss(_) => Wdl::Loss,
        }
    }

    fn before(self) -> Wdl {
        match self {
            Wdl::Loss => Wdl::Win,
            Wdl::BlessedLoss => Wdl::CursedWin,
            Wdl::Draw => Wdl::Draw,
            Wdl::CursedWin => Wdl::BlessedLoss,
            Wdl::Win => Wdl::Loss,
        }
    }

    fn worth(self) -> i64 {
        self as i64
    }
}

/// The better of two for the side to move.
pub fn better<T: Told>(one: T, two: T) -> T {
    if one.worth() < two.worth() { two } else { one }
}

/// The tables of a game in a folder, open.
pub struct Tables {
    pub game: Game,
    dir: PathBuf,
    all: HashMap<(Counts, Kind), Mapped>,
}

impl Tables {
    pub fn open(game: Game, dir: &Path) -> Result<Tables, String> {
        let each = held(game, dir)?.into_iter();
        let all = each.map(|own| Ok((own, Mapped::open(game, dir, &own.0, own.1)?)));
        Ok(Tables {
            game,
            dir: dir.into(),
            all: all.collect::<Result<_, String>>()?,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn get(&self, counts: &Counts, kind: Kind) -> Result<&Mapped, String> {
        let path = || path(self.game, &self.dir, counts, kind);
        let missing = || format!("{} is missing", path().display());
        self.all.get(&(*counts, kind)).ok_or_else(missing)
    }

    /// What a position is worth to the side to move, by the tables of a kind.
    pub fn look<T: Told>(&self, pos: &VariantPosition) -> Result<T, String> {
        self.look_by(pos, &pos.legal_moves())
    }

    /// The same for a position with these moves.
    fn look_by<T: Told>(&self, pos: &VariantPosition, moves: &MoveList) -> Result<T, String> {
        match self.game.ended(pos, moves) {
            Some(length) => Ok(T::of_length(length)),
            None => self.tell(pos, moves),
        }
    }

    /// The same for a position with these moves, though its game has ended. A
    /// table doesn't tell what the moves to look up settle, so it is worth the
    /// best that they lead to, or what the table says if that is better. If every
    /// move is a capture, they alone count: always in Antichess, where one has to
    /// be made, and in Atomic maybe with one in passing, of which the table knows
    /// nothing.
    pub fn tell<T: Told>(&self, pos: &VariantPosition, moves: &MoveList) -> Result<T, String> {
        let looked_up = self.looked_up(moves);
        if looked_up.is_empty() {
            return Ok(T::of_value(self.value(pos, T::KIND)?));
        }
        let best = self.best(pos, &looked_up)?;
        // Who promotes to a queen could also do so to a rook.
        if looked_up.len() == moves.len() {
            return Ok(best);
        }
        Ok(better(best, T::of_value(self.value(pos, T::KIND)?)))
    }

    /// Within how many half-moves the side that wins a position can force a capture, a
    /// pawn's move or the game's end and win from there, or `LATE` if the 50-move rule
    /// draws the game first. None if neither side wins. This takes `wdl` and `dtz`
    /// tables.
    pub fn half_moves(&self, pos: &VariantPosition) -> Result<Option<u16>, String> {
        let moves = pos.legal_moves();
        let wins = match self.look_by(pos, &moves)? {
            Wdl::Draw => return Ok(None),
            Wdl::CursedWin | Wdl::BlessedLoss => return Ok(Some(LATE)),
            outcome => outcome == Wdl::Win,
        };
        let own = |pos: &_, moves: &_, wins| match self.soon(pos, moves, wins)? {
            None => self.stored(pos, wins),
            soon => Ok::<_, String>(soon),
        };
        if let Some(found) = own(pos, &moves, wins)? {
            return Ok(Some(found));
        }
        // The table tells it at the other side's turns, so it takes a look at each move
        // that doesn't begin the count anew, or if it wins at those that keep the win.
        let nowhere = || format!("no table tells the half-moves of {}", pos.board());
        let mut all = Vec::new();
        for &m in moves.iter().filter(|m| !m.is_zeroing()) {
            let mut after = pos.clone();
            after.play_unchecked(m);
            let replies = after.legal_moves();
            if !wins || self.look_by::<Wdl>(&after, &replies)? == Wdl::Loss {
                all.push(own(&after, &replies, !wins)?.ok_or_else(nowhere)? + 1);
            }
        }
        let all = all.into_iter();
        let found = if wins { all.min() } else { all.max() };
        found.ok_or_else(nowhere).map(Some)
    }

    /// The same for the position before a move, if that is the one to make.
    pub fn half_moves_by(&self, m: Move, after: &VariantPosition) -> Result<u16, String> {
        let then = if m.is_zeroing() {
            matches!(self.look(after)?, Wdl::Win | Wdl::Loss).then_some(0)
        } else {
            self.half_moves(after)?
        };
        Ok(then.map_or(LATE, |then| LATE.min(then + 1)))
    }

    /// The half-moves of a win or a loss that stands and has these moves, if a look at
    /// them finds it: if the winner needs no more than `Game::soon` once it is to move. The
    /// tables don't tell these.
    fn soon(
        &self,
        pos: &VariantPosition,
        moves: &MoveList,
        wins: bool,
    ) -> Result<Option<u16>, String> {
        if self.game.ended(pos, moves).is_some() {
            return Ok(Some(0));
        }
        let play = |&m: &Move| {
            let mut after = pos.clone();
            after.play_unchecked(m);
            after
        };
        let all = moves.iter().copied();
        let (anew, others): (MoveList, MoveList) = all.partition(|m| m.is_zeroing());
        if !wins {
            let mut most = 1;
            for after in others.iter().map(play) {
                match self.soon(&after, &after.legal_moves(), true)? {
                    Some(soon) => most = most.max(soon + 1),
                    None => return Ok(None),
                }
            }
            return Ok(Some(most));
        }
        for after in anew.iter().map(play) {
            if self.look::<Wdl>(&after)? == Wdl::Loss {
                return Ok(Some(1));
            }
        }
        for after in others.iter().map(play) {
            // Any other move that wins so soon ends the game in Atomic, which takes a check.
            // In Antichess it leaves only moves that begin the count anew, but never none, as
            // a side without a move has won.
            if self.game == Game::Atomic && !after.is_check() {
                continue;
            }
            let replies = after.legal_moves();
            let forced = match self.game {
                Game::Antichess => replies.iter().all(|m| m.is_zeroing()),
                Game::Atomic => replies.is_empty(),
            };
            if forced && self.look_by::<Wdl>(&after, &replies)? == Wdl::Loss {
                return Ok(Some(self.game.soon()));
            }
        }
        Ok(None)
    }

    /// What the `dtz` table itself says of a position that the side to move wins, or
    /// loses. None if it doesn't have these.
    fn stored(&self, pos: &VariantPosition, wins: bool) -> Result<Option<u16>, String> {
        self.read(pos, Kind::Dtz, |table, to_move| table.dtz(to_move, wins))
    }

    /// Those of a position's moves that are looked up.
    pub fn looked_up(&self, moves: &MoveList) -> MoveList {
        let all = moves.iter().copied();
        all.filter(|&m| self.game.looks_up(m)).collect()
    }

    /// What its table of lengths or outcomes says of a position by itself.
    pub fn value(&self, pos: &VariantPosition, kind: Kind) -> Result<u16, String> {
        let value = self.read(pos, kind, |table, to_move| table.sides.get(to_move))?;
        value.ok_or_else(|| format!("a {} table has no such value", kind.word()))
    }

    /// What its table of a kind says of a position on one of its sides, by who is to move
    /// there.
    fn read(
        &self,
        pos: &VariantPosition,
        kind: Kind,
        side: impl Fn(&Table, usize) -> Option<&Side>,
    ) -> Result<Option<u16>, String> {
        let place = place(pos.board());
        let counts = place.map(|side| side.map(|set| set.count() as u8));
        let (counts, to_move, swapped) = upright(&counts, usize::from(pos.turn().is_black()));
        let Mapped { table, bytes } = self.get(&counts, kind)?;
        let set = |side: usize, kind: usize| place[side ^ usize::from(swapped)][kind].0;
        Ok(side(table, to_move).map(|side| side.get(bytes, swapped, set, |_| ())))
    }

    /// The best that these moves of a position lead to, one at least.
    pub fn best<T: Told>(&self, pos: &VariantPosition, moves: &MoveList) -> Result<T, String> {
        let mut best = T::of_length(Dtw::Loss(0));
        for &m in moves {
            let mut after = pos.clone();
            after.play_unchecked(m);
            best = better(best, self.look::<T>(&after)?.before());
        }
        Ok(best)
    }
}
