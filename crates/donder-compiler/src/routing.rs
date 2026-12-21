use donder_ir::{Encoding, Route, Show};
use donder_machine::{Channels, Encoder, Error, LayoutBuilder, Patch};
use donder_values::Color;

fn narrow(v: usize) -> Result<u32, Error> {
    u32::try_from(v).map_err(|_| Error::Extent)
}

fn descriptor(show: &Show, r: &Route) -> Result<Patch, Error> {
    let channels = match &r.encoding {
        Encoding::Rgb(p) => Channels::Rgb(*p),
        Encoding::Rgbw(p) => Channels::Rgbw(*p),
        Encoding::Channels(colors) => {
            let mut c = [Color::BLACK; 4];
            c[..colors.len()].copy_from_slice(colors);
            Channels::Custom(c, colors.len() as u8)
        }
    };
    Ok(Patch {
        channels,
        output: narrow(r.output)?,
        offset: narrow(r.offset)?,
        count: narrow(r.pixels.len())?,
        dither: r.dither.then_some(show.rate),
        corrected: r.gamma.get() != Some(1.) || r.brightness.get() != Some(1.),
    })
}

pub(super) fn measure(show: &Show, layout: &mut LayoutBuilder) -> Result<(), Error> {
    for &port in &show.outputs {
        layout.port(narrow(port)?)?;
    }
    for r in &show.routes {
        layout.patch(descriptor(show, r)?)?;
    }
    Ok(())
}

pub(super) fn encode(
    show: &Show,
    projection: &crate::projection::Projection,
    encoder: &mut Encoder,
) -> Result<(), Error> {
    for &port in &show.outputs {
        encoder.port(narrow(port)?);
    }
    for r in &show.routes {
        let p = descriptor(show, r)?;
        let table = p.corrected.then(|| {
            let gamma = r.gamma.get().expect("admitted gamma");
            let scale = r.brightness.get().expect("admitted brightness");
            core::array::from_fn(|i| {
                ((i as f32 / 255.).powf(gamma) * scale * 255. * 256.).round() as u16
            })
        });
        encoder.patch(
            p,
            table.as_ref(),
            r.pixels.iter().map(|&i| {
                (
                    projection.address(i).expect("retained patch pixel"),
                    i as u32,
                )
            }),
        )?;
    }
    Ok(())
}
