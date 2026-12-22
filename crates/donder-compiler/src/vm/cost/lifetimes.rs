//! Symbolic use intervals. The size judgment needs no mapping from names
//! to addresses. Only the emitting interpretation requests that mapping.
use super::LowerError;
use crate::vm::cost::Measure;
use crate::vm::fold::Algebra;
use donder_language::vm::{Bank, Scratch, Slot, SlotKind};

#[derive(Clone, Copy)]
struct Span {
    start: u16,
    end: u16,
    index: u16,
    width: u16,
}
#[derive(Default)]
pub(crate) struct Lifetimes {
    files: [Vec<Span>; 4],
}
fn file(b: Bank, s: Slot) -> (usize, usize) {
    let (f, i) = match s.kind() {
        SlotKind::Scalar(i) => (0, i),
        SlotKind::Row(i) => (2, i),
        SlotKind::Input(_) => unreachable!("immutable inputs have no lifetime"),
    };
    (f + usize::from(b == Bank::Bool), usize::from(i))
}
impl Lifetimes {
    pub(crate) fn of(mut blocks: [&mut Measure; 3], counts: [Scratch; 2], result: Slot) -> Self {
        let mut files = [
            counts[0].words,
            counts[0].flags,
            counts[1].words,
            counts[1].flags,
        ]
        .map(|n| {
            (0..n)
                .map(|index| Span {
                    index,
                    start: u16::MAX,
                    end: 0,
                    width: 1,
                })
                .collect::<Vec<_>>()
        });
        let mut loops = vec![];
        let mut base = 0;
        let mut ends = [0; 3];
        for (block, end) in blocks.iter_mut().zip(&mut ends) {
            for (pos, bank, s) in std::mem::take(&mut block.uses) {
                let (f, i) = file(bank, s);
                let span = &mut files[f][i];
                let at = (base + pos) as u16;
                span.start = span.start.min(at);
                span.end = span.end.max(at);
                span.width = span.width.max(bank.width());
            }
            loops.extend(
                std::mem::take(&mut block.loops)
                    .into_iter()
                    .map(|(a, b)| ((base + a) as u16, (base + b) as u16)),
            );
            base += block.words();
            *end = base as u16;
        }
        let (f, i) = file(Bank::Color, result);
        let [query, target, end] = ends;
        files[f][i].start = files[f][i].start.min(end);
        files[f][i].end = end;
        files[f][i].width = 3;
        for spans in &mut files {
            // Aliased channel reads extend the lifetime of the whole color.
            for i in 0..spans.len() {
                if spans[i].width == 3 {
                    for j in i + 1..=i + 2 {
                        spans[i].start = spans[i].start.min(spans[j].start);
                        spans[i].end = spans[i].end.max(spans[j].end);
                        spans[j].width = 0;
                    }
                }
            }
            spans.retain(|s| s.width != 0 && (s.start != u16::MAX || s.end == u16::MAX));
            for span in spans.iter_mut() {
                for &(start, last) in &loops {
                    if span.start <= start && span.end > start {
                        span.end = span.end.max(last)
                    }
                }
                if (span.start < query && span.end >= query)
                    || (span.start < target && span.end >= target)
                {
                    span.end = end;
                }
            }
            spans.sort_unstable_by_key(|s| (s.start, s.end, s.index));
        }
        Self { files }
    }
    /// Width-one values have an exact peak given by interval overlap. For mixed
    /// widths the leftmost contiguous run may leave holes. Track expiry by
    /// position, recording the name-to-address relation only for a winner.
    pub(crate) fn extent(&self) -> Result<[Scratch; 2], LowerError> {
        self.sweep(None)
    }
    pub(crate) fn assign(
        &self,
        mut place: impl FnMut(usize, usize, u16),
    ) -> Result<[Scratch; 2], LowerError> {
        self.sweep(Some(&mut place))
    }
    fn sweep(
        &self,
        mut assign: Option<&mut dyn FnMut(usize, usize, u16)>,
    ) -> Result<[Scratch; 2], LowerError> {
        let mut sizes = [Scratch::default(); 2];
        for (f, spans) in self.files.iter().enumerate() {
            let mut expiry = [0u32; Slot::SCALARS as usize];
            let mut extent = 0;
            let (limit, overflow) = if f < 2 {
                (usize::from(Slot::SCALARS), LowerError::ScalarSlots)
            } else {
                (usize::from(Slot::ROWS), LowerError::RowSlots)
            };
            if assign.is_none() && spans.iter().all(|s| s.width == 1) {
                // For unit widths, peak overlap is the exact capacity.
                let mut active = 0;
                for s in spans {
                    let mut n = 0;
                    for j in 0..active {
                        if expiry[j] > u32::from(s.start) {
                            expiry[n] = expiry[j];
                            n += 1;
                        }
                    }
                    if n >= limit {
                        return Err(overflow);
                    }
                    expiry[n] = u32::from(s.end) + 1;
                    active = n + 1;
                    extent = extent.max(active);
                }
            } else {
                for s in spans {
                    let mut at = 0;
                    let width = usize::from(s.width);
                    loop {
                        if at + width > limit {
                            return Err(overflow);
                        }
                        if let Some(blocked) = expiry[at..at + width]
                            .iter()
                            .rposition(|&t| t > u32::from(s.start))
                        {
                            at += blocked + 1;
                        } else {
                            break;
                        }
                    }
                    extent = extent.max(at + width);
                    expiry[at..at + width].fill(u32::from(s.end) + 1);
                    if let Some(place) = &mut assign {
                        for j in 0..width {
                            place(f, usize::from(s.index) + j, (at + j) as u16)
                        }
                    }
                }
            }
            *sizes[f / 2].get_mut(if f % 2 == 0 { Bank::Float } else { Bank::Bool }) =
                extent as u16;
        }
        Ok(sizes)
    }
}

pub(crate) fn address(b: Bank, s: Slot) -> Option<(usize, usize)> {
    (!matches!(s.kind(), SlotKind::Input(_))).then(|| file(b, s))
}
