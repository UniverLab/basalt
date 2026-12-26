//! The splitting decision, over lengths and flags only: no text, no heap, no I/O.
//!
//! A run of blocks is packed into passages. Each passage is a span of the run:
//! the repeated part (the overlap carried from the previous passage) and the new
//! part. The real splitter in `chunk` calls [`plan`]; the Kani proofs in
//! `plan/proofs.rs` check this same function.

/// Why the decision could not be taken. The splitter turns each into an internal error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    /// The sizes and the repeatable flags of the blocks differ in number.
    Mismatch,
    /// A block index lies outside the run.
    Outside,
    /// A size sum does not fit in `usize`.
    Overflow,
    /// The output slice has fewer slots than passages.
    Slots,
}

type Result<T> = std::result::Result<T, PlanError>;

/// The two numbers that bound every passage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Longest passage, in characters.
    pub max_chars: usize,
    /// Longest repeated part, in characters.
    pub overlap_chars: usize,
}

/// One passage as indices into the run: `repeat_start..new_start` is the repeated
/// part, `new_start..end` the new part.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Start of the repeated part, in the old text.
    pub repeat_start: usize,
    /// Start of the new part, in the new text.
    pub new_start: usize,
    /// End of the span, exclusive.
    pub end: usize,
}

/// Packs a run into passages and writes them to `out` in order. Returns how many were
/// written. `lens[i]` is the size of block `i` and `repeatable[i]` says whether it may
/// be repeated (paragraphs and headings, never code or tables). Every block must be no
/// longer than `limits.max_chars`. `out` needs one slot per block.
pub fn plan(
    lens: &[usize],
    repeatable: &[bool],
    limits: Limits,
    out: &mut [Span],
) -> Result<usize> {
    if lens.len() != repeatable.len() {
        return Err(PlanError::Mismatch);
    }
    let mut written = 0;
    // First block of the passage being built, its repeated part included.
    let mut start = 0;
    // First new block of that passage.
    let mut fresh_from = 0;
    // Size of the blocks `start..i`, joined.
    let mut size = 0_usize;
    for i in 0..lens.len() {
        let len = *lens.get(i).ok_or(PlanError::Outside)?;
        let joined = append(size, i > start, len).ok_or_else(overflow)?;
        if i > fresh_from && joined > limits.max_chars {
            let span = Span {
                repeat_start: start,
                new_start: fresh_from,
                end: i,
            };
            *out.get_mut(written).ok_or_else(too_few_slots)? = span;
            written += 1;
            (start, size) = carry(lens, repeatable, start, i, limits)?;
            fresh_from = i;
        } else {
            size = joined;
        }
    }
    if lens.len() > fresh_from {
        let span = Span {
            repeat_start: start,
            new_start: fresh_from,
            end: lens.len(),
        };
        *out.get_mut(written).ok_or_else(too_few_slots)? = span;
        written += 1;
    }
    Ok(written)
}

/// Where the next passage starts, and its size: the longest suffix of the flushed passage
/// `start..end` made of repeatable blocks within the overlap limit, joined with block `end`.
/// The suffix is dropped when it would push the passage that starts at block `end` over the limit.
fn carry(
    lens: &[usize],
    repeatable: &[bool],
    start: usize,
    end: usize,
    limits: Limits,
) -> Result<(usize, usize)> {
    // Characters of the repeated blocks taken so far.
    let mut used = 0_usize;
    // Size of the blocks `tail..=end`, joined with blank lines.
    let mut size = 0_usize;
    let mut tail = end;
    for back in 1..=end {
        let j = end - back;
        if j < start {
            break;
        }
        let (Some(&len), Some(&carries)) = (lens.get(j), repeatable.get(j)) else {
            return Err(PlanError::Outside);
        };
        let next = used.checked_add(len).ok_or_else(overflow)?;
        if !carries || next > limits.overlap_chars {
            break;
        }
        size = append(size, tail < end, len).ok_or_else(overflow)?;
        used = next;
        tail = j;
    }
    let alone = *lens.get(end).ok_or(PlanError::Outside)?;
    let whole = append(size, tail < end, alone).ok_or_else(overflow)?;
    if whole <= limits.max_chars {
        Ok((tail, whole))
    } else {
        Ok((end, alone))
    }
}

/// Size of `size` followed by a block of `len`, with a blank line between them when `follows`.
fn append(size: usize, follows: bool, len: usize) -> Option<usize> {
    if follows {
        size.checked_add(2)?.checked_add(len)
    } else {
        size.checked_add(len)
    }
}

fn overflow() -> PlanError {
    PlanError::Overflow
}

fn too_few_slots() -> PlanError {
    PlanError::Slots
}

#[cfg(kani)]
mod proofs;
