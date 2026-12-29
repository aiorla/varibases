//! The tables of a folder, and what they say of a position.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use sha2::{Digest, Sha256};
use shakmaty::variant::VariantPosition;
use shakmaty::{MoveList, Position};

use crate::make::grid::place;
use crate::reader::{CHECKSUM, Counts, Dtw, Kind, Table, Wdl, counts, file_name, upright};
use crate::rules::Game;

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

/// What the tables of a kind tell.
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
        let moves = pos.legal_moves();
        match self.game.ended(pos, &moves) {
            Some(length) => Ok(T::of_length(length)),
            None => self.tell(pos, &moves),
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
            return self.told(pos);
        }
        let best = self.best(pos, &looked_up)?;
        // Who promotes to a queen could also do so to a rook.
        if looked_up.len() == moves.len() {
            return Ok(best);
        }
        Ok(better(best, self.told(pos)?))
    }

    /// Those of a position's moves that are looked up.
    pub fn looked_up(&self, moves: &MoveList) -> MoveList {
        let all = moves.iter().copied();
        all.filter(|&m| self.game.looks_up(m)).collect()
    }

    /// What its table says of a position by itself.
    fn told<T: Told>(&self, pos: &VariantPosition) -> Result<T, String> {
        let place = place(pos.board());
        let counts = place.map(|side| side.map(|set| set.count() as u8));
        let (counts, to_move, swapped) = upright(&counts, usize::from(pos.turn().is_black()));
        let Mapped { table, bytes } = self.get(&counts, T::KIND)?;
        let set = |side: usize, kind: usize| place[side ^ usize::from(swapped)][kind].0;
        Ok(T::of_value(table.sides[to_move].get(bytes, swapped, set)))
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
