#!/bin/sh
# Downloads a game's tables into a folder and checks each by its SHA-256.
# Usage: sh download.sh GAME DIR KIND PIECES, such as
#   sh download.sh antichess tables wdl 4
# Run it again to go on after a stop, or to check the tables that are there.
# VARIBASES_TABLES is another address to download from.
set -eu
export LC_ALL=C

usage() {
  echo "usage: sh download.sh GAME DIR KIND PIECES

GAME is antichess or atomic. KIND is dtw, for the moves to a win, wdl, for who
wins, or dtz, for the half-moves to a capture or pawn's move, which needs wdl
beside it. The tables are those of all endings of up to so many PIECES, from 2
to 5." >&2
  exit 2
}

fail() {
  printf '%s\n' "$1" >&2
  exit 1
}

[ $# -eq 4 ] || usage
game=$1 dir=$2 kind=$3 pieces=$4
# A game's list has the SHA-256, the size and the name of each of its tables.
# This is the SHA-256 of the list itself.
case $game in
  antichess) digest=fe56adf4cfd5960e84662aa34c60495e15fdee46e1e46f7386212c648923b1ae ;;
  atomic) digest=5da1656408233d51e27076d7b9ad02c3b0504a279140c9c8373e0e55c1adee78 ;;
  *) usage ;;
esac
case $kind in dtw | wdl | dtz) ;; *) usage ;; esac
case $pieces in [2-5]) ;; *) usage ;; esac
from=${VARIBASES_TABLES:-https://tables.solvedchess.com/v1}
from=${from%/}
list=$from/$game-$(printf %.12s "$digest").txt

curl --parallel --version >/dev/null 2>&1 || fail "needs curl 7.66 or later"
if command -v sha256sum >/dev/null 2>&1; then
  sums() { xargs sha256sum; }
elif command -v shasum >/dev/null 2>&1; then
  sums() { xargs shasum -a 256; }
else
  fail "needs sha256sum or shasum"
fi

# The lines of the list $1 whose tables are whole in the folder $2
whole() {
  awk '{ print $3 }' "$1" | (cd "$2" && sums 2>/dev/null) |
    awk 'sums { sub(/^\*/, "", $2); sum[$2] = $1; next } sum[$3] == $1' sums=1 - sums= "$1"
}

# The lines of the list $1 that the list $2 doesn't have
without() {
  awk 'other { has[$3]; next } !($3 in has)' other=1 "$2" other= "$1"
}

mkdir -p "$dir"
cd "$dir"
work=$(mktemp -d .download.XXXXXX)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

curl -fsSL -o "$work/list" "$list" || fail "cannot download $list"
[ "$(echo "$work/list" | sums | cut -c 1-64)" = "$digest" ] || fail "$list has the wrong SHA-256"
awk -v kind="$kind" -v pieces="$pieces" '
  { split($3, part, ".") }
  part[3] == kind && length(part[1]) - 1 <= pieces
' "$work/list" > "$work/all"
for table in *."$game.$kind".vbt; do
  [ ! -e "$table" ] || echo "checking the tables that are there"
  break
done
whole "$work/all" . > "$work/got"
without "$work/all" "$work/got" > "$work/left"

free=$(df -Pk . | awk 'NR > 1 { for (i = 2; i <= NF; i++) if ($i ~ /^[0-9]+%$/) print $(i - 1) }')
awk -v free="$free" '
  { bytes += $2 }
  END {
    if (free == "" || bytes <= 1024 * free) exit
    printf "needs %.0f MB, and only %.0f are free\n", bytes / 1e6, 1024 * free / 1e6
    exit 1
  }
' "$work/left" >&2

failed=0
while [ -s "$work/left" ]; do
  # Some 200 MB at a time, so that a stop loses no more
  awk '{ bytes += $2 } NR == 1 || NR <= 200 && bytes <= 2e8' "$work/left" > "$work/next"
  mkdir "$work/new"
  awk -v from="$from" -v to="$work/new" '
    { printf "url = \"%s/%s\"\noutput = \"%s/%s\"\n", from, $3, to, $3 }
  ' "$work/next" | curl -fsSL --parallel --parallel-max 16 --config - 2> "$work/errors" || true
  whole "$work/next" "$work/new" > "$work/got"
  if [ -s "$work/got" ]; then
    failed=0
    without "$work/next" "$work/got" | while read -r _ _ name; do rm -f "$work/new/$name"; done
    mv -f "$work/new"/* .
    without "$work/left" "$work/got" > "$work/rest"
    mv "$work/rest" "$work/left"
    awk '
      left { files--; bytes -= $2; next }
      { files++; bytes += $2; all += $2 }
      END { printf "%d of %d files, %.0f of %.0f MB\n", files, FNR, bytes / 1e6, all / 1e6 }
    ' left=1 "$work/left" left= "$work/all"
  else
    failed=$((failed + 1))
    if [ $failed -eq 4 ]; then
      head -n 1 "$work/errors" >&2
      fail "cannot download $from/$(awk '{ print $3; exit }' "$work/left"). Run this again to go on."
    fi
    sleep $((5 * failed))
  fi
  rm -rf "$work/new"
done
awk 'END { printf "all %d tables are in place\n", NR }' "$work/all"
