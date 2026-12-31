//! Runs the program's commands, as the README shows them.

use std::process::Command;

/// What the program prints, or its error.
fn run(args: &[&str]) -> Result<String, String> {
    let program = env!("CARGO_BIN_EXE_varibases");
    let output = Command::new(program).args(args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    if output.status.success() {
        Ok(text(output.stdout))
    } else {
        Err(text(output.stderr))
    }
}

#[test]
fn makes_checks_and_looks_up() {
    let dir = std::env::temp_dir().join(format!("varibases-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let at = dir.to_str().unwrap();
    run(&["make", "antichess", at, "RPvK", "--threads", "2"]).unwrap();
    let names = |kind: &str| -> Vec<_> {
        let all = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path());
        all.filter(|path| path.to_str().unwrap().ends_with(kind))
            .collect()
    };
    let count = names(".dtw.vbt").len();
    assert_eq!(
        [".wdl.vbt", ".dtz.vbt"].map(|kind| names(kind).len()),
        [count; 2]
    );

    let checked = run(&["check", "antichess", at, "--positions", "500"]).unwrap();
    assert!(
        checked.starts_with(&format!("{} tables and ", 3 * count)),
        "{checked}"
    );
    // What a position and its first moves lead to, at a count of half-moves.
    let first = |board: &str, half_moves: u32| {
        let fen = format!("{board} w - - {half_moves} 1");
        let lines = run(&["probe", "antichess", at, &fen]).unwrap();
        lines.lines().take(4).collect::<Vec<_>>().join("; ")
    };
    let (soon, later) = ("8/8/7k/8/4R3/1P6/8/8", "1R6/6k1/2P5/8/8/8/8/8");
    assert_eq!(
        first(soon, 0),
        "win in 27, dtz 1; b3b4 win in 27, dtz 1; e4e3 win in 27, dtz 3; e4e1 draw"
    );
    // The rook can't wait for the pawn any more.
    let too_late = "win in 27, dtz 1; b3b4 win in 27, dtz 1; e4e1 draw; e4e2 draw";
    assert_eq!(first(soon, 98), too_late);
    let forced = "win in 20, dtz 6; b8b1 win in 20, dtz 6; b8b2 win in 20, dtz 6; \
                  b8b3 win in 20, dtz 6";
    assert_eq!(first(later, 94), forced);
    let drawn = "win in 20, dtz 6, a draw by the 50-move rule; ";
    assert!(first(later, 95).starts_with(drawn));

    // Without the tables of half-moves, only those are known that a look at the moves finds.
    for path in names(".dtz.vbt") {
        std::fs::remove_file(path).unwrap();
    }
    assert_eq!(first(soon, 98), too_late);
    assert_eq!(
        first(later, 95),
        "win in 20; b8b1 win in 20; b8b2 win in 20; b8b3 win in 20"
    );
    // Without the lengths, outcomes are, but have nothing to be checked against.
    for path in names(".dtw.vbt") {
        std::fs::remove_file(path).unwrap();
    }
    assert_eq!(
        first(soon, 0),
        "win, dtz 1; b3b4 win, dtz 1; e4e3 win, dtz 3; e4e1 draw"
    );
    let error = run(&["check", "antichess", at]).unwrap_err();
    assert!(error.contains("is missing"), "{error}");
    let whole = run(&["check", "antichess", at, "--positions", "0"]).unwrap();
    assert_eq!(whole, format!("{count} tables and 0 positions checked\n"));

    // A table goes by what it says, not by the name of its file.
    let [outcomes, lengths] =
        ["wdl", "dtw"].map(|kind| dir.join(format!("KvR.antichess.{kind}.vbt")));
    std::fs::rename(outcomes, lengths).unwrap();
    let error = run(&["check", "antichess", at, "--positions", "0"]).unwrap_err();
    assert!(error.contains("another table"), "{error}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn knows_atomic_too() {
    let dir = std::env::temp_dir().join(format!("varibases-atomic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let at = dir.to_str().unwrap();
    run(&["make", "atomic", at, "KQvK"]).unwrap();
    let checked = run(&["check", "atomic", at, "--positions", "500"]).unwrap();
    assert!(checked.starts_with("3 tables and "), "{checked}");
    let told = run(&["probe", "atomic", at, "7k/8/5K2/8/8/8/8/6Q1 w - - 0 1"]).unwrap();
    assert!(
        told.starts_with("win in 1, dtz 1\ng1g7 win in 1, dtz 1\nf6e5 win in 2, dtz 3\n"),
        "{told}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn says_what_is_wrong() {
    for (args, wrong) in [
        (&["take"][..], "unknown command take"),
        (&["make", "antichess"], "make takes a game and a folder"),
        (
            &["make", "chess", "x", "KvR"],
            "chess is no game with tables",
        ),
        (&["make", "antichess", "x"], "make takes endings"),
        (&["make", "antichess", "x", "KvX"], "KvX is no ending"),
        (
            &["make", "antichess", "x", "KvR", "--threads", "0"],
            "a number from 1",
        ),
        (&["check", "antichess", "no-such-folder"], "no-such-folder"),
        (&["probe", "antichess", "x", "8/8 w"], "8/8 w"),
        (
            &["make", "atomic", "x", "RvK"],
            "RvK is no ending of atomic",
        ),
        (
            &["probe", "atomic", "x", "r3k3/8/8/8/8/8/8/4K3 w q - 0 1"],
            "castling",
        ),
        (
            &["probe", "atomic", "x", "4k3/8/8/8/8/8/4Q3/K7 w - - 0 1"],
            "could take the king",
        ),
    ] {
        let error = run(args).unwrap_err();
        assert!(
            error.starts_with("error: ") && error.contains(wrong),
            "{error}"
        );
    }
}
