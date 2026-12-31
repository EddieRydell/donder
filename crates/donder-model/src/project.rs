use crate::console::{Console, ConsoleId};
use crate::controller::{Controller, ControllerId};
use crate::effect::{
    CurveDefinition, CurveId, GradientDefinition, GradientId, ScriptDefinition, ScriptId,
};
use crate::fixture::{FixtureDefinition, FixtureDefinitionId};
pub(crate) use crate::identity::ProjectId;
use crate::identity::{ObjectId, ObjectKind};
use crate::input_device::{InputDevice, InputDeviceId};
use crate::layout::{Layout, LayoutId};
use crate::sequence::{Sequence, SequenceId};
use indexmap::IndexMap;
use std::sync::Arc;

mod editing;
pub use editing::{Object, ProjectEdit};
mod members;
pub(crate) use members::MemberMut;
pub use members::{MemberRef, MemberValue};
mod objects;
pub use objects::{ProjectObject, Sequences};
mod accepted;
mod view;
pub use view::View;
pub(crate) mod references;
pub use accepted::ShowId;
pub(crate) use accepted::{
    AcceptedClip, AcceptedOperatorInputs, AcceptedShow, LiveBinding, PlaybackRoute,
};

/// Unvalidated input assembled by the loader. Admission consumes this value;
/// accepted projects never expose a mutable assembly view. Each store holds
/// the objects of one kind by id.
#[derive(Clone, Debug)]
pub struct ProjectData {
    pub root: ProjectRoot,
    pub layouts: IndexMap<LayoutId, Layout>,
    pub controllers: IndexMap<ControllerId, Controller>,
    pub input_devices: IndexMap<InputDeviceId, InputDevice>,
    pub sequences: IndexMap<SequenceId, Sequence>,
    pub consoles: IndexMap<ConsoleId, Console>,
    pub fixtures: IndexMap<FixtureDefinitionId, FixtureDefinition>,
    pub curves: IndexMap<CurveId, CurveDefinition>,
    pub gradients: IndexMap<GradientId, GradientDefinition>,
    pub scripts: IndexMap<ScriptId, ScriptDefinition>,
    /// The next unassigned object id; every id in the data is below it.
    pub next_id: u32,
}

/// Internal copy-on-write storage keeps checked edits local to changed stores.
/// It is deliberately unavailable through the accepted project's public API.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shared<T>(Arc<T>);

impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}
impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T> Shared<T> {
    /// Whether both values are one allocation: neither side has been edited
    /// since they were shared.
    pub(crate) fn same_allocation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl<T: Clone> std::ops::DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug)]
pub struct DonderProject {
    pub(crate) root: Shared<ProjectRoot>,
    pub(crate) layouts: Shared<IndexMap<LayoutId, Layout>>,
    pub(crate) controllers: Shared<IndexMap<ControllerId, Controller>>,
    pub(crate) input_devices: Shared<IndexMap<InputDeviceId, InputDevice>>,
    pub(crate) sequences: Shared<Sequences>,
    pub(crate) consoles: Shared<IndexMap<ConsoleId, Console>>,
    pub(crate) fixtures: Shared<IndexMap<FixtureDefinitionId, FixtureDefinition>>,
    curves: Shared<IndexMap<CurveId, CurveDefinition>>,
    gradients: Shared<IndexMap<GradientId, GradientDefinition>>,
    scripts: Shared<IndexMap<ScriptId, ScriptDefinition>>,
    next_id: u32,
    accepted_inputs: Arc<accepted::ProjectInputs>,
    /// Data derived from asset files: not part of the project's documents
    /// or equality.
    derived: Arc<crate::derived::DerivedStore>,
    /// The repairs edits made since [`DonderProject::take_repairs`]; not
    /// part of the project.
    repairs: Vec<crate::validation::Repair>,
}

impl PartialEq for DonderProject {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && self.layouts == other.layouts
            && self.controllers == other.controllers
            && self.input_devices == other.input_devices
            && self.sequences == other.sequences
            && self.consoles == other.consoles
            && self.fixtures == other.fixtures
            && self.curves == other.curves
            && self.gradients == other.gradients
            && self.scripts == other.scripts
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRoot {
    pub id: ProjectId,
    pub description: Option<String>,
    /// The project's one layout.
    pub layout: LayoutId,
    /// How the layout's fixtures are wired to the controllers.
    pub routes: Vec<crate::patch::PixelRoute>,
}

/// Why an edit of a project failed: the edit itself was refused, or the edited
/// project breaks a project rule.
#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    Rejected(EditRejection),
    Invalid(crate::validation::ProjectValidationError),
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(rejection) => rejection.fmt(f),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

/// An edit the model refuses before checking the edited project.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditRejection {
    ProjectIdentity,
    ProjectRemoval,
    Missing(ObjectKind),
    MissingItem,
    MissingMember,
    NotInSourceGroup,
    NotInGroup,
    InsertionTargetOutside,
    NoFreeIds,
}

impl std::fmt::Display for EditRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProjectIdentity => f.write_str("A project keeps its identity."),
            Self::ProjectRemoval => f.write_str("A project cannot be removed."),
            Self::Missing(kind) => write!(f, "The {kind} was not found."),
            Self::MissingItem => f.write_str("The fixture or group was not found."),
            Self::MissingMember => f.write_str("That part of the object was not found."),
            Self::NotInSourceGroup => f.write_str("The item is not in the source group."),
            Self::NotInGroup => f.write_str("The item is not in that group."),
            Self::InsertionTargetOutside => {
                f.write_str("The insertion target is not in the destination group.")
            }
            Self::NoFreeIds => f.write_str("No fixture instance IDs remain."),
        }
    }
}

impl DonderProject {
    /// Recheck a load whose declaration order and dependencies are stable.
    /// Compare every store before sharing prior admission. In particular an
    /// asset used by a console can be renumbered by a sequence edit.
    pub fn recheck(&self, data: ProjectData) -> Result<Self, crate::ProjectValidationError> {
        if *self.root != data.root
            || *self.layouts != data.layouts
            || *self.controllers != data.controllers
            || *self.input_devices != data.input_devices
            || *self.consoles != data.consoles
            || *self.fixtures != data.fixtures
            || *self.curves != data.curves
            || *self.gradients != data.gradients
            || *self.scripts != data.scripts
            || !self.sequences.keys().eq(data.sequences.keys())
            || !self.derived.is_empty()
        {
            return Self::try_new(data);
        }
        let mut candidate = self.clone();
        candidate.next_id = data.next_id;
        candidate.repairs.clear();
        for (id, sequence) in data.sequences {
            let before = &self.sequences[&id];
            let a = &before.composition;
            let b = &sequence.composition;
            if before.description == sequence.description
                && before.audio == sequence.audio
                && before.frame_rate == sequence.frame_rate
                && before.duration == sequence.duration
                && a.layers == b.layers
                && a.graph == b.graph
                && a.marks == b.marks
                && a.clips.len() == b.clips.len()
                && a.clips
                    .iter()
                    .zip(&b.clips)
                    .all(|(x, y)| Arc::ptr_eq(x, y) || x == y)
            {
                continue;
            }
            candidate.sequences.insert(id, sequence);
        }
        self.admit_sequences(candidate)
    }

    /// Admit newly loaded shows with their reserved ids. Loading never runs
    /// editing repairs or reassigns ids in already admitted shows.
    pub fn with_sequences(
        &self,
        sequences: IndexMap<SequenceId, Sequence>,
    ) -> Result<Self, crate::ProjectValidationError> {
        self.with_sequences_and_scripts(sequences, IndexMap::new(), self.next_id)
    }

    /// Admit newly loaded shows along with any editor-mode synthesized broken
    /// script placeholders referenced by those shows.
    pub fn with_sequences_and_scripts(
        &self,
        sequences: IndexMap<SequenceId, Sequence>,
        scripts: IndexMap<ScriptId, ScriptDefinition>,
        next_id: u32,
    ) -> Result<Self, crate::ProjectValidationError> {
        let mut candidate = self.clone();
        candidate.next_id = candidate.next_id.max(next_id);
        let added_scripts = !scripts.is_empty();
        if added_scripts {
            let store = Arc::make_mut(&mut candidate.scripts.0);
            for (id, def) in scripts {
                store.insert(id, def);
            }
        }
        for (id, sequence) in sequences {
            candidate.sequences.insert(id, sequence);
        }
        if added_scripts {
            if let Some(error) = crate::validation::project_problems(&candidate, None)
                .into_iter()
                .next()
            {
                return Err(error);
            }
            candidate.accepted_inputs = Arc::new(accepted::ProjectInputs::admit(&candidate, None)?);
            Ok(candidate)
        } else {
            self.admit_sequences(candidate)
        }
    }

    fn admit_sequences(&self, mut candidate: Self) -> Result<Self, crate::ProjectValidationError> {
        if let Some(error) = crate::validation::project_problems(&candidate, Some(self))
            .into_iter()
            .next()
        {
            return Err(error);
        }
        candidate.accepted_inputs =
            Arc::new(accepted::ProjectInputs::admit(&candidate, Some(self))?);
        Ok(candidate)
    }

    pub fn try_new(data: ProjectData) -> Result<Self, crate::validation::ProjectValidationError> {
        let mut project = Self {
            root: data.root.into(),
            layouts: data.layouts.into(),
            controllers: data.controllers.into(),
            input_devices: data.input_devices.into(),
            sequences: Sequences(
                data.sequences
                    .into_iter()
                    .map(|(id, s)| (id, Arc::new(s)))
                    .collect(),
            )
            .into(),
            consoles: data.consoles.into(),
            fixtures: data.fixtures.into(),
            curves: data.curves.into(),
            gradients: data.gradients.into(),
            scripts: data.scripts.into(),
            next_id: data.next_id,
            accepted_inputs: Arc::default(),
            derived: Arc::default(),
            repairs: Vec::new(),
        };
        crate::validation::validate_project(&project)?;
        project.accepted_inputs = Arc::new(accepted::ProjectInputs::admit(&project, None)?);
        Ok(project)
    }

    /// A fresh project-wide object id. Copies and new objects take theirs here.
    pub fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// The repairs edits made since the last call, oldest first.
    pub fn take_repairs(&mut self) -> Vec<crate::validation::Repair> {
        std::mem::take(&mut self.repairs)
    }

    pub fn root(&self) -> &ProjectRoot {
        &self.root
    }

    /// The object of kind `T` with `id`.
    pub fn get<T: ProjectObject>(&self, id: T::Id) -> Option<&T> {
        T::get(self, id)
    }

    /// Every object of kind `T`, in the order the project lists them.
    pub fn objects<T: ProjectObject>(&self) -> impl Iterator<Item = (T::Id, &T)> {
        T::iter(self)
    }

    /// Each fixture definition's pixel count.
    pub fn fixture_pixel_counts(&self) -> IndexMap<FixtureDefinitionId, u32> {
        crate::fixture::fixture_pixel_counts(&self.fixtures)
            .unwrap_or_else(|_| unreachable!("validation proved every fixture definition"))
    }

    /// The objects of kind `T`, by id.
    pub fn reusable<T: ProjectObject>(&self) -> &T::Store {
        T::store(self)
    }

    pub(crate) fn find_mut<T: objects::Stored>(&mut self, id: T::Id) -> Option<&mut T> {
        T::find_mut(self, id)
    }

    /// Whether `other` shares every store with this project except sequences:
    /// nothing besides sequences was edited between the two.
    pub fn only_sequences_differ_from(&self, other: &Self) -> bool {
        self.root.same_allocation(&other.root)
            && self.layouts.same_allocation(&other.layouts)
            && self.controllers.same_allocation(&other.controllers)
            && self.input_devices.same_allocation(&other.input_devices)
            && self.consoles.same_allocation(&other.consoles)
            && self.definitions_same_allocation(other)
            && self.fixtures.same_allocation(&other.fixtures)
    }

    /// Whether the definitions clips are admitted against, the scripts,
    /// curves and gradients, are unchanged from `other`.
    pub(crate) fn definitions_same_allocation(&self, other: &Self) -> bool {
        self.scripts.same_allocation(&other.scripts)
            && self.curves.same_allocation(&other.curves)
            && self.gradients.same_allocation(&other.gradients)
    }

    /// Whether every layout fixture id and definition that sequences validate
    /// against is still present and unchanged from `other`.
    pub(crate) fn sequences_targets_unchanged_from(&self, other: &Self) -> bool {
        self.definitions_same_allocation(other)
            && self.root.layout == other.root.layout
            && (self.layouts.same_allocation(&other.layouts)
                || other
                    .layouts
                    .get(&other.root.layout)
                    .zip(self.layouts.get(&self.root.layout))
                    .is_some_and(|(old_layout, new_layout)| {
                        old_layout
                            .fixtures
                            .iter()
                            .all(|fixture| new_layout.fixture(fixture.id).is_some())
                    }))
    }

    /// Whether every placed fixture's id and definition in the root layout
    /// matches `other`, so admitted output routes remain identical.
    pub(crate) fn layout_route_targets_unchanged_from(&self, other: &Self) -> bool {
        if self.root.layout != other.root.layout {
            return false;
        }
        if self.layouts.same_allocation(&other.layouts) {
            return true;
        }
        let (Some(old_layout), Some(new_layout)) = (
            other.layouts.get(&other.root.layout),
            self.layouts.get(&self.root.layout),
        ) else {
            return false;
        };
        if old_layout.fixtures.len() != new_layout.fixtures.len() {
            return false;
        }
        old_layout
            .fixtures
            .iter()
            .zip(&new_layout.fixtures)
            .all(|(old, new)| {
                old.id == new.id
                    && match (&old.kind, &new.kind) {
                        (
                            crate::LayoutFixtureKind::Fixture { definition: a, .. },
                            crate::LayoutFixtureKind::Fixture { definition: b, .. },
                        ) => a == b,
                        (
                            crate::LayoutFixtureKind::Group { .. },
                            crate::LayoutFixtureKind::Group { .. },
                        ) => true,
                        _ => false,
                    }
            })
    }

    /// Whether the object `id` has identical value in `self` and `other`, using
    /// copy-on-write store pointers to short-circuit untouched stores in O(1).
    pub fn object_same_as(&self, other: &Self, id: ObjectId) -> bool {
        match id {
            ObjectId::Project(_) => {
                self.root.same_allocation(&other.root) || self.root == other.root
            }
            ObjectId::Layout(id) => {
                self.layouts.same_allocation(&other.layouts)
                    || self.layouts.get(&id) == other.layouts.get(&id)
            }
            ObjectId::Controller(id) => {
                self.controllers.same_allocation(&other.controllers)
                    || self.controllers.get(&id) == other.controllers.get(&id)
            }
            ObjectId::InputDevice(id) => {
                self.input_devices.same_allocation(&other.input_devices)
                    || self.input_devices.get(&id) == other.input_devices.get(&id)
            }
            ObjectId::Sequence(id) => {
                self.sequences.same_allocation(&other.sequences)
                    || match (self.get::<Sequence>(id), other.get::<Sequence>(id)) {
                        (Some(a), Some(b)) => std::ptr::eq(a, b) || a == b,
                        (None, None) => true,
                        _ => false,
                    }
            }
            ObjectId::Console(id) => {
                self.consoles.same_allocation(&other.consoles)
                    || self.consoles.get(&id) == other.consoles.get(&id)
            }
            ObjectId::FixtureDefinition(id) => {
                self.fixtures.same_allocation(&other.fixtures)
                    || self.fixtures.get(&id) == other.fixtures.get(&id)
            }
            ObjectId::Curve(id) => {
                self.curves.same_allocation(&other.curves)
                    || self.curves.get(&id) == other.curves.get(&id)
            }
            ObjectId::Gradient(id) => {
                self.gradients.same_allocation(&other.gradients)
                    || self.gradients.get(&id) == other.gradients.get(&id)
            }
            ObjectId::Script(id) => {
                self.scripts.same_allocation(&other.scripts)
                    || self.scripts.get(&id) == other.scripts.get(&id)
            }
        }
    }

    /// What `derivation` derived, or `None` while it runs.
    pub fn derived(&self, derivation: &crate::Derivation) -> Option<&crate::Derived> {
        self.derived.get(derivation)
    }

    /// Each derivation the sequences' and consoles' clips and operators read
    /// that has no result yet, once.
    pub fn pending_derivations(&self) -> Vec<crate::Derivation> {
        use rayon::prelude::*;
        let sequences = self
            .objects::<crate::Sequence>()
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|(id, sequence)| {
                self.accepted_inputs.shows[&ShowId::Sequence(id)]
                    .derivations
                    .get_or_init(|| self.compute_derivations(sequence))
                    .clone()
            })
            .collect::<Vec<_>>()
            .into_iter();
        let consoles = self.objects::<crate::Console>().map(|(_, console)| {
            let clips = console
                .composition
                .clips
                .iter()
                .filter_map(|clip| clip.effect())
                .filter(|effect| effect.param_error.is_none())
                .map(|effect| (&effect.definition, &effect.params));
            self.derivations(
                accepted::MarkOrigin::Live,
                clips,
                &console.composition.graph,
            )
        });
        let mut pending = Vec::new();
        for derivation in sequences.chain(consoles).flatten() {
            if !self.derived.contains_key(&derivation) && !pending.contains(&derivation) {
                pending.push(derivation);
            }
        }
        pending
    }

    /// What `sequence`'s clips and operators read, once.
    pub fn sequence_derivations(&self, sequence: &crate::Sequence) -> Vec<crate::Derivation> {
        if let Some((id, _)) = self
            .objects::<Sequence>()
            .find(|(_, s)| std::ptr::eq(*s, sequence))
        {
            return self.accepted_inputs.shows[&ShowId::Sequence(id)]
                .derivations
                .get_or_init(|| self.compute_derivations(sequence))
                .clone();
        }
        self.compute_derivations(sequence)
    }

    fn compute_derivations(&self, sequence: &Sequence) -> Vec<crate::Derivation> {
        let clips = sequence
            .composition
            .clips
            .iter()
            .filter_map(|clip| clip.effect())
            .filter(|effect| effect.param_error.is_none())
            .map(|effect| (&effect.definition, &effect.params));
        let origin = accepted::MarkOrigin::Authored(sequence);
        let mut result = self.derivations(origin, clips, &sequence.composition.graph);
        for clip in &sequence.composition.clips {
            if let Some(crate::Automation {
                curve: crate::AutomationCurve::Audio(settings),
                ..
            }) = clip.automation()
                && let Some(key) = settings.derivation(&sequence.audio)
                && !result.contains(&key)
            {
                result.push(key);
            }
        }
        result
    }

    /// Whether any script in this project failed to compile (editor mode).
    pub fn has_broken_scripts(&self) -> bool {
        self.scripts.values().any(ScriptDefinition::is_broken)
    }

    /// Whether `id` contains any broken script reference or parameter-mismatched
    /// clip/operator node (editor mode).
    pub fn show_has_broken_scripts(&self, id: ShowId) -> bool {
        self.show_broken_summary(id).is_some()
    }

    /// The number of broken clips/operator nodes in `id` and the first error
    /// message, if any (editor mode).
    pub fn show_broken_summary(&self, id: ShowId) -> Option<(u32, String)> {
        let composition = match id {
            ShowId::Sequence(id) => self.get::<Sequence>(id).map(|s| &s.composition),
            ShowId::Console(id) => self.get::<Console>(id).map(|c| &c.composition),
        }?;
        let mut count = 0u32;
        let mut first: Option<String> = None;
        for clip in &composition.clips {
            if let Some(effect) = clip.effect()
                && let Some(definition) = self.scripts.get(&effect.definition)
                && let Some(reason) = effect.broken_reason(definition)
            {
                count = count.saturating_add(1);
                if first.is_none() {
                    first = Some(reason.to_string());
                }
            }
        }
        for node in &composition.graph.nodes {
            if let crate::CompositionGraphNodeKind::Operator(operator) = &node.kind
                && let Some(definition) = self.scripts.get(&operator.operator)
                && let Some(reason) = operator.broken_reason(definition)
            {
                count = count.saturating_add(1);
                if first.is_none() {
                    first = Some(reason.to_string());
                }
            }
        }
        first.map(|message| (count, message))
    }

    /// What the clips and operators of a sequence or console read, once.
    fn derivations<'a>(
        &'a self,
        origin: accepted::MarkOrigin<'a>,
        clips: impl Iterator<
            Item = (
                &'a crate::ScriptId,
                &'a IndexMap<donder_language::values::Identifier, crate::ParamValue>,
            ),
        >,
        graph: &'a crate::CompositionGraph,
    ) -> Vec<crate::Derivation> {
        let clips = clips.filter_map(|(definition, overrides)| {
            Some((
                self.reusable::<crate::ScriptDefinition>()[definition].compiled()?,
                overrides,
            ))
        });
        let operators = graph.nodes.iter().filter_map(|node| match &node.kind {
            crate::CompositionGraphNodeKind::Operator(operator)
                if operator.param_error.is_none() =>
            {
                Some((
                    self.reusable::<crate::ScriptDefinition>()[&operator.operator].compiled()?,
                    &operator.params,
                ))
            }
            _ => None,
        });
        let mut derivations = Vec::new();
        for (definition, overrides) in clips.chain(operators) {
            for derivation in accepted::derivations(self, origin, definition, overrides) {
                if !derivations.contains(&derivation) {
                    derivations.push(derivation);
                }
            }
        }
        derivations
    }

    /// The project with each derivation's `derived` value; sequences and
    /// consoles are admitted again once, so their clips read them.
    pub fn with_derived(
        &self,
        results: impl IntoIterator<Item = (crate::Derivation, crate::Derived)>,
    ) -> Result<Self, crate::validation::ProjectValidationError> {
        let mut candidate = self.clone();
        Arc::make_mut(&mut candidate.derived).extend(results);
        candidate.accepted_inputs =
            Arc::new(accepted::ProjectInputs::admit(&candidate, Some(self))?);
        Ok(candidate)
    }

    /// Whether both projects hold the same analyzed samples.
    pub(crate) fn same_derived(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.derived, &other.derived)
    }

    /// A private transaction boundary for domain operations. Only changed stores
    /// detach from the original; rejection drops the candidate without mutation.
    /// Members the edit left alone give way to it by [`crate::Repair`]s, which
    /// collect until [`Self::take_repairs`].
    pub(crate) fn checked_edit<T>(
        &mut self,
        edit: impl FnOnce(&mut Self) -> Result<T, EditRejection>,
    ) -> Result<T, EditError> {
        let mut candidate = self.clone();
        let result = edit(&mut candidate).map_err(EditError::Rejected)?;
        let repairs =
            crate::validation::repair(&mut candidate, self).map_err(EditError::Invalid)?;
        candidate.repairs.extend(repairs);
        candidate.accepted_inputs = Arc::new(
            accepted::ProjectInputs::admit(&candidate, Some(self)).map_err(EditError::Invalid)?,
        );
        *self = candidate;
        Ok(result)
    }
}
