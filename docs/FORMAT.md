# The table format

Version 1. A table is one file for one ending of one game. There are three kinds,
such as `KRPvK.antichess.dtw.vbt`, `KRPvK.antichess.wdl.vbt` and
`KRPvK.antichess.dtz.vbt`. [`src/reader.rs`](../src/reader.rs) reads them and
[`src/pack.rs`](../src/pack.rs) writes them.

## What a table tells

A table has the positions with either side to move. For that side it tells:

- **`dtw`**, the distance to a win: in how many moves it wins or loses with best
  play, or that the game is a draw. Moves are those of the side that wins. A
  game's end counts too, as a win or loss in 0 moves. Repetitions and the 50-move
  rule are left out.
- **`wdl`**, only win, draw or loss, by the 50-move rule. Its count begins at the
  position. A side wins if it can force a capture, a pawn's move or the game's end
  within 100 half-moves, and win from there in the same way. Where it could only
  win without the rule, that is a cursed win, and a blessed loss for the other
  side. In a game both are draws.
- **`dtz`**, the distance to zeroing: within how many half-moves the winner can force a
  capture, a pawn's move or the game's end, and win from there by `wdl`. Who wins is told
  by `wdl` alone. Of cursed wins and blessed losses `dtz` tells nothing, and of the others
  it only has some, as the rest [follow from the moves](#half-moves).

**Moves to look up.** `dtw` and `wdl` leave out what some moves settle, as they lead to
other tables or end the game: captures, also en passant, and in Atomic promotions
to a queen. A reader looks up where each of them leads. If a position has such
moves and no other legal ones, it is worth the best of them. Otherwise it is worth
that or what the table says, whichever is better for the side to move. Without any
legal move, the table alone tells how the game has ended. In `wdl` what such a
move leads to counts as it is, since the 50-move rule's count begins anew there.

Where a move to look up is as good as the others, these tables may say anything worse
than the truth. So both have to come from tables of the same kind. A capture can win as
fast as another move, by `dtw`, and still be the only one of the two that the 50-move
rule draws.

**Antichess** follows Lichess's rules, with its draw where only bishops and
stuck pawns are left that can never meet. A capture has to be made, so a table
never counts where there is one. A side without a move has won. There is no table
for one without pieces, which has none.

The loser makes a game's last move. So a win in n moves takes 2n half-moves and
a loss 2n + 1. The 50-move rule leaves every win in up to 50 moves, and every loss
in up to 49.

**Atomic** follows Lichess's rules too. A capture that blows up the other king
wins in 1 move. There is no table for the two kings alone, which draw. Lichess also
ends games that neither side can win. The tables don't know that rule, and up to
five pieces they come to the same draws. What the file holds for a position in
which the side to move could take the king means nothing, and no table knows of
castling.

The winner makes a game's last move. So a win in n moves takes 2n − 1 half-moves
and a loss 2n. The 50-move rule leaves every win and loss in up to 50 moves.

## Half-moves

`wdl` takes the 50-move rule's count to be zero. What it calls a cursed win or a blessed
loss is a draw at any count. Any other win or loss stands if the count and the `dtz` of
the position come to 100 at most, and is a draw if not.

A capture or a pawn's move takes one half-move. Any other move takes one more than the
`dtz` of the position that it leads to. So the `dtz` is

- *for a win*, the least that a move takes to a loss of the other side that isn't a
  blessed one. A side that makes such a move each time wins.
- *for a loss*, the most that a move takes.
- *at the end of the game*, 0.

**What a table leaves out.** Its reader finds these by the moves and what `wdl` says of
the positions that they lead to:

- a win in up to 1 half-move, and a loss in up to 2,
- and in Antichess, where captures have to be made, also a win in 2 half-moves and a loss
  in 3. A win is in 2 if none of its moves wins in 1, and one leads to a loss of the other
  side that isn't a blessed one, in which that side has only captures and pawn's moves.

Of all other wins of a side, a table has those with this side to move, or else the losses
with the other side to move. The [file](#the-file) tells which. A win that it doesn't have
follows from the losses that its moves lead to, and a loss from the wins. If one of the two
has nothing that isn't left out, the file has neither, and the other follows in the same way.

A value means nothing for what is left out, nor among a side's wins where it doesn't win,
or among its losses where it doesn't lose. So a reader takes up to three steps. It looks at
the moves as above, and then into the table, if that has the position's turn. If not, it
takes the half-moves of each position that a move leads to, by the first two steps.

## The ending

An ending is named by the pieces of its two sides, each in the order `K`, `Q`,
`R`, `B`, `N`, `P`, with a `v` between them. The first side is the one with more
pieces, or with as many the one with more kings, then more queens and so on. A
side has one piece at least, and both have six at most.

In a position whose first side is Black, the colors change places and the board
is turned over: a1 becomes a8.

## The file

Numbers are unsigned, with the lowest byte first.

1. A line of text that ends with a newline: `varibases 1 antichess KRPvK dtw`.
   It has the version of the format, the game, the ending and the kind.
2. In `dtz` alone a byte that tells which positions the table has. It is the sum of 1 for
   those that the first side is to move in and wins, 2 for those that it is to move in and
   loses, and 4 and 8 for the same with the second side. So 1 and 8 are both the first
   side's wins, 2 and 4 the second's, and of each two the byte has one at most.
3. For each side to move, the first side before the second, or in `dtz` for each of these
   four that it has, in the same order:
   - for each [group](#the-number-of-a-position) of pieces its letter, a capital
     one for the first side, and for all groups but the first the order of its
     squares, a byte each: 64 of them, or 48 for pawns, which stand on squares
     8 to 55. If the last group is [near](#the-number-of-a-position) to another,
     that one's letter comes before its own, and an order for each square that
     the other may stand on comes after, from the lowest;
   - for each [part](#a-part) of the positions 16 bytes: where it begins in the
     file (8), how many codes it has (4), how many symbols (2), the number `b`
     of its index (1) and a 0 (1).
4. The parts in the same order, each at the next multiple of 64 bytes, with
   zeros before it.
5. Zeros up to a multiple of 64 bytes, then the SHA-256 of all bytes before it.

Where both sides have the same pieces, only the positions with the first side to
move are there, and in `dtz` only its wins or only its losses.

## The number of a position

Squares count from a1 = 0, b1 = 1 to h8 = 63. The pieces of one side and kind are
a group. The file lists the groups in the order that they count in. If any has
pawns, the first does.

**A group.** Each square has a place, from 0, in the group's order of squares.
The first group has the natural one, in which a pawn's place is its square less
8. Pieces in the places p₀ < p₁ < p₂ … stand in the way number
C(p₀, 1) + C(p₁, 2) + C(p₂, 3) + …, where C(n, k) is in how many ways k of n can
be chosen. So a group of n pieces has C(64, n) ways, or C(48, n) for pawns.

**Near to another.** The last group may have an order of squares for each square
of another group, which has one piece. The one that counts is that for the square
of this piece once the board is turned as below.

**Symmetries.** With pawns, a position is worth the same with its files mirrored.
Without any, all eight symmetries of the board keep its worth. Of the ways that
they make of each other, only the least counts for the first group. Those that
count are numbered in order, from 0.

**The position.** Turn the board so that the first group stands in the way that
counts. With k as that way's number, w₂, w₃ … as the ways of the other groups and
W₂, W₃ … as how many ways these have, the position's number is
((k · W₂ + w₂) · W₃ + w₃) · W₄ + …. Where several symmetries take the first group
there, the least number counts.

Numbers that no position has, with two pieces on a square for example, are there
as well. What the file holds for them means nothing.

## A value

A value has 12 bits. In `dtw` and `wdl` 0 is a draw for the side to move, an odd
number a win, and any other a loss.

- In `dtw`, 2n + 1 is a win in n moves, and 2n + 2 a loss in n moves of the
  other side. So a win takes up to 2,047 moves.
- In `wdl`, 1 is a win and 2 a loss. A cursed win is 3, and a blessed loss 4.
- In `dtz`, 1 to 100 are the half-moves themselves.

## A part

Each 2²⁶ positions with one side to move are a part, the last one maybe fewer. A
part is packed by itself, and holds one after another:

| What | Bytes for each |
| --- | ---: |
| For each 2²⁰ positions, the code from which the index counts | 4 |
| For each 2ᵇ positions, an entry of the index | 4 |
| For each symbol, how many values it covers, less one | 2 |
| For each symbol, its rule | 5 |
| The codes | 1½ |

**Codes.** The values of a part, from its first position to its last, are written
as a row of symbols. A code is the number of one, in 12 bits. Two codes take
three bytes, the first of them the lower 12 bits. A last one by itself takes two.

**Symbols.** A symbol covers 1 to 4,096 values, and a part has up to 4,095 of
them, so also up to 4,095 different values. A rule holds from its lowest bit on
the number of a first symbol (12 bits), that of a second (12), how many values
the first covers, less one (12), and four zeros. The symbol stands for the
values of the first and then for those of the second. If the second number is
4095, it stands for one value instead, which is the first number, as often as it
covers.

**Index.** `b` is 0 to 20. An entry is about the position in the middle of its
2ᵇ, 2ᵇ⁻¹ after their first, or about the first itself if `b` is 0. If the part
ends before the middle, the entry is about its last position. The lower 20 bits
tell which code covers that position, counted from the code given for the 2²⁰
positions. The upper 12 tell how many of the code's values come before it. From
there a reader goes over codes, forth or back, to the one that covers the
position it looks for, and then from rule to rule down to the value.

## What a writer chooses

The order of the groups, but for pawns as the first, the orders of the squares,
whether the last group is near to another, the symbols and `b` are up to the
writer. So is every value that means nothing, and in `dtz` whether it has the wins of a
side with this side to move or the other. In `dtw` and `wdl`, where a reader finds what
a position is worth by a move to look up, the value may be anything that is no better.
All this changes a file's size and how fast it is to read, and not what it tells. The
tables of an ending don't depend on each other.
