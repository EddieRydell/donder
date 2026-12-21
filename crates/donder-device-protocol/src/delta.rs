//! Word deltas carry two identities, an operation count, the ordered runs
//! and finally the inserted bytes. Check every extent before touching RAM.
use crate::Image;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Base,
    Encoding,
    Capacity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Kind {
    Keep,
    Drop,
    Insert,
}
const HEADER: usize = 20;

#[cfg(feature = "diff")]
pub fn build(base: Image, old: &[u8], target: Image, new: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    use alloc::vec::Vec;
    use similar::{Algorithm, DiffTag, capture_diff_slices};
    if old.len() != base.bytes as usize
        || new.len() != target.bytes as usize
        || !old.len().is_multiple_of(4)
        || !new.len().is_multiple_of(4)
    {
        return None;
    }
    let mut out = Vec::new();
    for v in [base.id, base.bytes, target.id, target.bytes, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut insert = Vec::new();
    let mut run = |kind: Kind, n: usize| {
        if n != 0 {
            out.extend_from_slice(&(((n as u32) << 2) | kind as u32).to_le_bytes());
        }
    };
    let new_words = new.as_chunks::<4>().0;
    for op in capture_diff_slices(Algorithm::Myers, old.as_chunks::<4>().0, new_words) {
        let (tag, source, destination) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            run(Kind::Keep, source.len());
        } else {
            run(Kind::Drop, source.len());
            run(Kind::Insert, destination.len());
            insert.extend_from_slice(new_words[destination].as_flattened());
        }
    }
    let count = (out.len() - HEADER) as u32 / 4;
    out[16..HEADER].copy_from_slice(&count.to_le_bytes());
    out.extend(insert);
    (out.len() * 2 < new.len()).then_some(out)
}

pub struct Patch<'a> {
    base: Image,
    target: Image,
    runs: &'a [[u8; 4]],
    insert: &'a [u8],
}

impl<'a> Patch<'a> {
    pub fn parse(current: Image, bytes: &'a [u8]) -> Result<Self, Error> {
        let (header, body) = bytes.split_at_checked(HEADER).ok_or(Error::Encoding)?;
        let word = |i: usize| u32::from_le_bytes(header.as_chunks::<4>().0[i]);
        let base = Image {
            id: word(0),
            bytes: word(1),
        };
        if base != current {
            return Err(Error::Base);
        }
        let target = Image {
            id: word(2),
            bytes: word(3),
        };
        let (ops, insert) = body
            .split_at_checked(word(4).checked_mul(4).ok_or(Error::Encoding)? as usize)
            .ok_or(Error::Encoding)?;
        let patch = Self {
            base,
            target,
            runs: ops.as_chunks::<4>().0,
            insert,
        };
        let (mut src, mut dst, mut data) = (0usize, 0usize, 0usize);
        for (kind, n) in patch.operations() {
            if n == 0 {
                return Err(Error::Encoding);
            }
            if kind != Kind::Insert {
                src = src.checked_add(n).ok_or(Error::Encoding)?;
            }
            if kind != Kind::Drop {
                dst = dst.checked_add(n).ok_or(Error::Encoding)?;
            }
            if kind == Kind::Insert {
                data = data.checked_add(n).ok_or(Error::Encoding)?;
            }
        }
        if (src, dst, data) != (base.bytes as usize, target.bytes as usize, insert.len()) {
            return Err(Error::Encoding);
        }
        Ok(patch)
    }
    fn operations(&self) -> impl DoubleEndedIterator<Item = (Kind, usize)> + '_ {
        self.runs.iter().map(|&word| {
            let word = u32::from_le_bytes(word);
            let kind = match word & 3 {
                0 => Kind::Keep,
                1 => Kind::Drop,
                2 => Kind::Insert,
                _ => return (Kind::Keep, 0),
            };
            (kind, (word & !3) as usize)
        })
    }
    pub fn target(&self) -> Image {
        self.target
    }

    /// Left shifts use increasing source order, right shifts decreasing
    /// order. A kept run never crosses another kept run. Only after all
    /// moves are complete can the inserted bytes overwrite old source.
    pub fn apply(&self, region: &mut [u8]) -> Result<(), Error> {
        let (mut src, mut dst) = (self.base.bytes as usize, self.target.bytes as usize);
        if src.max(dst) > region.len() {
            return Err(Error::Capacity);
        }
        let mut left = 0;
        let mut right = 0;
        for (kind, n) in self.operations() {
            if kind == Kind::Keep && right < left {
                region.copy_within(left..left + n, right);
            }
            if kind != Kind::Insert {
                left += n;
            }
            if kind != Kind::Drop {
                right += n;
            }
        }
        for (kind, n) in self.operations().rev() {
            if kind != Kind::Insert {
                src -= n;
            }
            if kind != Kind::Drop {
                dst -= n;
            }
            if kind == Kind::Keep && dst > src {
                region.copy_within(src..src + n, dst);
            }
        }
        let mut data = self.insert;
        for (kind, n) in self.operations() {
            if kind == Kind::Insert {
                region[dst..dst + n].copy_from_slice(&data[..n]);
                data = &data[n..];
            }
            if kind != Kind::Drop {
                dst += n;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "diff"))]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn move_both_directions_and_reject_incomplete_runs_before_writing() {
        let old: Vec<_> = (0u32..200).flat_map(u32::to_le_bytes).collect();
        let image = |id, data: &[u8]| Image {
            id,
            bytes: data.len() as u32,
        };
        for cut in 1..40 {
            let mut new = old.clone();
            new.splice(8..8, [45; 20]);
            new.drain(160..160 + cut * 4);
            new.splice(500..500, [28; 32]);
            let first = image(1, &old);
            let second = image(2, &new);
            let patch = build(first, &old, second, &new).unwrap();
            assert!(matches!(Patch::parse(second, &patch), Err(Error::Base)));
            for end in 0..patch.len() {
                assert!(Patch::parse(first, &patch[..end]).is_err());
            }
            let mut region = old.clone();
            let validated = Patch::parse(first, &patch).unwrap();
            assert_eq!(validated.apply(&mut region[..100]), Err(Error::Capacity));
            assert_eq!(region, old);
            region.resize(old.len().max(new.len()), 0);
            validated.apply(&mut region).unwrap();
            assert_eq!(&region[..new.len()], new);
        }
    }
}
