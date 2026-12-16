//! Generic lookup: one store per kind of project object, keyed by id.
use super::*;

/// A kind of project object, stored by its id.
pub trait ProjectObject: Sized + Clone + 'static {
    type Id: crate::TypedId + Eq + std::hash::Hash + std::fmt::Debug;
    type Store;
    fn store(project: &DonderProject) -> &Self::Store;
    fn get(project: &DonderProject, id: Self::Id) -> Option<&Self>;
    fn iter(project: &DonderProject) -> impl Iterator<Item = (Self::Id, &Self)>;
}

/// In-place access for edits, which must detach only what they change.
pub(crate) trait Stored: ProjectObject {
    fn insert(project: &mut DonderProject, id: Self::Id, value: Self);
    fn remove(project: &mut DonderProject, id: Self::Id) -> bool;
    fn find_mut(project: &mut DonderProject, id: Self::Id) -> Option<&mut Self>;
}

macro_rules! stored {
    ($($kind:ty => $id:ty, $store:ident, $map:ty;)*) => {$(
        impl ProjectObject for $kind {
            type Id = $id;
            type Store = $map;
            fn get(project: &DonderProject, id: Self::Id) -> Option<&Self> {
                project.$store.get(&id)
            }
            fn iter(project: &DonderProject) -> impl Iterator<Item = (Self::Id, &Self)> {
                project.$store.iter().map(|(id, value)| (*id, value))
            }
            fn store(project: &DonderProject) -> &Self::Store {
                &project.$store
            }
        }
        impl Stored for $kind {
            fn insert(project: &mut DonderProject, id: Self::Id, value: Self) {
                project.$store.insert(id, value);
            }
            fn remove(project: &mut DonderProject, id: Self::Id) -> bool {
                project.$store.shift_remove(&id).is_some()
            }
            fn find_mut(project: &mut DonderProject, id: Self::Id) -> Option<&mut Self> {
                project.$store.get_mut(&id)
            }
        }
    )*};
}

stored! {
    Layout => LayoutId, layouts, IndexMap<LayoutId, Layout>;
    Controller => ControllerId, controllers, IndexMap<ControllerId, Controller>;
    InputDevice => InputDeviceId, input_devices, IndexMap<InputDeviceId, InputDevice>;
    Sequence => SequenceId, sequences, Sequences;
    Console => ConsoleId, consoles, IndexMap<ConsoleId, Console>;
    FixtureDefinition => FixtureDefinitionId, fixtures, IndexMap<FixtureDefinitionId, FixtureDefinition>;
    CurveDefinition => CurveId, curves, IndexMap<CurveId, CurveDefinition>;
    GradientDefinition => GradientId, gradients, IndexMap<GradientId, GradientDefinition>;
    ScriptDefinition => ScriptId, scripts, IndexMap<ScriptId, ScriptDefinition>;
}

/// Shows share their authored data across revisions. Editing one show only
/// detaches its own composition, even when the project is in undo history.
#[derive(Clone, Debug, PartialEq)]
pub struct Sequences(pub(super) IndexMap<SequenceId, Arc<Sequence>>);

impl Sequences {
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &SequenceId> {
        self.0.keys()
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Sequence> {
        self.0.values().map(AsRef::as_ref)
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&SequenceId, &Sequence)> {
        self.0.iter().map(|(id, s)| (id, s.as_ref()))
    }
    pub fn get_index(&self, index: usize) -> Option<(&SequenceId, &Sequence)> {
        self.0.get_index(index).map(|(id, s)| (id, s.as_ref()))
    }
    pub fn contains_key(&self, id: &SequenceId) -> bool {
        self.0.contains_key(id)
    }
    pub fn get(&self, id: &SequenceId) -> Option<&Sequence> {
        self.0.get(id).map(AsRef::as_ref)
    }
    pub(super) fn insert(&mut self, id: SequenceId, value: Sequence) {
        self.0.insert(id, Arc::new(value));
    }
    fn shift_remove(&mut self, id: &SequenceId) -> Option<Arc<Sequence>> {
        self.0.shift_remove(id)
    }
    fn get_mut(&mut self, id: &SequenceId) -> Option<&mut Sequence> {
        self.0.get_mut(id).map(Arc::make_mut)
    }
}

impl std::ops::Index<&SequenceId> for Sequences {
    type Output = Sequence;
    fn index(&self, id: &SequenceId) -> &Sequence {
        &self.0[id]
    }
}
