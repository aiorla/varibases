//! Reads all of a table's values, for the programs that make tables from others
//! and check them.

use crate::reader::{NONE, Part, Side};

/// The values of a part of a table in their order, each as `of` gives it.
pub fn unpack<T: Copy>(
    bytes: &[u8],
    side: &Side,
    part: usize,
    of: impl Fn(u16) -> T + Copy,
) -> Vec<T> {
    let part = &side.parts[part];
    let positions = part.last + 1;
    // The values that each symbol stands for, once it is needed.
    let mut stands: Vec<Vec<T>> = Vec::new();
    let mut values = Vec::with_capacity(positions);
    let mut at = 0;
    while values.len() < positions {
        let symbol = part.symbol(bytes, at);
        at += 1;
        if symbol >= stands.len() {
            stands.resize_with(symbol + 1, Vec::new);
        }
        let own = &mut stands[symbol];
        if own.is_empty() {
            let covers = part.covers(bytes, symbol) as usize + 1;
            expand(bytes, part, symbol, covers, of, own);
        }
        let left = positions - values.len();
        values.extend(&own[..own.len().min(left)]);
    }
    values
}

/// Adds the values that a symbol stands for, which covers so many. In a damaged
/// file they are as many too.
fn expand<T: Copy>(
    bytes: &[u8],
    part: &Part,
    symbol: usize,
    covers: usize,
    of: impl Fn(u16) -> T + Copy,
    values: &mut Vec<T>,
) {
    let (one, two, first) = part.rule(bytes, symbol);
    if two == NONE || covers == 1 {
        values.extend(std::iter::repeat_n(of(one as u16), covers));
        return;
    }
    let first = (first as usize + 1).min(covers - 1);
    expand(bytes, part, one as usize, first, of, values);
    expand(bytes, part, two as usize, covers - first, of, values);
}
