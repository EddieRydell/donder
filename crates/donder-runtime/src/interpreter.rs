use donder_machine::{Instruction, Instructions, Raster, Span, Stack, Workspace};
use donder_values::{Kind, Number, Scalar, Tick};

#[derive(Clone, Copy)]
struct Inputs<'a> {
    time: Tick,
    state: &'a [u32],
    tables: &'a [u32],
}

// Keep entry points visible to the firmware linker's IRAM selector after LTO.
#[cfg_attr(target_arch = "xtensa", inline(never))]
fn evaluate(mut code: Instructions<'_>, w: &mut Workspace<'_>, time: Tick, pixel: usize) {
    let mut current = pixel;
    loop {
        let inst = code.next().expect("admitted table region");
        if matches!(
            inst,
            Instruction::Seed | Instruction::Yield | Instruction::EndClip
        ) {
            break;
        }
        step(
            inst,
            &mut code,
            &mut w.stack,
            &mut w.raster,
            Inputs {
                state: w.state,
                tables: w.tables,
                time,
            },
            &mut current,
        );
    }
}

fn active(time: Tick, start: Tick, duration: Tick) -> bool {
    time >= start && time.0 - start.0 < duration.0
}

fn layer(
    code: &mut Instructions<'_>,
    scan: donder_machine::Scan,
    w: &mut Workspace<'_>,
    time: Tick,
) {
    let pixels = w.raster.pixels();
    scan.clear_layer(w.tables, pixels);
    while let Some(Instruction::BeginClip(start, duration, mask)) = code.next() {
        if active(time, start, duration) {
            for pixel in code.members(mask).expect("admitted membership") {
                evaluate(code.clone(), w, time, pixel);
                let Scalar::Color(color) = w.stack.pop(Kind::Color) else {
                    unreachable!("clip color")
                };
                scan.previous(w.tables, pixel, &mut w.stack);
                let Scalar::Color(previous) = w.stack.pop(Kind::Color) else {
                    unreachable!("layer color")
                };
                w.stack.push(Scalar::Color(previous.lighten(color)));
                scan.save(w.tables, pixel, &mut w.stack);
            }
        }
        // BeginClip carries the admitted span through its matching EndClip.
        code.transfer();
    }
}

#[cfg_attr(target_arch = "xtensa", inline(never))]
pub(super) fn execute(mut code: Instructions<'_>, w: &mut Workspace<'_>, time: Tick) {
    loop {
        if matches!(code.clone().next(), Some(Instruction::Function(_))) {
            code.find(|i| matches!(i, Instruction::Return(_)))
                .expect("admitted procedure");
            continue;
        }
        if let Some(Instruction::ClearLayer(scan)) = code.clone().next() {
            code.next();
            layer(&mut code, scan, w, time);
            continue;
        }
        let Some(Instruction::Stage(scan)) = code.clone().next() else {
            break;
        };

        code.next();
        let seed = code.clone();
        code.find(|i| *i == Instruction::Seed)
            .expect("admitted seed");
        let body = code.clone();
        code.find(|i| *i == Instruction::Yield)
            .expect("admitted step");
        let mut cursor = 0;
        let pixels = w.raster.pixels();
        let mut fill = |pixel, lo, hi| {
            evaluate(seed.clone(), w, time, pixel);
            scan.save(w.tables, cursor, &mut w.stack);
            cursor += 1;
            for i in lo..hi {
                w.stack.push(Scalar::Int(i));
                scan.previous(w.tables, cursor - 1, &mut w.stack);
                evaluate(body.clone(), w, time, pixel);
                scan.save(w.tables, cursor, &mut w.stack);
                cursor += 1;
            }
        };
        match scan.span {
            Span::Fixed { lo, hi } => fill(0, lo, hi),
            Span::Pixels { lo, hi } => {
                for pixel in 0..pixels {
                    fill(pixel, lo, hi)
                }
            }
            Span::Fixtures { column, groups } => {
                let mut first = 0;
                for _ in 0..groups {
                    let pixel = code.physical(column, first);
                    let (_, len, _) = code.fixture(column, pixel);
                    fill(pixel, 0, len as i32);
                    first += len;
                }
            }
        }
    }
    let stack = &mut w.stack;
    let output = &mut w.raster;
    let inputs = Inputs {
        time,
        state: w.state,
        tables: w.tables,
    };
    if let Some(Instruction::Strip(width)) = code.clone().next() {
        code.next();
        let lanes = width.lanes() as usize;
        for start in (0..output.pixels()).step_by(lanes) {
            let active = lanes.min(output.pixels() - start);
            let mut tile = stack.lanes(width, active, code.position(), start);
            while let Some(pc) = tile.first_pc() {
                let mut cursor = code.resume(pc).expect("admitted lane cursor");
                let inst = cursor.next().expect("valid instruction");
                tile.dispatch(pc, |lane, stack| {
                    let mut next = cursor.clone();
                    step(inst, &mut next, stack, output, inputs, lane);
                    if inst == Instruction::Store {
                        u32::MAX
                    } else {
                        next.position()
                    }
                });
            }
        }
    } else {
        while let Some(inst) = code.next() {
            step(inst, &mut code, stack, output, inputs, &mut 0);
            if matches!(inst, Instruction::Paint(_)) {
                break;
            }
        }
    }
}

#[cfg_attr(target_arch = "xtensa", inline(never))]
fn step(
    inst: Instruction,
    code: &mut Instructions<'_>,
    stack: &mut Stack<'_>,
    output: &mut Raster<'_>,
    inputs: Inputs,
    current: &mut usize,
) {
    let Inputs {
        time,
        state,
        tables,
    } = inputs;
    let pixel = *current;
    match inst {
        Instruction::Stage(_)
        | Instruction::Seed
        | Instruction::Yield
        | Instruction::ClearLayer(_)
        | Instruction::BeginClip(..)
        | Instruction::EndClip
        | Instruction::FinishLayer => {
            unreachable!("stage boundary")
        }
        Instruction::Function(_) | Instruction::Return(_) => unreachable!("function boundary"),
        Instruction::Call(kind, pc) => {
            let mut callee = code.resume(pc).expect("admitted static target");
            callee.next();
            let mut locals = stack.activation(kind);
            let value = loop {
                let op = callee.next().expect("admitted function body");
                if let Instruction::Return(result) = op {
                    break locals.pop(result);
                }
                step(op, &mut callee, &mut locals, output, inputs, current);
            };
            stack.push(value);
        }
        Instruction::Fetch(scan) => {
            let Scalar::Int(index) = stack.pop(Kind::Int) else {
                unreachable!()
            };
            scan.fetch(code, tables, pixel, index, stack);
        }
        Instruction::Pixel => stack.push(Scalar::Int(pixel as i32)),
        Instruction::FixturePixel(column) => {
            let Scalar::Int(i) = stack.pop(Kind::Int) else {
                unreachable!()
            };
            stack.push(Scalar::Int(
                code.locate(column, pixel, i).map_or(-1, |p| p as i32),
            ));
        }
        Instruction::Gather(column) => {
            let Scalar::Int(i) = stack.pop(Kind::Int) else {
                unreachable!()
            };
            // Invalid ordinals denote an absent pixel, never a memory read.
            let value = if (i as usize) < output.pixels() {
                code.column(Kind::Int, column, i as usize)
                    .expect("admitted column")
            } else {
                Scalar::Int(-1)
            };
            stack.push(value);
        }
        Instruction::Absolute | Instruction::Seek(_) => {
            let Scalar::Int(index) = stack.pop(Kind::Int) else {
                unreachable!()
            };
            let next = if let Instruction::Seek(column) = inst {
                code.locate(column, pixel, index)
            } else {
                let p = index as usize;
                (p < output.pixels()).then_some(p)
            };
            stack.push(Scalar::Int(pixel as i32));
            stack.push(Scalar::Bool(next.is_some()));
            if let Some(p) = next {
                *current = p;
            }
        }
        Instruction::Restore(width) => *current = stack.restore(width),
        Instruction::Strip(_) => unreachable!("entry only"),
        Instruction::Column(kind, index) => {
            stack.push(code.column(kind, index, pixel).expect("admitted geometry"))
        }
        Instruction::Index => stack.push(Scalar::Int(pixel as i32)),
        Instruction::Count => stack.push(Scalar::Int(output.pixels() as i32)),
        Instruction::Fraction => stack.push(Scalar::Float(Number::new(
            pixel as f32 / output.pixels().saturating_sub(1).max(1) as f32,
        ))),
        Instruction::Store => {
            let Scalar::Color(c) = stack.pop(Kind::Color) else {
                unreachable!("color slot")
            };
            output.store(pixel, c);
        }
        Instruction::Inspect(q) => crate::sample::inspect(q, code.data(q), time, state, stack),
        Instruction::Setup(_) => unreachable!("setup precedes code"),
        Instruction::Sense(slot, field) => {
            crate::live::read(state, slot, field, time, Tick(0), stack)
        }
        Instruction::Load(value) => stack.push(value),
        Instruction::Frame(start, rate) => stack.push(Scalar::Int(
            Tick(time.0.wrapping_sub(start.0)).wrapping_frame(rate) as i32,
        )),
        Instruction::Time(start) => stack.push(Scalar::Float(Number::new(
            Tick(time.0.wrapping_sub(start.0)).seconds(),
        ))),
        Instruction::Active(start, d) => stack.push(Scalar::Bool(active(time, start, d))),
        Instruction::Progress(start, d) => stack.push(Scalar::Float(Number::new(
            time.0.wrapping_sub(start.0) as f32 / d.0 as f32,
        ))),
        Instruction::Apply(k) | Instruction::Repeat(k) => {
            let mut args = [Scalar::Bool(false); 3];
            let args = &mut args[..k.inputs().len()];
            if matches!(inst, Instruction::Repeat(_)) {
                args.fill(stack.pop(k.inputs()[0]));
            } else {
                for (value, &kind) in args.iter_mut().zip(k.inputs()).rev() {
                    *value = stack.pop(kind);
                }
            }
            stack.push(k.primitive().apply(args).expect("checked overload"));
        }
        Instruction::Local(k, offset) => stack.push(stack.local(k, offset)),
        Instruction::Branch => {
            if stack.pop(Kind::Bool) == Scalar::Bool(false) {
                code.transfer();
            }
        }
        Instruction::Otherwise => code.transfer(),
        Instruction::Join => {}
        Instruction::Pick {
            total,
            offset,
            width,
        } => stack.project(total, offset, width),
        Instruction::Tabulate(row) => stack.tabulate(row),
        Instruction::Append(row) => {
            if stack.append(row) {
                code.transfer();
            }
        }
        Instruction::CopyRow(row, slot) => stack.copy_row(row, slot),
        Instruction::Element(row, slot) => stack.element(row, slot),
        Instruction::Fold(n) | Instruction::Next(n) => {
            let advance = matches!(inst, Instruction::Next(_));
            if stack.recurrence(n, advance) == advance {
                code.transfer();
            }
        }
        Instruction::Paint(width) => {
            let Scalar::Color(color) = stack.pop(Kind::Color) else {
                unreachable!("color slot")
            };
            output.paint(width, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Player;
    use donder_machine::{Encoder, Instruction as I, LayoutBuilder, Scan, Span, Width};
    use donder_values::{Color, Kind, Number, Scalar, Tick};

    #[test]
    fn timed_layer_skips_inactive_clips_and_accumulates_per_pixel_over_black() {
        let layer = Scan {
            offset: 0,
            width: 3,
            span: Span::Pixels { lo: 0, hi: 0 },
        };
        let copy = Scan { offset: 6, ..layer };
        let red = Color([Number::new(0.5), Number::MISSING, Number::new(-1.)]);
        let green = Color([Number::new(0.25), Number::new(1.), Number::MISSING]);
        let instructions = [
            I::ClearLayer(layer),
            I::BeginClip(Tick(10), Tick(10), None),
            I::Column(Kind::Bool, 0),
            I::Branch,
            I::Load(Scalar::Int(0)),
            I::Load(Scalar::Int(2)),
            I::Load(Scalar::Color(red)),
            I::Fold(3),
            I::Local(Kind::Color, 2),
            I::Next(3),
            I::Otherwise,
            I::Load(Scalar::Color(Color::BLACK)),
            I::Join,
            I::EndClip,
            I::BeginClip(Tick(15), Tick(10), None),
            I::Load(Scalar::Color(green)),
            I::EndClip,
            I::FinishLayer,
            I::Stage(copy),
            I::Load(Scalar::Int(0)),
            I::Fetch(layer),
            I::Seed,
            I::Local(Kind::Color, 1),
            I::Yield,
            I::Strip(Width::Sixteen),
            I::Load(Scalar::Int(0)),
            I::Fetch(copy),
            I::Store,
        ];
        let mut b = LayoutBuilder::new(2, 100.try_into().unwrap());
        for op in instructions {
            b.push(op).unwrap();
        }
        assert_eq!(b.table_words(), 0);
        let mut encoder = Encoder::new(b.finish().unwrap());
        for op in instructions {
            encoder.push(op);
        }
        encoder
            .column(Kind::Bool, [true, false].into_iter().map(Scalar::Bool))
            .unwrap();
        let mut player = Player::new(encoder.finish().unwrap()).unwrap();
        let rgb = |r, g| Color([r, g, 0.].map(Number::new));
        let black = [Color::BLACK; 2];
        for (time, expected) in [
            (9, black),
            (10, [rgb(0.5, 0.), Color::BLACK]),
            (15, [rgb(0.5, 1.), rgb(0.25, 1.)]),
            (20, [rgb(0.25, 1.); 2]),
            (25, black),
            (16, [rgb(0.5, 1.), rgb(0.25, 1.)]),
            (0, black),
        ] {
            assert!(
                player.render(Tick(time)).output.iter().eq(expected),
                "tick {time}"
            );
        }
    }
}
