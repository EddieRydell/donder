//! What a Vixen sequence import played, dropped and could only approximate.

use super::targets::Unplaced;
use std::collections::BTreeMap;
use std::fmt;

/// Why an effect plays nothing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Drop {
    /// Liquid simulates fluid from frame to frame.
    Liquid,
    /// Life runs a cellular automaton from frame to frame.
    Life,
    /// Video plays a movie file.
    Video,
    /// It drives a moving head's or fixture's functions, which Donder has no
    /// fixtures for yet.
    Fixture,
    /// It sends commands or raw channel values rather than light.
    Command,
    /// Its target is not a fixture or group of the project.
    Unplaced(String),
    /// It lasts no time, or starts after the sequence ends.
    Empty,
    /// The importer has no mapping for it yet.
    NotMapped,
    /// Nothing it draws is lit with these settings.
    Dark,
}

impl Drop {
    pub(crate) fn unplaced(unplaced: Unplaced) -> Self {
        Self::Unplaced(match unplaced {
            Unplaced::Missing => "it names no element of the profile".into(),
            Unplaced::Element(name) => format!("it plays on the single element {name}"),
            Unplaced::Group(name) => {
                format!("none of the group {name}'s elements is in a fixture of the setup import")
            }
            Unplaced::Renamed(name) => format!(
                "the project has no fixture or group {}",
                donder_language::object_name(&name).as_str()
            ),
        })
    }
}

impl fmt::Display for Drop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Liquid => {
                f.write_str("Liquid simulates fluid from frame to frame, which Donder does not")
            }
            Self::Life => f.write_str(
                "Life runs a cellular automaton from frame to frame, which Donder does not",
            ),
            Self::Video => f.write_str("Donder does not play video"),
            Self::Fixture => {
                f.write_str("it drives fixture functions, which Donder has no fixtures for yet")
            }
            Self::Command => f.write_str("it sends commands or raw channel values, not light"),
            Self::Unplaced(why) => f.write_str(why),
            Self::Empty => f.write_str("it lasts no time, or starts after the sequence ends"),
            Self::NotMapped => f.write_str("the importer has no mapping for it yet"),
            Self::Dark => f.write_str("its settings light nothing"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VixenSequenceReport {
    pub clips: usize,
    pub mark_collections: usize,
    pub layers: usize,
    /// Effects played, by Vixen effect name.
    pub played: BTreeMap<String, usize>,
    /// Effects dropped, by Vixen effect name and why.
    pub dropped: BTreeMap<(String, Drop), usize>,
    /// Settings played only approximately, by effect and setting.
    pub approximate: BTreeMap<(String, String), usize>,
    /// Settings whose values the file holds unreadably, by effect, field
    /// and value; their defaults play instead.
    pub unreadable: BTreeMap<(String, String, String), usize>,
    /// Layer mixing filters Vixen 3.12 does not have, by type id; their
    /// layers mix by the brightest channel.
    pub unknown_filters: Vec<String>,
    /// The audio the sequence plays, or why it has none.
    pub audio: Option<String>,
}

pub(crate) type Report = VixenSequenceReport;

impl VixenSequenceReport {
    pub(crate) fn approximate(&mut self, effect: &str, setting: &str) {
        *self
            .approximate
            .entry((effect.to_string(), setting.to_string()))
            .or_default() += 1;
    }

    pub(crate) fn unreadable(&mut self, effect: &str, field: &str, value: &str) {
        *self
            .unreadable
            .entry((effect.to_string(), field.to_string(), value.to_string()))
            .or_default() += 1;
    }

    /// Whether every effect played and every setting was expressed.
    pub fn complete(&self) -> bool {
        self.dropped.is_empty()
            && self.approximate.is_empty()
            && self.unreadable.is_empty()
            && self.unknown_filters.is_empty()
    }
}

impl fmt::Display for VixenSequenceReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Imported {} clips on {} layers, with {} mark collections.",
            self.clips, self.layers, self.mark_collections
        )?;
        if let Some(audio) = &self.audio {
            writeln!(f, "Audio: {audio}")?;
        }
        writeln!(f, "Played ({}):", self.played.values().sum::<usize>())?;
        for (effect, count) in &self.played {
            writeln!(f, "  {effect}: {count}")?;
        }
        if !self.dropped.is_empty() {
            writeln!(f, "Dropped ({}):", self.dropped.values().sum::<usize>())?;
            for ((effect, why), count) in &self.dropped {
                writeln!(f, "  {effect}: {count}, {why}")?;
            }
        }
        if !self.approximate.is_empty() {
            writeln!(f, "Played approximately:")?;
            for ((effect, setting), count) in &self.approximate {
                writeln!(f, "  {effect}, {setting}: {count}")?;
            }
        }
        if !self.unreadable.is_empty() {
            writeln!(f, "Unreadable settings, played at their defaults:")?;
            for ((effect, field, value), count) in &self.unreadable {
                writeln!(f, "  {effect}, {field} = {value:?}: {count}")?;
            }
        }
        for filter in &self.unknown_filters {
            writeln!(
                f,
                "Unknown layer mixing filter {filter}: its layer mixes by the brightest channel"
            )?;
        }
        Ok(())
    }
}
