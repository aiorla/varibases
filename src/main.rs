//! The program: makes tables, checks them and looks positions up in them.

use std::cmp::Reverse;
use std::path::Path;

use shakmaty::fen::Fen;
use shakmaty::variant::VariantPosition;
use shakmaty::{CastlingMode, Position, Setup};

use varibases::check::check;
use varibases::make::{make, named};
use varibases::reader::{Dtw, Wdl, name};
use varibases::rules::{COUNT, Game};
use varibases::tables::{LATE, Tables, Told, held};

const USAGE: &str = "\
Endgame tablebases for chess variants. An ending has three tables: dtw tells in how
many moves a side wins, wdl only who wins, by the 50-move rule, and dtz how soon a
capture or pawn's move can come that keeps a win from this rule.

varibases make GAME DIR ENDING... [--threads N]
    Makes the tables of the endings in a folder, and of all that they lead to,
    but those that it holds already.
varibases check GAME DIR [ENDING...] [--positions N] [--threads N]
    Checks a folder's tables, or those of the endings: dtw against the rules, wdl
    against dtw, or against the moves where the 50-move rule matters, and dtz
    against the moves. It takes N positions from all over each with each side to
    move, 20,000 by default. With 0 it only checks that the files are whole.
varibases probe GAME DIR FEN
    Says how a position ends and what each move leads to, by the wdl tables if a
    dtw one is missing. With dtz tables it also goes by the FEN's count of
    half-moves for the 50-move rule.

A game is antichess or atomic. An ending is a name such as KRPvK. 4 stands for
all endings of up to four pieces, and 4vK for up to four pieces against a king.";

/// What the commands take.
struct Options {
    free: Vec<String>,
    /// All the machine's, if not said.
    threads: usize,
    positions: usize,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let mut options = Options {
            free: Vec::new(),
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            positions: 20_000,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut number = |least: usize| {
                let value = args.next().and_then(|value| value.parse().ok());
                let value = value.filter(|&n| n >= least);
                value.ok_or(format!("{arg} takes a number from {least}"))
            };
            match arg.as_str() {
                "--threads" => options.threads = number(1)?,
                "--positions" => options.positions = number(0)?,
                other if other.starts_with("--") => return Err(format!("unknown option {other}")),
                _ => options.free.push(arg.clone()),
            }
        }
        Ok(options)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("varibases {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(command) => run(command, &args[1..]),
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run(command: &str, args: &[String]) -> Result<(), String> {
    if !["make", "check", "probe"].contains(&command) {
        return Err(format!("unknown command {command}, see varibases help"));
    }
    let options = Options::parse(args)?;
    let [game, dir, rest @ ..] = &options.free[..] else {
        return Err(format!(
            "{command} takes a game and a folder, see varibases help"
        ));
    };
    let Some(game) = Game::ALL.into_iter().find(|own| own.word() == game) else {
        let all = Game::ALL.map(Game::word).join(" and ");
        return Err(format!("{game} is no game with tables, only {all}"));
    };
    let dir = Path::new(dir);
    let endings = |words: &[String]| -> Result<Vec<_>, String> {
        let all: Result<Vec<_>, String> = words.iter().map(|word| named(game, word)).collect();
        Ok(all?.concat())
    };
    match command {
        "make" if rest.is_empty() => Err("make takes endings, see varibases help".into()),
        "make" => make(game, dir, endings(rest)?, options.threads),
        "check" => {
            let mut own = held(game, dir)?;
            if !rest.is_empty() {
                let endings = endings(rest)?;
                let missing = |ending| own.iter().all(|(held, _)| held != ending);
                if let Some(ending) = endings.iter().find(|&ending| missing(ending)) {
                    return Err(format!("{} has no {}", dir.display(), name(ending)));
                }
                own.retain(|(held, _)| endings.contains(held));
            }
            let checked = check(game, dir, &own, options.positions, options.threads)?;
            println!("{} tables and {checked} positions checked", own.len());
            Ok(())
        }
        _ => probe(game, dir, &rest.join(" ")),
    }
}

/// Says how a position ends, and what each move leads to, the best first: with
/// lengths, or where one is missing without any.
fn probe(game: Game, dir: &Path, fen: &str) -> Result<(), String> {
    let bad = |error: &str| format!("{fen:?}: {error}");
    let setup = fen
        .parse::<Fen>()
        .map_err(|error| bad(&error.to_string()))?;
    let setup = Setup::from(setup);
    if setup.castling_rights.any() {
        return Err(bad("no table knows of castling"));
    }
    let position = game.position(setup).map_err(|error| bad(&error))?;
    let position = position.ok_or_else(|| bad("the side to move could take the king"))?;
    let tables = Tables::open(game, dir)?;
    let lengths = lines(&tables, &position, |length| match length {
        Dtw::Win(moves) => format!("win in {moves}"),
        Dtw::Draw => "draw".into(),
        Dtw::Loss(moves) => format!("loss in {moves}"),
    });
    let all = lengths.or_else(|error| {
        let outcomes = lines(&tables, &position, |outcome| match outcome {
            Wdl::Win => "win".into(),
            Wdl::CursedWin => "cursed win".into(),
            Wdl::Draw => "draw".into(),
            Wdl::BlessedLoss => "blessed loss".into(),
            Wdl::Loss => "loss".into(),
        });
        outcomes.map_err(|_| error)
    });
    println!("{}", all?.join("\n"));
    Ok(())
}

/// What the tables of a kind tell of a position, and then of each move, with what
/// the 50-move rule makes of it as far as other tables tell that.
fn lines<T: Told>(
    tables: &Tables,
    position: &VariantPosition,
    text: impl Fn(T) -> String,
) -> Result<Vec<String>, String> {
    let draw = T::of_length(Dtw::Draw);
    let late = |half_moves: u16| position.halfmoves().saturating_add(half_moves.into()) > COUNT;
    let line = |told: T, half_moves: Option<u16>| {
        let mut line = text(told);
        if let Some(half_moves) = half_moves.filter(|_| told != draw) {
            if half_moves < LATE {
                line += &format!(", dtz {half_moves}");
            }
            if late(half_moves) {
                line += ", a draw by the 50-move rule";
            }
        }
        line
    };
    let own = tables.look(position)?;
    let half_moves = tables.half_moves(position).unwrap_or_else(|_| {
        // Outcomes alone tell it with the count at zero.
        let outcome = tables.look(position);
        matches!(outcome, Ok(Wdl::CursedWin | Wdl::BlessedLoss)).then_some(LATE)
    });
    let moves = position.legal_moves().into_iter().map(|m| {
        let mut after = position.clone();
        after.play_unchecked(m);
        let told = tables.look::<T>(&after)?.before();
        Ok((m, told, tables.half_moves_by(m, &after).ok()))
    });
    let mut moves = moves.collect::<Result<Vec<_>, String>>()?;
    moves.sort_by_key(|&(_, told, half_moves)| {
        let drawn = half_moves.is_some_and(late);
        Reverse(if drawn { draw } else { told }.worth())
    });
    let moves = moves.into_iter().map(|(m, told, half_moves)| {
        let uci = m.to_uci(CastlingMode::Standard);
        format!("{uci} {}", line(told, half_moves))
    });
    Ok([line(own, half_moves)].into_iter().chain(moves).collect())
}
