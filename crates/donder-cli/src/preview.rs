use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{PlaybackRange, PreviewAppearance, PreviewExport};
use std::time::Duration;

#[derive(Debug, clap::Args)]
pub(super) struct Preview {
    /// Sequence name (omit for the active sequence when attached).
    pub sequence: Option<String>,
    #[arg(short, long)]
    pub output: Utf8PathBuf,
    /// Absolute time of a PNG frame.
    #[arg(long, value_parser=donder_frontend::data::parse_duration, conflicts_with_all=["from","to","fps"])]
    at: Option<Duration>,
    /// Start of a video segment, in seconds.
    #[arg(long, value_parser=donder_frontend::data::parse_duration, requires="to")]
    from: Option<Duration>,
    /// Exclusive end of a video segment.
    #[arg(long, value_parser=donder_frontend::data::parse_duration, requires="from")]
    to: Option<Duration>,
    #[arg(long, value_parser=clap::value_parser!(u32).range(1..=120))]
    fps: Option<u32>,
    /// Look in 3D from this many degrees round to the right of straight on.
    #[arg(long, allow_negative_numbers = true)]
    yaw: Option<f32>,
    /// Look in 3D from this many degrees above straight on, from -85 to 85.
    #[arg(long, allow_negative_numbers = true)]
    pitch: Option<f32>,
    /// Where to evaluate frames (`cpu` or `gpu`).
    #[arg(long, value_enum, default_value_t = super::ComputeArg::Cpu)]
    compute: super::ComputeArg,
}

impl Preview {
    pub(super) fn attached_export(&self) -> Result<Option<PreviewExport>, String> {
        if self.yaw.is_some() || self.pitch.is_some() {
            return Err("--yaw and --pitch apply to on-disk previews; an attached preview looks as Donder's Preview setting does.".into());
        }
        if self
            .output
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            && self.at.is_none()
            && self.from.is_none()
            && self.fps.is_none()
        {
            return Ok(None);
        }
        self.export().map(Some)
    }

    fn export(&self) -> Result<PreviewExport, String> {
        let ext = self.output.extension().map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("png") if self.from.is_none() && self.fps.is_none() => Ok(PreviewExport::Frame {
                at_seconds: self
                    .at
                    .ok_or("Give a PNG frame time with --at.")?
                    .as_secs_f64(),
            }),
            Some("mp4") if self.at.is_none() => Ok(PreviewExport::Video {
                frames_per_second: self.fps.unwrap_or(30),
                range: self.from.zip(self.to).map(|(start, end)| PlaybackRange {
                    start_seconds: start.as_secs_f64(),
                    end_seconds: end.as_secs_f64(),
                }),
            }),
            _ => Err("Use .png with --at or .mp4 with optional --from, --to and --fps.".into()),
        }
    }

    pub(super) fn render(self, root: &Utf8Path) -> Result<(), String> {
        let export = self.export()?;
        let name = self
            .sequence
            .as_deref()
            .ok_or("Give the sequence name for an on-disk preview.")?;
        let view = if self.yaw.is_none() && self.pitch.is_none() {
            donder_preview::PreviewView::Flat
        } else {
            let angled = donder_preview::PreviewOrbit::ANGLED;
            donder_preview::PreviewView::Orbit(donder_preview::PreviewOrbit::facing(
                self.yaw.unwrap_or(angled.yaw_degrees),
                self.pitch.unwrap_or(angled.pitch_degrees),
            )?)
        };
        let (session, ids) = super::load_sequences(root, std::iter::once(name))?;
        let appearance = PreviewAppearance {
            background_rgb: [0; 3],
            unlit_rgb: [0; 3],
            window_width: 960,
            window_height: 640,
            window_min_width: 360,
            window_min_height: 240,
            canvas_fill_ratio: 0.82,
            minimum_radius_pixels: 2.0,
        };
        donder_preview::save_preview(&self.output, |writer| {
            donder_preview::PreviewExporter::default().export(
                &session,
                ids[0],
                (appearance, view),
                export,
                self.compute.into(),
                writer,
                |_| {},
            )
        })
    }
}
