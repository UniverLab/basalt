//! Kani proofs of the overlap decision of `fixed`: the next window starts at the first
//! candidate whose tail fits the overlap, which [`first_fit`] finds. Compiled only under
//! `cfg(kani)`; `cargo kani` runs them.

use super::fixed::first_fit;

/// Proof: the search returns the first index that fits, or `count` when none does, and never
/// an index past `count`.
#[kani::proof]
#[kani::unwind(16)]
fn first_fit_finds_the_first_fitting_index() {
    let count: usize = kani::any();
    kani::assume(count <= 64);
    let first: usize = kani::any();
    kani::assume(first <= count + 1);
    let found = first_fit::<()>(count, |k| Ok(k >= first));
    assert!(found.is_ok());
    let index = found.unwrap_or(usize::MAX);
    assert_eq!(index, first.min(count));
    assert!(index <= count);
    kani::cover!(first < count, "a fitting candidate lies inside the range");
}
