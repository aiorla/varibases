# varibases

varibases makes, checks and reads endgame tablebases for chess variants: Antichess
and Atomic, by Lichess's rules. There are three kinds, for different uses:

- `dtw`, distance to a win, tells in how many moves the side to move wins or
  loses with best play. It gives the shortest win, for proofs and analysis.
- `wdl` only tells win, draw or loss, by the 50-move rule. That is all that most
  of an engine's search needs, in less than a third of the space.
- `dtz`, distance to zeroing, tells in how many half-moves the winner can force a
  capture or a pawn's move, after which the 50-move rule counts from zero again. With
  it and `wdl` a player never loses a win to this rule.

[Tables](#download) · [Program](https://github.com/aiorla/varibases/releases/latest) ·
[Table format](docs/FORMAT.md) · [Issues](https://github.com/aiorla/varibases/issues)

## Compared with other tables

**Antichess**, all 714 endings of up to four pieces:

| Tables | What they tell | Size | Lookup |
| --- | --- | ---: | ---: |
| varibases `dtw` | Moves to the win | 269 MB | 0.24 µs |
| [antichess-tb] | Moves to the win | 727 MB, or 5.7 GB unpacked | 0.19 µs unpacked |
| varibases `wdl` | Win, draw or loss | 78 MB | 0.20 µs |
| [Syzygy WDL][syzygy] | Win, draw or loss | 92 MB | 0.34 µs |

**Atomic**, all 145 endings of up to five pieces:

| Tables | What they tell | Size | Lookup |
| --- | --- | ---: | ---: |
| varibases `dtw` | Moves to the win | 3.68 GB | 0.33 µs |
| [chesstb-atomic DTM][chesstb-atomic] | Moves to the win | 0.93 GB | 150 µs |
| varibases `wdl` | Win, draw or loss | 284 MB | 0.23 µs |
| [chesstb-atomic WDL][chesstb-atomic] | Win, draw or loss | 158 MB | 2.3 µs |
| [Syzygy WDL][syzygy-atomic] | Win, draw or loss | 466 MB | 0.44 µs |

The lookups are those of a chess engine. [varifish] wrote down every position that
it looked up in some 600 searches of 50,000 nodes in each game, and each reader
then answered them in that order, on a Ryzen 7 7700 with the files in memory.
[varifish] read Syzygy's tables, [provari] those of antichess-tb, and
chesstb-atomic its own.

The tables of chesstb-atomic are made for size. They hold one side to move, so the
other takes a lookup for each of its moves. An outcome goes through a block of
64 KiB, and a length unpacks one of 1 MiB, of which the reader keeps the last
64 MiB. With all the blocks unpacked that these searches needed, up to 2.9 GB, a
length took 3.4 µs.

`wdl` respects the 50-move rule and marks the wins that it turns into draws, as
Syzygy's tables do. `dtw` leaves the rule out, so some of its wins in more than
50 moves are draws in a game.

`dtz` tells the exact number of half-moves, where Syzygy's DTZ may be one off. Up to
five pieces it takes 761 MB for Antichess and 646 MB for Atomic, and Syzygy's 1,166 and
915 MB. For a random position of five pieces that is won or lost, a reader with
[varifish]'s moves found the number in 1.3 and 2.6 µs, and [varifish] itself in 1.2 and
7.6 µs with Syzygy's.

## Download

[`download.sh`](download.sh) downloads a game's tables of one kind, for all
endings of up to so many pieces, and checks them. This gets Antichess's `wdl`
tables of up to four:

```sh
sh download.sh antichess tables wdl 4
```

| Endings | `dtw` | `wdl` | `dtz` |
| --- | ---: | ---: | ---: |
| Antichess, up to 4 pieces | 269 MB | 78 MB | 11 MB |
| Antichess, up to 5 pieces | 28.6 GB | 6.9 GB | 761 MB |
| Atomic, up to 4 pieces | 14 MB | 1 MB | 2 MB |
| Atomic, up to 5 pieces | 3.7 GB | 284 MB | 646 MB |

If it stops, run it again to go on. It needs `curl` 7.66 or later, and on Windows
a shell such as Git Bash. For single endings or a download manager, take the
[lists of files](https://solvedchess.com/varibases#download) on solvedchess.com.

`dtz` needs the `wdl` tables beside it, as only these tell who wins.

[varifish] reads `dtw` and `wdl` from the folders in its option `SyzygyPath`, and
[provari] reads `dtw` from those given to `--tablebases`. They don't read `dtz` yet.

## Usage

The program is available for Windows x86-64, Linux x86-64 and ARM64 (glibc
2.34+), and macOS on Apple silicon, in the
[latest release](https://github.com/aiorla/varibases/releases/latest). With
[Rust](https://rustup.rs), `cargo build --release` puts it in `target/release`.

This makes the Antichess tables of up to four pieces and looks a position up in them.
On a Ryzen 7 7700, `dtw` and `wdl` take 11 minutes and 6 GB of memory, and `dtz` less
than three minutes more.

```sh
./varibases make antichess tables 4
./varibases probe antichess tables "8/8/7k/8/4R3/1P6/8/8 w - - 0 1"
```

`probe` prints how the position ends and what each move leads to, the best
first: here `win in 27, dtz 1`, `b3b4 win in 27, dtz 1`, `e4e3 win in 27, dtz 3` and
`e4e1 draw`, then the rest. With 98 for the count of half-moves in the FEN, only the
pawn's move wins, and it calls `e4e3` a draw by the 50-move rule.

| Command | What it does |
| --- | --- |
| `make GAME DIR ENDING...` | Makes the tables of the endings, and of all that they lead to, but those that `DIR` holds already |
| `check GAME DIR [ENDING...]` | Checks that each file is whole, and 20,000 positions of it with each side to move: `dtw` against the rules, `wdl` against `dtw`, or against the moves where the 50-move rule matters, and `dtz` against the moves |
| `probe GAME DIR FEN` | Looks up a position and its moves, in `wdl` tables where a `dtw` one is missing, and in `dtz` where they are there |

A game is `antichess` or `atomic`. An ending is a name such as `KRPvK`. `4` stands
for all endings of up to four pieces, and `4vK` for up to four pieces against a
king. One folder can hold the tables of both games. The files are the same
bytes on every machine and with any number of `--threads`. Where an ending has its
`dtw` and `wdl` files, `make` only adds the `dtz` one. To check `wdl` files, `DIR` needs
the `dtw` files, and to check `dtz` files the `wdl` ones. To make more endings later it
needs both. With `--positions 0`, `check` only sees whether the files are whole.

A side has up to five pieces and an ending up to six. Making the tables of
more pieces takes far more memory, disk and time. Up to five pieces, `dtw` and `wdl`
take the same machine 58 minutes and 31 GB of memory for Atomic, and about eleven
hours for Antichess. Some of Antichess's endings could take over 64 GB with 16
threads. With ten they took 37 GB. To add `dtz` took 21 minutes for Atomic, and three
and a quarter hours for Antichess with ten threads.

## In an engine

[`src/reader.rs`](src/reader.rs) reads all kinds. It is one file that needs
only Rust's standard library and knows no game's rules, so an engine can copy it.
The engine maps the files and plays captures out itself, and in Atomic promotions
to a queen, as [the format](docs/FORMAT.md#what-a-table-tells) explains. For `dtz` it
looks at [all moves](docs/FORMAT.md#half-moves) of a position. The reader also tells
which bytes to read ahead from the disk. An engine that asks the system for these
waits less for files that aren't in memory yet.

## Acknowledgements

- Niklas Fiekas wrote [shakmaty], whose rules the tables are checked by.
- The packing follows the method of Ronald de Man's [Syzygy tables][syzygy-tb].

## License

varibases is licensed under the [GNU GPL v3 or later](LICENSE), with two
exceptions:

- The reader, [`src/reader.rs`](src/reader.rs), is under the MIT license, so that
  any engine can use it.
- The tables to download are in the public domain ([CC0 1.0]).

Tables that you make are yours.

[CC0 1.0]: https://creativecommons.org/publicdomain/zero/1.0/
[antichess-tb]: https://tablebase.lichess.ovh/tables/antichess/antichess-tb/
[chesstb-atomic]: https://github.com/Torom/chesstb-atomic
[syzygy]: https://tablebase.lichess.ovh/tables/antichess/
[syzygy-atomic]: https://tablebase.lichess.ovh/tables/atomic/
[syzygy-tb]: https://github.com/syzygy1/tb
[shakmaty]: https://github.com/niklasf/shakmaty
[provari]: https://github.com/aiorla/provari
[varifish]: https://github.com/aiorla/varifish
