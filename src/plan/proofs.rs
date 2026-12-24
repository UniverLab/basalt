//! Kani proofs of `plan`, for every run of one to four blocks within the bounds: block
//! sizes and limits up to 2^20 characters, every block at least one character and no
//! longer than the limit (a longer block is cut before the decision is taken).
//! `scripts/gates.sh proofs` runs them; `docs/contributing/gates.md` states the bounds.
//!
//! Loops run over the constant run length `N`, with the symbolic span bounds checked
//! inside them, so the unwinding stays small.

use super::{plan, Limits, Span};

const BOUND: usize = 1 << 20;

/// A planned run of `N` symbolic blocks and the spans the decision wrote for it.
struct Run<const N: usize> {
    lens: [usize; N],
    flags: [bool; N],
    limits: Limits,
    spans: [Span; N],
    count: usize,
}

/// Takes the decision for a symbolic run of `N` blocks. Proof (d) is part of every run:
/// the decision must succeed, since the lists match and there is one slot per block.
fn planned_run<const N: usize>() -> Run<N> {
    let max_chars: usize = kani::any();
    let overlap_chars: usize = kani::any();
    kani::assume(max_chars >= 1 && max_chars <= BOUND && overlap_chars <= BOUND);
    let lens: [usize; N] = kani::any();
    let flags: [bool; N] = kani::any();
    for len in lens {
        kani::assume(len >= 1 && len <= max_chars);
    }
    let limits = Limits {
        max_chars,
        overlap_chars,
    };
    let mut spans = [Span::default(); N];
    let result = plan(&lens, &flags, limits, &mut spans);
    assert!(result.is_ok());
    let count = result.unwrap_or(0);
    assert!(count <= N);
    Run {
        lens,
        flags,
        limits,
        spans,
        count,
    }
}

/// Characters of the blocks `from..to` of `lens`, with no separators.
fn chars_in<const N: usize>(lens: &[usize; N], from: usize, to: usize) -> usize {
    let mut total = 0;
    for (i, len) in lens.iter().enumerate() {
        if from <= i && i < to {
            total += len;
        }
    }
    total
}

/// Size of the blocks `from..to` of `lens` joined with blank lines (two characters
/// between neighbours).
fn joined_in<const N: usize>(lens: &[usize; N], from: usize, to: usize) -> usize {
    chars_in(lens, from, to) + 2 * to.saturating_sub(from).saturating_sub(1)
}

/// (a) No passage is longer than the limit, unless it is empty.
fn passages_fit_the_limit<const N: usize>() {
    let run = planned_run::<N>();
    for (k, span) in run.spans.iter().enumerate() {
        if k < run.count {
            let size = joined_in(&run.lens, span.repeat_start, span.end);
            assert!(span.end == span.repeat_start || size <= run.limits.max_chars);
        }
    }
    kani::cover!(run.count == N, "every block is a passage of its own");
}

/// (b) The new parts, laid end to end, are exactly 0..N in order; each repeated part is the
/// stretch just before its new part and is made of repeatable blocks.
fn new_text_appears_once_in_order<const N: usize>() {
    let run = planned_run::<N>();
    let mut next_new = 0;
    let mut overlap = false;
    for (k, span) in run.spans.iter().enumerate() {
        if k < run.count {
            assert!(span.new_start == next_new);
            assert!(span.repeat_start <= span.new_start && span.new_start < span.end);
            assert!(span.end <= N);
            for (i, flag) in run.flags.iter().enumerate() {
                if span.repeat_start <= i && i < span.new_start {
                    assert!(*flag);
                }
            }
            overlap |= span.repeat_start < span.new_start;
            next_new = span.end;
        }
    }
    assert!(next_new == N);
    kani::cover!(
        if N >= 3 { overlap } else { run.count == N },
        "a passage repeats the end of the previous one (possible from three blocks on)"
    );
}

/// (c) The repeated part is never longer than the configured overlap.
fn overlap_is_bounded<const N: usize>() {
    let run = planned_run::<N>();
    let mut overlap = false;
    for (k, span) in run.spans.iter().enumerate() {
        if k < run.count {
            let repeated = chars_in(&run.lens, span.repeat_start, span.new_start);
            assert!(repeated <= run.limits.overlap_chars);
            overlap |= span.repeat_start < span.new_start;
        }
    }
    kani::cover!(
        if N >= 3 { overlap } else { run.count == N },
        "an overlap is carried (possible from three blocks on)"
    );
}

/// (d) Joining sizes never overflows: `planned_run` asserts the decision succeeds.
fn joining_sizes_never_overflow<const N: usize>() {
    let run = planned_run::<N>();
    kani::cover!(
        run.count >= 1,
        "the decision is taken for a run of this size"
    );
}

macro_rules! proof {
    ($name:ident, $check:ident, $n:literal) => {
        #[kani::proof]
        // Literal: the attribute takes an integer literal, not a constant. Loops run at most N+1 <= 5 times.
        #[kani::unwind(6)]
        fn $name() {
            $check::<$n>();
        }
    };
}

proof!(passages_fit_the_limit_1, passages_fit_the_limit, 1);
proof!(passages_fit_the_limit_2, passages_fit_the_limit, 2);
proof!(passages_fit_the_limit_3, passages_fit_the_limit, 3);
proof!(passages_fit_the_limit_4, passages_fit_the_limit, 4);
proof!(new_text_once_in_order_1, new_text_appears_once_in_order, 1);
proof!(new_text_once_in_order_2, new_text_appears_once_in_order, 2);
proof!(new_text_once_in_order_3, new_text_appears_once_in_order, 3);
proof!(new_text_once_in_order_4, new_text_appears_once_in_order, 4);
proof!(overlap_is_bounded_1, overlap_is_bounded, 1);
proof!(overlap_is_bounded_2, overlap_is_bounded, 2);
proof!(overlap_is_bounded_3, overlap_is_bounded, 3);
proof!(overlap_is_bounded_4, overlap_is_bounded, 4);
proof!(
    joining_sizes_never_overflow_1,
    joining_sizes_never_overflow,
    1
);
proof!(
    joining_sizes_never_overflow_2,
    joining_sizes_never_overflow,
    2
);
proof!(
    joining_sizes_never_overflow_3,
    joining_sizes_never_overflow,
    3
);
proof!(
    joining_sizes_never_overflow_4,
    joining_sizes_never_overflow,
    4
);
