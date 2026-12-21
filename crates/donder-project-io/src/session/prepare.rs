//! Resolve only resources requested by this application of the checked model.
use super::{Code, Diagnostics, Id, ProjectSession, Severity, diagnostic, local, valid_path};
use crate::assets::{self, Cache, Error};
use donder_audio_analysis::{FEATURE_RATE, WAVE_RATE};
use donder_model::{Assets, Built, Project, Selection, data as d, prepared};
use donder_values::Number;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// Include non-ASCII characters from checked literals, defaults, nested
/// arguments and labels. Rasterization adds printable ASCII to this set.
fn characters(project: &Project, id: Id) -> String {
    fn value(chars: &mut BTreeSet<char>, v: &d::Value) {
        match v {
            d::Value::Text(text) => chars.extend(text.chars()),
            d::Value::Option(_, fields) => {
                for (_, v) in fields {
                    value(chars, v)
                }
            }
            d::Value::Array(items) => {
                for v in items {
                    value(chars, v)
                }
            }
            _ => (),
        }
    }
    let (marks, clips, graph) = match &*project.objects[&id] {
        d::Declaration::Sequence(s) => (&s.marks, &s.clips, &s.graph),
        d::Declaration::Console(s) => (&s.marks, &s.clips, &s.graph),
        _ => return String::new(),
    };
    let mut chars = BTreeSet::new();
    for mark in marks.iter().flat_map(|lane| &lane.times) {
        if let Some(label) = &mark.2 {
            chars.extend(label.chars())
        }
    }
    let effects = clips.iter().filter_map(|clip| match &clip.content {
        d::ClipContent::Effect { effect, params, .. } => Some((effect.id, params)),
        _ => None,
    });
    let operators = graph.nodes.iter().filter_map(|node| match node {
        d::Node::OperatorNode {
            operator, params, ..
        } => Some((operator.id, params)),
        _ => None,
    });
    let mut visited = BTreeSet::new();
    for (script, params) in effects.chain(operators) {
        for (_, v) in params {
            value(&mut chars, v)
        }
        if visited.insert(script)
            && let Some(def) = project.scripts.get(&script)
        {
            for text in def.text_literals() {
                chars.extend(text.chars())
            }
            let fields = def
                .library
                .variants
                .values()
                .flatten()
                .flat_map(|v| &v.fields);
            for param in def.parameters.iter().chain(fields) {
                if let Some(v) = &param.default {
                    value(&mut chars, v)
                }
            }
        }
    }
    chars.into_iter().collect()
}

struct Preparing<'a> {
    cache: Option<&'a mut Cache>,
    root: &'a Path,
    project: &'a Project,
    id: Id,
    song: Option<&'a d::Path>,
    characters: OnceCell<String>,
    outcomes: BTreeMap<String, Option<(Code, String)>>,
}

impl Preparing<'_> {
    fn resolve<T>(
        &mut self,
        path: &d::Path,
        prepare: impl FnOnce(&mut Cache, &Path) -> Result<T, Error>,
    ) -> Result<Option<T>, String> {
        let Some(cache) = self.cache.as_deref_mut() else {
            return Ok(None);
        };
        let name = &path.0;
        if !valid_path(name) {
            return Err("Expected a project-relative asset path".into());
        }
        let result = if self.root.as_os_str().is_empty() {
            // An in-memory session has no project directory to resolve against.
            Err(Error::Missing(name.into()))
        } else {
            let full = self.root.join(name);
            match fs_err::canonicalize(&full) {
                Ok(file) if file.starts_with(self.root) => prepare(cache, &file),
                Ok(_) => Err(Error::Settings("asset escapes project")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::Missing(full)),
                Err(e) => Err(Error::Read(e)),
            }
        };
        let issue = self.outcomes.entry(name.clone()).or_default();
        match result {
            Ok(data) => Ok(Some(data)),
            Err(Error::Missing(_)) => {
                *issue = Some((Code::MissingAsset, format!("Missing asset <{name}>")));
                Ok(None)
            }
            Err(e) => {
                let msg = format!("<{name}> {e}");
                *issue = Some((Code::AssetConversion, msg.clone()));
                Err(msg)
            }
        }
    }
}
impl Assets for Preparing<'_> {
    fn font(&mut self, font: &d::Font) -> Result<prepared::Font, String> {
        let height = font.height.try_into().map_err(|_| "Invalid font height")?;
        if self.cache.is_none() {
            return Ok(prepared::Font::default());
        }
        let chars = self
            .characters
            .get_or_init(|| characters(self.project, self.id))
            .clone();
        let data = self.resolve(&font.file, |cache, path| cache.font(path, height, &chars))?;
        Ok(data.as_deref().cloned().unwrap_or_default())
    }
    fn image(&mut self, image: &d::Image) -> Result<prepared::Image, String> {
        let size = image.size.try_into().map_err(|_| "Invalid image size")?;
        let data = self.resolve(&image.file, |cache, path| cache.image(path, size))?;
        Ok(data.as_deref().cloned().unwrap_or(prepared::Image {
            width: 0,
            height: 0,
            rate: Number::ZERO,
            frames: Vec::new(),
        }))
    }
    fn audio(&mut self, analysis: prepared::Analysis) -> Result<prepared::Audio, String> {
        if let Some(song) = self.song
            && let Some(data) = self.resolve(song, |cache, path| cache.audio(path, analysis))?
        {
            return Ok((*data).clone());
        }
        let rate = if analysis == prepared::Analysis::Wave {
            WAVE_RATE
        } else {
            FEATURE_RATE
        };
        Ok(prepared::Audio {
            analysis,
            rate: rate.try_into().unwrap(),
            samples: Vec::new(),
        })
    }
    fn follow(
        &mut self,
        curve: &d::InlineCurve,
        start: d::Duration,
        duration: d::Duration,
    ) -> Result<Vec<(f32, f32)>, String> {
        if let Some(song) = self.song
            && let Some(data) = self.resolve(song, |cache, path| {
                cache.follow(path, curve, start, duration)
            })?
        {
            return Ok(data);
        }
        assets::silent_curve(curve, start, duration).map_err(|e| e.to_string())
    }
}

impl ProjectSession {
    /// Prepare a closed program without changing authored objects, their
    /// equality, document ownership, or dirty state.
    pub fn program(
        &mut self,
        id: Id,
        selection: &Selection,
        cache: &mut Cache,
    ) -> Result<Built, Diagnostics> {
        self.build_program(id, selection, Some(cache))
    }

    /// Apply the identical show with media unavailable, without file access
    /// for preparation or installation of any derived data.
    pub fn program_unprepared(
        &mut self,
        id: Id,
        selection: &Selection,
    ) -> Result<Built, Diagnostics> {
        self.build_program(id, selection, None)
    }

    fn build_program(
        &mut self,
        id: Id,
        selection: &Selection,
        cache: Option<&mut Cache>,
    ) -> Result<Built, Diagnostics> {
        self.demand(id)?;
        let song = match self.project.objects.get(&id).map(|x| &**x) {
            Some(d::Declaration::Sequence(sequence)) => sequence.audio.as_ref(),
            _ => None,
        };
        let mut preparing = Preparing {
            root: &self.root,
            project: &self.project,
            id,
            song,
            cache,
            characters: OnceCell::new(),
            outcomes: BTreeMap::new(),
        };
        let result = self.project.program(id, selection, &mut preparing);
        let mut failures = Vec::new();
        for (path, outcome) in preparing.outcomes {
            let Some(address) = self.owners.get(id.0) else {
                continue;
            };
            let doc = &self.documents[address.doc.0];
            let span = self
                .assets
                .get(&id)
                .and_then(|entries| entries.iter().find(|(p, _)| p == &path))
                .map_or(address.span, |(_, span)| *span);
            let start = super::at(&doc.source, span.start);
            self.warnings
                .retain(|w| w.code != Code::MissingAsset || w.path != doc.path || w.start != start);
            if let Some((code, message)) = outcome {
                let mut issue = diagnostic(&doc.path, &doc.source, code, local(span, message));
                if code == Code::MissingAsset {
                    issue.severity = Severity::Warning;
                    self.warnings.push(issue);
                } else {
                    failures.push(issue);
                }
            }
        }
        if !failures.is_empty() {
            return Err(failures);
        }
        result.map_err(|e| self.validation(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media_fixture() -> (tempfile::TempDir, ProjectSession, Id) {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
        let template = crate::load(base).unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::assets::tests::recording(&dir.path().join("song.wav"));
        for (_, doc) in template.documents() {
            let dest = dir.path().join(&doc.path);
            fs_err::create_dir_all(dest.parent().unwrap()).unwrap();
            let mut source = doc.source().to_owned();
            if doc.path == "sequences/empty.data.donder" {
                source = source.replace("audio: none,", "audio: <song.wav>,");
                source = source.replace(
                    "clips: [],",
                    r#"clips: [
                    Clip {
                        name: picture, description: none, target: all_outputs,
                        placement: Timed { start: 0s, duration: 1s },
                        content: Effect {
                            layer: default, scope: WholeTarget, effect: effects.AssetTest,
                            params: { picture: Image { file: <picture.png>, size: 32 } },
                        },
                    },
                ],"#,
                );
            }
            if doc.path == "effects/standard.donder" {
                source.push_str("\neffect AssetTest { param picture: image; sample { if text_length(\"\u{00e9}\") == 1 { image_color(picture, 0, 0.0, 0.0) * audio_wave(time) } else { #ffffff } } }\n");
            }
            fs_err::write(dest, source).unwrap();
        }
        let session = crate::load(dir.path()).unwrap();
        let id = session.find(d::Target::Sequence, "empty").unwrap();
        (dir, session, id)
    }

    #[test]
    fn typed_media_edits_validate_paths_and_refresh_warnings_before_and_after_save() {
        use donder_model::edit::{Edit, Member, Site};
        let (dir, mut session, id) = media_fixture();
        let picture = |path: &str| {
            Edit::Parameter(
                Site::member(id, Member::Clip("picture".into())),
                d::Name("picture".into()),
                Some(d::Value::Image(d::Image {
                    file: d::Path(path.into()),
                    size: 32,
                })),
            )
        };
        for invalid in [
            "../outside.png",
            "c:/outside.png",
            "/root.png",
            "broken>path.png",
            "nul\0.png",
        ] {
            let mut candidate = session.clone();
            let error = candidate.apply(&[picture(invalid)]).unwrap_err();
            assert!(error.to_string().contains("project-relative"), "{error}");
        }
        let missing = |session: &ProjectSession| {
            session
                .warnings
                .iter()
                .filter(|w| w.code == Code::MissingAsset)
                .cloned()
                .collect::<Vec<_>>()
        };
        session.apply(&[picture("unavailable.png")]).unwrap();
        let warnings = missing(&session);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("unavailable.png"));
        let mut saved = session.clone();
        saved.save().unwrap();
        session.rebase_saved(&saved).unwrap();
        let fresh = crate::load(dir.path()).unwrap();
        let expected = missing(&fresh);
        assert_eq!(expected.len(), 1);
        for s in [&saved, &session] {
            let warnings = missing(s);
            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].start, expected[0].start);
            assert_eq!(warnings[0].end, expected[0].end);
        }
        image::RgbImage::new(1, 1)
            .save(dir.path().join("exists.png"))
            .unwrap();
        session.apply(&[picture("exists.png")]).unwrap();
        assert!(missing(&session).is_empty());
        session.rebase_saved(&saved).unwrap();
        assert!(missing(&session).is_empty());
    }

    #[test]
    fn program_prepares_selected_media_without_editing_the_show() {
        let (dir, mut session, id) = media_fixture();
        let mut cache = Cache::default();
        let built = session.program(id, &Selection::All, &mut cache).unwrap();
        assert_eq!(
            built
                .program
                .definitions()
                .audio()
                .next()
                .unwrap()
                .samples
                .len(),
            4000
        );
        assert!(characters(&session.project, id).contains('\u{00e9}'));
        assert_eq!(
            session
                .warnings
                .iter()
                .filter(|x| x.code == Code::MissingAsset)
                .count(),
            1
        );
        let file = dir.path().join("picture.png");
        fs_err::write(&file, b"broken picture").unwrap();
        let unprepared = session.program_unprepared(id, &Selection::All).unwrap();
        assert!(
            unprepared
                .program
                .definitions()
                .audio()
                .next()
                .unwrap()
                .samples
                .is_empty()
        );
        let mut media = Preparing {
            root: session.path(),
            project: &session.project,
            id,
            song: None,
            cache: None,
            characters: OnceCell::new(),
            outcomes: BTreeMap::new(),
        };
        let bad = d::Path("picture.png".into());
        assert!(
            media
                .image(&d::Image {
                    file: bad.clone(),
                    size: 32
                })
                .unwrap()
                .frames
                .is_empty()
        );
        assert!(
            media
                .font(&d::Font {
                    file: bad,
                    height: 12
                })
                .unwrap()
                .glyphs
                .is_empty()
        );
        let errors = session
            .program(id, &Selection::All, &mut cache)
            .err()
            .unwrap();
        assert_eq!(errors[0].code, Code::AssetConversion);
        image::RgbImage::new(1, 1).save(file).unwrap();
        session.program(id, &Selection::All, &mut cache).unwrap();
        assert!(
            session
                .warnings
                .iter()
                .all(|x| x.code != Code::MissingAsset)
        );
        assert!(session.documents().all(|(_, d)| !d.dirty()));
    }
}
