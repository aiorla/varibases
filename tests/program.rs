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
    assert_eq!(names(".wdl.vbt").len(), count);

    let checked = run(&["check", "antichess", at, "--positions", "500"]).unwrap();
    assert!(
        checked.starts_with(&format!("{} tables and ", 2 * count)),
        "{checked}"
    );
    let fen = "8/8/7k/8/4R3/1P6/8/8 w - - 0 1";
    let first = |lines: &str| lines.lines().take(4).collect::<Vec<_>>().join(", ");
    let lengths = first(&run(&["probe", "antichess", at, fen]).unwrap());
    assert_eq!(
        lengths,
        "win in 27, b3b4 win in 27, e4e3 win in 27, e4e1 draw"
    );

    // Without the lengths, outcomes are looked up but have nothing to be checked
    // against.
    for path in names(".dtw.vbt") {
        std::fs::remove_file(path).unwrap();
    }
    let outcomes = first(&run(&["probe", "antichess", at, fen]).unwrap());
    assert_eq!(outcomes, "win, b3b4 win, e4e3 win, e4e1 draw");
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
    assert!(checked.starts_with("2 tables and "), "{checked}");
    let told = run(&["probe", "atomic", at, "7k/8/5K2/8/8/8/8/6Q1 w - - 0 1"]).unwrap();
    assert!(
        told.starts_with("win in 1\ng1g7 win in 1\nf6e5 win in 2\n"),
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
