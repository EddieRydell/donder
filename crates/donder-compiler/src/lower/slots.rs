//! Slot allocation. Emission gives every value its own virtual slots; liveness
//! over the structured code then packs them into few slots of each storage
//! bank and kind. A color's three floats stay together. A value read inside a
//! reduction but defined before it stays live through every iteration. Values
//! of the query and target blocks read after their block persist across
//! strips and are never shared.
use donder_runtime_types::bytecode::{Bank, Banks, Instruction, Slot, SlotKind};

/// Slot numbers are dense within each bank. Keep liveness and the
/// final assignment in one entry, indexed by the original slot number.
#[derive(Clone, Copy)]
struct Interval {
    start: usize,
    end: usize,
    width: u16,
    channel: u16,
    assigned: u16,
}

impl Interval {
    const UNUSED: Self = Self {
        start: usize::MAX,
        end: 0,
        width: 1,
        channel: 0,
        assigned: 0,
    };
}

struct File {
    floats: Vec<Interval>,
    ints: Vec<Interval>,
    bools: Vec<Interval>,
    resources: Vec<Interval>,
}

impl File {
    fn new(count: Banks) -> Self {
        let slots = |n: u16| vec![Interval::UNUSED; usize::from(n)];
        Self {
            floats: slots(count.floats),
            ints: slots(count.ints),
            bools: slots(count.bools),
            resources: slots(count.resources),
        }
    }

    fn bank(&mut self, bank: Bank) -> &mut [Interval] {
        match bank {
            Bank::Float | Bank::Color => &mut self.floats,
            Bank::Int => &mut self.ints,
            Bank::Bool => &mut self.bools,
            Bank::Resource => &mut self.resources,
        }
    }
}

fn key(slot: Slot) -> Option<(usize, usize)> {
    match slot.kind() {
        SlotKind::Scalar(index) => Some((0, usize::from(index))),
        SlotKind::Row(index) => Some((1, usize::from(index))),
        SlotKind::Input(_) => None,
    }
}

/// Map virtual slots onto physical ones. Positions are word offsets;
/// `blocks` end the query and the target blocks. Returns the scalar and row
/// counts.
pub(super) fn allocate(
    code: &mut [Instruction],
    result: &mut Slot,
    blocks: [usize; 2],
    counts: [Banks; 2],
) -> (Banks, Banks) {
    let mut files = counts.map(File::new);
    // Discover contiguous colors before touching individual channels.
    let mut colors = |bank: Bank, slot: Slot| {
        if bank == Bank::Color
            && let Some((file, base)) = key(slot)
        {
            for channel in 0..3 {
                let entry = &mut files[file].floats[base + channel];
                entry.channel = channel as u16;
                entry.width = 3;
            }
        }
    };
    for instruction in code.iter_mut() {
        instruction.visit_slots(&mut |bank, slot, _| colors(bank, *slot));
    }
    colors(Bank::Color, *result);
    let mut touch = |bank, slot: Slot, at: usize| {
        if let Some((file, index)) = key(slot) {
            let entries = files[file].bank(bank);
            let base = index - usize::from(entries[index].channel);
            let interval = &mut entries[base];
            interval.start = interval.start.min(at);
            interval.end = interval.end.max(at);
        }
    };
    // Reductions, as their position and last nested position.
    let mut loops = Vec::new();
    let mut end = 0;
    for instruction in code.iter_mut() {
        let at = end;
        end += instruction.width();
        // The word before the nested code.
        let header = end - 1;
        match *instruction {
            Instruction::Reduce {
                bank,
                acc,
                index,
                start,
                end,
                filter,
                value,
                loop_len,
                contribute_len,
                ..
            } => {
                // Bounds are read by every iteration and the index written
                // there; the filter after the loop part; the value and the
                // accumulator at the end of each iteration.
                let filter_at = header + usize::from(loop_len);
                let last = filter_at + usize::from(contribute_len);
                loops.push((at, last));
                touch(Bank::Int, start, last);
                touch(Bank::Int, end, last);
                touch(Bank::Int, index, at);
                if !filter.is_none() {
                    touch(Bank::Bool, filter, filter_at);
                }
                touch(bank, value, last);
                touch(bank, acc, last);
            }
            Instruction::Stencil {
                acc,
                index,
                start,
                end,
                weight,
                scale,
                pixel,
                weight_len,
                tap_len,
                ..
            } => {
                // The weight block runs once per strip of the neighborhood and
                // the weight is read after it; the offset block runs once per
                // offset, and the rest is read with every offset's term.
                let source_end = header + usize::from(weight_len);
                let last = source_end + usize::from(tap_len);
                loops.push((at, last));
                touch(Bank::Int, start, last);
                touch(Bank::Int, end, last);
                touch(Bank::Int, index, at);
                touch(Bank::Float, weight, source_end);
                touch(Bank::Float, scale, last);
                touch(Bank::Float, pixel, last);
                touch(Bank::Color, acc, last);
            }
            Instruction::Scan {
                dst,
                decay,
                contribution,
                body_len,
                ..
            } => {
                // The contribution block runs once per strip of the frame; the scan
                // reads the decay and the contribution after each and writes its
                // destination last.
                let last = header + usize::from(body_len);
                loops.push((at, last));
                touch(Bank::Float, decay, last);
                touch(Bank::Color, contribution, last);
                touch(Bank::Color, dst, last);
            }
            Instruction::Search {
                bank,
                acc,
                index,
                start,
                end,
                indices,
                xs,
                ys,
                value,
                x,
                y,
                dx,
                dy,
                producer_len,
                payload_len,
            } => {
                let split = header + usize::from(producer_len);
                let last = split + usize::from(payload_len);
                loops.push((at, last));
                for slot in [start, end] {
                    touch(Bank::Int, slot, last);
                }
                touch(Bank::Int, indices, at);
                touch(Bank::Int, index, split);
                for slot in [x, y, dx, dy, xs, ys] {
                    touch(Bank::Float, slot, last);
                }
                touch(bank, value, last);
                touch(bank, acc, last);
            }
            Instruction::Tabulate {
                bank,
                dst,
                index,
                start,
                end,
                value,
                len,
                ..
            } => {
                // The block runs once per index; the bounds and the value are
                // read after each, and the table written last.
                let last = header + usize::from(len);
                loops.push((at, last));
                touch(Bank::Int, start, last);
                touch(Bank::Int, end, last);
                touch(Bank::Int, index, at);
                touch(bank, value, last);
                touch(bank, dst, last);
            }
            Instruction::Guard { condition, len, .. } => {
                touch(Bank::Bool, condition, header + usize::from(len));
            }
            Instruction::Switch { index, len, .. } => {
                // A row index picks each arm's pixels after the arms before
                // it ran, so it lives through them.
                touch(Bank::Int, index, at);
                touch(Bank::Int, index, header + usize::from(len));
            }
            _ => instruction.visit_slots(&mut |bank, slot, _| touch(bank, *slot, at)),
        }
    }
    touch(Bank::Color, *result, end);
    let mut sizes = [Banks::default(); 2];
    // Reuse scratch across all banks and both kinds of storage.
    let mut order = Vec::new();
    let mut busy = Vec::<(usize, u16, u16)>::new();
    let mut taken = Vec::new();
    for (file, size) in files.iter_mut().zip(&mut sizes) {
        for bank in [Bank::Float, Bank::Int, Bank::Bool, Bank::Resource] {
            let entries = file.bank(bank);
            order.clear();
            busy.clear();
            taken.clear();
            for (index, interval) in entries.iter_mut().enumerate() {
                if interval.start == usize::MAX {
                    continue;
                }
                for &(start, last) in &loops {
                    if interval.start <= start && interval.end > start {
                        interval.end = interval.end.max(last);
                    }
                }
                // A query value read after its block, or a target value read in the
                // body, persists: its block does not run again before every read.
                if let Some(&block_end) =
                    blocks.iter().find(|&&block_end| interval.start < block_end)
                    && interval.end >= block_end
                {
                    interval.end = end;
                }

                order.push((interval.start, interval.end, index));
            }
            // Lowest free run first. Inputs stay busy through the write.
            order.sort_unstable();
            for &(start, last, index) in &order {
                busy.retain(|&(until, slot, width)| {
                    let expired = until < start;
                    if expired {
                        for slot in slot..slot + width {
                            taken[usize::from(slot)] = false;
                        }
                    }
                    !expired
                });
                let width = entries[index].width;
                let first = (0..)
                    .find(|&slot: &u16| {
                        (slot..slot + width)
                            .all(|slot| !taken.get(usize::from(slot)).copied().unwrap_or(false))
                    })
                    .unwrap_or_else(|| unreachable!("slots are unbounded"));
                let needed = usize::from(first + width);
                if taken.len() < needed {
                    taken.resize(needed, false);
                }
                for slot in first..first + width {
                    taken[usize::from(slot)] = true;
                }
                busy.push((last, first, width));
                entries[index].assigned = first;
            }
            *size.get_mut(bank) = taken.len() as u16;
        }
    }
    let mut rename = |bank, slot: &mut Slot| {
        if let Some((file, index)) = key(*slot) {
            let entries = files[file].bank(bank);
            let channel = entries[index].channel;
            let assigned = entries[index - usize::from(channel)].assigned + channel;
            *slot = if file == 0 {
                Slot::scalar(assigned)
            } else {
                Slot::row(assigned)
            };
        }
    };
    for instruction in code.iter_mut() {
        instruction.visit_slots(&mut |bank, slot, _| rename(bank, slot));
    }
    rename(Bank::Color, result);
    let [scalars, rows] = sizes;
    (scalars, rows)
}
