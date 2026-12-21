//! Import xLights shows and Vixen profiles into a typed project candidate.
//! The caller publishes and saves the candidate after successful validation.
#![forbid(unsafe_code)]

use std::fmt;
mod setup;
mod vixen;
mod xlights;
mod xml;

use donder_project_io::ProjectSession;
use std::path::Path;

/// Add one Vixen timed sequence to a previously imported setup.
pub fn vixen_sequence(
    session: &mut ProjectSession,
    folder: &Path,
    tim: &Path,
    name: &str,
    options: &Options,
) -> Result<Report, Error> {
    vixen::sequence::import(session, folder, tim, name, options)
}

/// Populate a new, empty project candidate with the profile in `folder`.
pub fn profile(
    session: &mut ProjectSession,
    folder: &Path,
    options: &Options,
) -> Result<Report, Error> {
    use donder_model::data::Declaration;
    if !session.project.layout()?.items.is_empty()
        || !session.project.settings()?.routes.is_empty()
        || session
            .project
            .objects
            .values()
            .any(|d| matches!(d.as_ref(), Declaration::Controller(_)))
    {
        return Err(Error(
            "Import requires empty layout, controllers and routes".into(),
        ));
    }
    let spacing = f64::from(options.pixel_spacing.unwrap_or(0.075));
    if !spacing.is_finite() || spacing <= 0. {
        return Err(Error("Pixel spacing must be positive and finite".into()));
    }
    let has_vixen = folder.join("SystemData/SystemConfig.xml").is_file();
    let has_xlights = folder.join("xlights_rgbeffects.xml").is_file();
    if has_vixen && has_xlights {
        return Err(Error(
            "Ambiguous folder with both Vixen and xLights profiles".into(),
        ));
    }
    if has_xlights {
        return xlights::import(session, folder, options, spacing);
    }
    if has_vixen {
        let setup = vixen::read(folder, options)?.setup;
        let scale =
            setup::inferred_scale(spacing, setup.fixtures.iter().map(|f| f.points.as_slice()));
        return setup.install(session, scale);
    }
    Err(Error("Unrecognized profile folder".into()))
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Typical pixel spacing in metres. Overrides an xLights ruler.
    pub pixel_spacing: Option<f32>,
    /// Required when a Vixen profile enables more than one preview.
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub fixtures: usize,
    pub pixels: usize,
    pub groups: usize,
    pub curves: usize,
    pub gradients: usize,
    pub controllers: usize,
    pub routes: usize,
    pub played: usize,
    pub dropped: usize,
    pub messages: Vec<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.played + self.dropped > 0 {
            writeln!(
                f,
                "{} effects played, {} dropped",
                self.played, self.dropped
            )?;
        } else {
            writeln!(
                f,
                "{} fixtures ({} pixels), {} groups, {} controllers, {} routes",
                self.fixtures, self.pixels, self.groups, self.controllers, self.routes
            )?;
            if self.curves + self.gradients > 0 {
                writeln!(f, "{} curves, {} gradients", self.curves, self.gradients)?;
            }
        }
        for m in &self.messages {
            writeln!(f, "{m}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Error(pub(crate) String);

fn identifier(source: &str) -> String {
    let mut out = String::new();
    for token in source
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
    {
        if !out.is_empty() {
            out.push('_');
        }
        out.push_str(&token.to_ascii_lowercase());
    }
    if out.is_empty() {
        return "item".into();
    }
    if out.as_bytes()[0].is_ascii_digit()
        || matches!(out.as_str(), "none" | "from" | "import" | "true" | "false")
    {
        out.insert_str(0, "item_");
    }
    out
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<donder_project_io::SaveError> for Error {
    fn from(e: donder_project_io::SaveError) -> Self {
        Self(e.to_string())
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}
impl From<donder_model::Problem> for Error {
    fn from(e: donder_model::Problem) -> Self {
        Self(e.message)
    }
}
