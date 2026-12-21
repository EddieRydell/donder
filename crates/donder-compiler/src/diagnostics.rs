use crate::CompileError;
use donder_machine::{CLASSIC_PIXELS_PER_PORT, CLASSIC_PORTS, DeviceLimit, Part, Parts};
use std::fmt;

fn capacity(
    f: &mut fmt::Formatter<'_>,
    image: u32,
    workspace: u32,
    available: u32,
    parts: Parts,
) -> fmt::Result {
    let required = u64::from(image) + u64::from(workspace);
    write!(
        f,
        "Show needs {required} bytes ({image} for the image and {workspace} for playback). The target allows {available} bytes."
    )?;
    for (part, bytes) in parts.largest() {
        let (name, action) = match part {
            Part::Header => ("Image header", "This is fixed overhead."),
            Part::Setup => (
                "Live input setup",
                "Remove unused input mappings or actions.",
            ),
            Part::Instructions => (
                "Playback instructions",
                "Simplify effects or reduce the number of clips.",
            ),
            Part::Geometry => (
                "Pixel coordinates",
                "Select fewer fixtures or simplify spatial effects.",
            ),
            Part::Resources => (
                "Effect data",
                "Reduce image dimensions or trim audio and mark data.",
            ),
            Part::Routing => (
                "Routing",
                "Reduce route splits or the number of patched pixels.",
            ),
            Part::Raster => (
                "Pixel colors",
                "Select fewer outputs or shorten their fixtures.",
            ),
            Part::Packed => (
                "Output bytes",
                "Reduce the channel counts of selected ports.",
            ),
            Part::Live => (
                "Live state",
                "Reduce voice limits or live mark collections.",
            ),
            Part::Tables => (
                "Layer and scan buffers",
                "Reduce simultaneous layers or shorten scans.",
            ),
            Part::Stack => (
                "Expression storage",
                "Shorten arrays or simplify nested expressions.",
            ),
        };
        write!(f, " {name} ({bytes} bytes). {action}")?;
    }
    Ok(())
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Capacity {
                image,
                workspace,
                available,
                parts,
                ..
            }
            | Self::Device(DeviceLimit::Memory {
                image,
                workspace,
                available,
                parts,
            }) => capacity(f, image, workspace, available, parts),
            Self::Device(DeviceLimit::Outputs { count }) => write!(
                f,
                "Selected {count} outputs. Select at most {CLASSIC_PORTS}."
            ),
            Self::Device(DeviceLimit::Port { index, bytes }) => write!(
                f,
                "Output {} has {bytes} bytes. Use whole RGB pixels and at most {CLASSIC_PIXELS_PER_PORT} pixels per output.",
                u64::from(index) + 1
            ),
            Self::Device(DeviceLimit::Rate { requested, maximum }) => write!(
                f,
                "Requested {requested} fps. Reduce the frame rate to {maximum} fps or shorten the longest output."
            ),
            Self::RowCapacity {
                row_bytes,
                available,
                ..
            } => write!(
                f,
                "One array needs {row_bytes} bytes. The target has {available} bytes available. Shorten the array or reduce its element size."
            ),
            Self::Coverage(term) => write!(f, "No implementation covers expression {term:?}."),
            Self::Machine(e) => write!(f, "Executable layout failed ({e:?})."),
            Self::SearchExhausted {
                examined,
                ref rejection,
                ..
            } => write!(
                f,
                "None of the {examined} schedules examined fit. {rejection}"
            ),
        }
    }
}

impl std::error::Error for CompileError {}

#[cfg(test)]
mod tests {
    use super::{CompileError, DeviceLimit, Part};
    use crate::{Compiler, Target, support::constant};
    use donder_machine::Executable;

    #[test]
    fn capacity_reports_the_actual_smallest_layout_and_three_largest_costs() {
        let (p, _) = constant(6_000);
        let mut compiler = Compiler::default();
        let desktop = compiler.compile(&p, &Target::DESKTOP).unwrap();
        let layout = Executable::open(desktop.bytes()).unwrap().layout();
        let rejection = compiler.compile(&p, &Target::ESP32).unwrap_err();
        let CompileError::Capacity {
            required,
            image,
            workspace,
            available,
            parts,
        } = rejection
        else {
            panic!("{rejection:?}");
        };
        assert_eq!(required, image + workspace);
        assert_eq!(required, layout.required());
        assert_eq!(parts, layout.parts());
        assert_eq!(
            parts.largest(),
            [
                (Part::Raster, 72_000),
                (Part::Header, 36),
                (Part::Instructions, 20)
            ]
        );
        assert_eq!(available, Target::ESP32.region);
        let limit = layout.check_classic().unwrap_err();
        assert_eq!(
            limit,
            DeviceLimit::Memory {
                image,
                workspace,
                available,
                parts
            }
        );
        let text = rejection.to_string();
        assert_eq!(CompileError::Device(limit).to_string(), text);
        assert!(text.contains(&format!("{required} bytes")));
        assert!(text.contains(&format!("{available} bytes")));
        assert!(text.contains("Pixel colors (72000 bytes)"));
        assert!(text.contains("Select fewer outputs"));
        assert!(text.contains("Image header (36 bytes)"));
        assert!(text.contains("Playback instructions (20 bytes)"));
        assert!(!text.contains("Expression storage"));
        assert_eq!(compiler.evidence().emissions, 0);
    }
}
