use super::*;
use std::{
    io::{Seek, SeekFrom, Write},
    ops::Range,
    time::{SystemTime, UNIX_EPOCH},
};

struct Plan {
    channels: u32,
    frames: u32,
    step_ms: u8,
    spans: Vec<Option<Range<usize>>>,
}
impl Plan {
    fn new(
        project: &Project,
        outputs: &[Output],
        duration: Duration,
        step_ms: u8,
    ) -> io::Result<Self> {
        if step_ms == 0 || duration.micros() == 0 || duration.micros() > u64::from(u32::MAX) {
            return Err(invalid("Expected a positive sequence duration and step"));
        }
        let frames = duration.micros().div_ceil(u64::from(step_ms) * 1000) as u32;
        let mut channels = 0;
        let mut spans = Vec::new();
        for &output in outputs {
            let (Protocol::E131 {
                fseq_channel: Some(first),
                channels: size,
                universes,
                ..
            }
            | Protocol::ArtNet {
                fseq_channel: Some(first),
                channels: size,
                universes,
                ..
            }) = controller(project, output)?
            else {
                spans.push(None);
                continue;
            };
            let start = first
                .checked_sub(1)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| invalid("Invalid FSEQ channel"))?;
            let len = size
                .checked_mul(*universes)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| invalid("Invalid controller capacity"))?;
            let end = start
                .checked_add(len)
                .ok_or_else(|| invalid("FSEQ channel overflow"))?;
            channels = channels.max(end);
            spans.push(Some(start..end));
        }
        if channels == 0 {
            return Err(invalid("No selected controller has an FSEQ start channel"));
        }
        let mut ranges = spans.iter().flatten().collect::<Vec<_>>();
        ranges.sort_unstable_by_key(|r| r.start);
        if ranges.windows(2).any(|pair| pair[0].end > pair[1].start) {
            return Err(invalid("FSEQ ranges overlap"));
        }
        let channels = u32::try_from(channels).map_err(|_| invalid("FSEQ channel overflow"))?;
        Ok(Self {
            channels,
            frames,
            step_ms,
            spans,
        })
    }
    // FSEQ v2 records the exact channel span. Only the *header* is
    // aligned to four bytes. The block count uses 12 bits.
    fn write(
        &self,
        mut writer: impl Write + Seek,
        mut render: impl FnMut(u32, &mut [u8]) -> io::Result<()>,
        mut progress: impl FnMut(u32, u32),
    ) -> io::Result<()> {
        let per_block = (1000 / u32::from(self.step_ms)).max(self.frames.div_ceil(4095));
        let blocks = self.frames.div_ceil(per_block);
        let fixed = 32 + 8 * blocks as usize;
        let producer = concat!("Donder ", env!("CARGO_PKG_VERSION"), "\0");
        let length = 4 + producer.len();
        let offset = (fixed + length).next_multiple_of(4);
        let mut header = vec![0; offset];
        header[..4].copy_from_slice(b"PSEQ");
        header[4..6].copy_from_slice(&(offset as u16).to_le_bytes());
        header[7] = 2;
        header[8..10].copy_from_slice(&(fixed as u16).to_le_bytes());
        header[10..14].copy_from_slice(&self.channels.to_le_bytes());
        header[14..18].copy_from_slice(&self.frames.to_le_bytes());
        header[18] = self.step_ms;
        header[20] = 1 | ((blocks >> 8) as u8) << 4;
        header[21] = blocks as u8;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_micros() as u64;
        header[24..32].copy_from_slice(&stamp.to_le_bytes());
        header[fixed..fixed + 2].copy_from_slice(&(length as u16).to_le_bytes());
        header[fixed + 2..fixed + 4].copy_from_slice(b"sp");
        header[fixed + 4..fixed + length].copy_from_slice(producer.as_bytes());
        let mut row = Vec::new();
        row.try_reserve_exact(self.channels as usize)
            .map_err(io::Error::other)?;
        row.resize(self.channels as usize, 0);
        let origin = writer.stream_position()?;
        writer.write_all(&header)?;
        let mut position = writer.stream_position()?;
        for (i, index) in header[32..fixed]
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .enumerate()
        {
            let first = i as u32 * per_block;
            let end = (first + per_block).min(self.frames);
            let mut encoder = zstd::stream::write::Encoder::new(&mut writer, 1)?;
            for frame in first..end {
                render(frame, &mut row)?;
                encoder.write_all(&row)?;
            }
            encoder.finish()?;
            let after = writer.stream_position()?;
            let size =
                u32::try_from(after - position).map_err(|_| invalid("FSEQ block too large"))?;
            index[..4].copy_from_slice(&first.to_le_bytes());
            index[4..].copy_from_slice(&size.to_le_bytes());
            position = after;
            progress(end, self.frames);
        }
        writer.seek(SeekFrom::Start(origin))?;
        writer.write_all(&header)?;
        writer.seek(SeekFrom::Start(position))?;
        writer.flush()
    }
    fn place(
        &self,
        row: &mut [u8],
        ports: impl Iterator<Item = impl ExactSizeIterator<Item = u8>>,
    ) -> io::Result<()> {
        let mut ports = ports;
        for span in &self.spans {
            let data = ports
                .next()
                .ok_or_else(|| invalid("Missing output in player"))?;
            let Some(range) = span else { continue };
            if range.len() != data.len() {
                return Err(invalid("Player output size differs from controller"));
            }
            for (slot, value) in row[range.clone()].iter_mut().zip(data) {
                *slot = value
            }
        }
        if ports.next().is_some() {
            return Err(invalid("Unexpected output in player"));
        }
        Ok(())
    }
}

/// Export the selected streams in their authored FSEQ channel ranges.
/// Render each step from an exact tick, including a final partial interval.
pub fn export_fseq<B: AsRef<[u8]>, S: AsMut<[u32]>>(
    writer: impl Write + Seek,
    project: &Project,
    outputs: &[Output],
    player: &mut Player<B, S>,
    duration: Duration,
    step_ms: u8,
    progress: impl FnMut(u32, u32),
) -> io::Result<u32> {
    let plan = Plan::new(project, outputs, duration, step_ms)?;
    plan.write(
        writer,
        |i, row| {
            let frame = player.render(Tick(i * u32::from(step_ms) * 1000));
            plan.place(row, frame.ports())
        },
        progress,
    )?;
    Ok(plan.frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn independently_decodable_blocks_and_partial_final_interval() {
        let plan = Plan {
            channels: 3,
            frames: 1025,
            step_ms: 250,
            spans: vec![],
        };
        let mut file = io::Cursor::new(Vec::new());
        let mut progress = vec![];
        plan.write(
            &mut file,
            |i, row| {
                row.copy_from_slice(&[i as u8, (i >> 8) as u8, 42]);
                Ok(())
            },
            |n, total| progress.push((n, total)),
        )
        .unwrap();
        assert_eq!(progress.last(), Some(&(1025, 1025)));
        let bytes = file.into_inner();
        assert_eq!(&bytes[..4], b"PSEQ");
        assert_eq!(&bytes[18..22], &[250, 0, 17, 1]);
        let mut position = u16::from_le_bytes(bytes[4..6].try_into().unwrap()) as usize;
        for i in 0..257 {
            let at = 32 + 8 * i;
            let first = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            assert_eq!(first, 4 * i as u32);
            let rows = zstd::decode_all(&bytes[position..position + len]).unwrap();
            let expected = (first..(first + 4).min(1025))
                .flat_map(|f| [f as u8, (f >> 8) as u8, 42])
                .collect::<Vec<_>>();
            assert_eq!(rows, expected);
            position += len;
        }
        assert_eq!(position, bytes.len());
    }
    #[test]
    fn dense_v2_retains_holes_and_orders_by_channel() {
        let mut project = Project::new(Id(0));
        for (id, start) in [(1, Some(7)), (2, None), (3, Some(2))] {
            project.objects.insert(
                Id(id),
                Arc::new(Declaration::Controller(Controller {
                    description: None,
                    protocol: Protocol::ArtNet {
                        ports: vec![],
                        bind_address: "0.0.0.0:0".into(),
                        destination: "127.0.0.1:6454".into(),
                        mode: ArtNetMode::Unicast,
                        start_universe: 0,
                        universes: 1,
                        channels: 3,
                        fseq_channel: start,
                    },
                })),
            );
        }
        let outputs = [1, 2, 3].map(|id| Output {
            controller: Id(id),
            port: 0,
        });
        let duration = Duration(20_001_000);
        let plan = Plan::new(&project, &outputs, duration, 10).unwrap();
        assert_eq!(plan.frames, 3);
        assert_eq!(plan.channels, 9);
        let mut row = [0; 9];
        plan.place(
            &mut row,
            [[4, 5, 6], [7, 8, 9], [1, 2, 3]]
                .into_iter()
                .map(IntoIterator::into_iter),
        )
        .unwrap();
        assert_eq!(row, [0, 1, 2, 3, 0, 0, 4, 5, 6]);
        assert!(
            plan.place(&mut row, std::iter::once([0; 4].into_iter()))
                .is_err()
        );
        assert!(Plan::new(&project, &outputs, duration, 0).is_err());
        assert!(Plan::new(&project, &[outputs[1]], duration, 10).is_err());
    }
}
