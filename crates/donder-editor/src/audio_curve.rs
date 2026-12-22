use donder_model::Derived;
pub fn preview_audio_curve(
    session: &donder_project_io::ProjectSession,
    id: donder_model::SequenceId,
    settings: crate::dto::AudioCurveSettings,
    clip: Option<u32>,
    derive: impl FnOnce(&camino::Utf8Path, donder_model::Derivation) -> Result<Derived, String>,
) -> Result<Vec<crate::dto::SequenceCurvePoint>, String> {
    let project = session.project();
    let sequence = project
        .get::<donder_model::Sequence>(id)
        .ok_or("Sequence missing.")?;
    let (start, duration) = if let Some(id) = clip {
        let (start, duration) = sequence
            .composition
            .clip(donder_model::ClipId(id))
            .and_then(|c| c.timing())
            .ok_or("Clip missing.")?;
        (
            donder_model::sample_time(start),
            donder_model::sample_duration(duration),
        )
    } else {
        (
            donder_language::time::SampleTime::default(),
            donder_model::sample_duration(&sequence.duration),
        )
    };
    let settings = settings.into_curve()?;
    let key = settings
        .derivation(&sequence.audio)
        .ok_or("Choose sequence audio.")?;
    let curve = if let Some(curve) = settings.resolve(project, &sequence.audio, start, duration) {
        curve
    } else {
        let path = session
            .asset(key.asset())
            .and_then(|a| a.available_path())
            .ok_or("Audio file missing.")?;
        match &derive(path, key)? {
            Derived::Band(levels) => settings.envelope(levels, start, duration),
            Derived::Failed(error) => return Err(error.clone()),
            _ => return Err("Audio analysis unavailable.".into()),
        }
    };
    Ok(crate::audio_curve_points(&curve))
}
