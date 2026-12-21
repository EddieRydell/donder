//! The header, directory and alignment padding are counted exactly once.
//! Each entry reuses the same workspace, so table and stack sizes are peaks.
use crate::{HEADER, Layout, WORD};
use core::cmp::Reverse;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Header,
    Setup,
    Instructions,
    Geometry,
    Resources,
    Routing,
    Raster,
    Packed,
    Live,
    Tables,
    Stack,
}

/// Disjoint byte extents of an encoded image and its playback workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
    pub header: u32,
    pub setup: u32,
    pub instructions: u32,
    pub geometry: u32,
    pub resources: u32,
    pub routing: u32,
    pub raster: u32,
    pub packed: u32,
    pub live: u32,
    pub tables: u32,
    pub stack: u32,
}

impl Layout {
    /// Derived from the same checked offsets that split an admitted image
    /// and workspace. No sizing pass or allocation is needed on the device.
    pub fn parts(self) -> Parts {
        let header = (HEADER * WORD) as u32;
        let raster = self.pixels * 3 * WORD as u32;
        let packed = self.packed.div_ceil(WORD as u32) * WORD as u32;
        let live = self.state * WORD as u32;
        let tables = self.tables * WORD as u32;
        Parts {
            header,
            setup: self.entry_start,
            instructions: self.data_start - header - self.entry_start,
            geometry: self.resources_start - self.data_start,
            resources: self.patch_start - self.resources_start,
            routing: self.image - self.patch_start,
            raster,
            packed,
            live,
            tables,
            stack: self.workspace - raster - packed - live - tables,
        }
    }
}

impl Parts {
    /// Ties follow the physical section order.
    pub fn largest(self) -> [(Part, u32); 3] {
        let mut sizes = [
            (Part::Header, self.header),
            (Part::Setup, self.setup),
            (Part::Instructions, self.instructions),
            (Part::Geometry, self.geometry),
            (Part::Resources, self.resources),
            (Part::Routing, self.routing),
            (Part::Raster, self.raster),
            (Part::Packed, self.packed),
            (Part::Live, self.live),
            (Part::Tables, self.tables),
            (Part::Stack, self.stack),
        ];
        sizes.sort_unstable_by_key(|&(part, bytes)| (Reverse(bytes), part));
        let [a, b, c, ..] = sizes;
        [a, b, c]
    }
}

#[cfg(test)]
mod tests {
    use super::{Part, Parts};
    use crate::{
        Channels, Encoder, Executable, Instruction as I, Kernel, LayoutBuilder, Mix, Origin, Pack,
        Patch, Query, Read, Scan, Setup, Source, Span, Width,
    };
    use donder_values::{Kind, Number, Primitive, Scalar, Tick};

    #[test]
    fn disjoint_parts_include_padded_output_and_shared_tables_after_reopening() {
        let layer = Scan {
            offset: 0,
            width: 3,
            span: Span::Pixels { lo: 0, hi: 0 },
        };
        let query = Query {
            operation: Read::GradientAt,
            source: Source::Data {
                offset: 0,
                words: 10,
            },
            origin: Origin::Timed(Tick(0), Tick(1)),
        };
        let code = [
            I::Setup(Setup::Control { slot: 0, id: 1 }),
            I::ClearLayer(layer),
            I::FinishLayer,
            I::Strip(Width::One),
            I::Load(Scalar::Int(0)),
            I::Fetch(layer),
            I::Column(Kind::Float, 0),
            I::Inspect(query),
            I::Apply(Kernel::new(Primitive::Lighten, &[Kind::Color; 2]).unwrap()),
            I::Store,
        ];
        let patch = Patch {
            output: 0,
            offset: 0,
            count: 2,
            channels: Channels::Rgb([0, 1, 2]),
            dither: None,
            corrected: false,
        };
        let mut builder = LayoutBuilder::new(2, 100.try_into().unwrap());
        for inst in code {
            builder.push(inst).unwrap();
        }
        builder.port(6).unwrap();
        builder.patch(patch).unwrap();
        let layout = builder.finish().unwrap();
        let mut encoder = Encoder::new(layout);
        for inst in code {
            encoder.push(inst);
        }
        encoder
            .column(
                Kind::Float,
                [Scalar::Float(Number::ZERO), Scalar::Float(Number::new(1.))].into_iter(),
            )
            .unwrap();
        Pack::encoding(&mut encoder)
            .gradient(
                Mix::LinearRgb,
                2,
                [(0., [0.; 3]), (1., [1.; 3])].into_iter(),
            )
            .unwrap();
        encoder.port(6);
        encoder
            .patch(patch, None, [(0, 0), (1, 1)].into_iter())
            .unwrap();
        let image = encoder.finish().unwrap();
        let opened = Executable::open(image.bytes()).unwrap();
        let parts = layout.parts();
        assert_eq!(parts, opened.layout().parts());
        assert_eq!(
            parts,
            Parts {
                header: 36,
                setup: 16,
                instructions: 88,
                geometry: 8,
                resources: 40,
                routing: 48,
                raster: 24,
                packed: 8,
                live: 28,
                tables: 24,
                stack: 36,
            }
        );
        assert_eq!(
            layout.image_bytes(),
            parts.header
                + parts.setup
                + parts.instructions
                + parts.geometry
                + parts.resources
                + parts.routing
        );
        assert_eq!(
            layout.workspace_bytes(),
            parts.raster + parts.packed + parts.live + parts.tables + parts.stack
        );
        assert_eq!(
            parts.largest(),
            [
                (Part::Instructions, 88),
                (Part::Routing, 48),
                (Part::Resources, 40)
            ]
        );
        let tied = Parts {
            instructions: 0,
            routing: 0,
            ..parts
        };
        assert_eq!(
            tied.largest(),
            [(Part::Resources, 40), (Part::Header, 36), (Part::Stack, 36)]
        );
    }
}
