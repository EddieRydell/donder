//! Domain edits on a host-owned candidate. Address declarations by session
//! identity and members by their typed key in the current candidate.
mod members;
mod references;
mod repair;
#[cfg(test)]
mod tests;
mod transaction;

use crate::{Project, data::*};
pub use members::node;
pub use references::{references, remap};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Member {
    Object,
    Route(usize),
    Port(String),
    Control(String),
    Fixture(String),
    Shape(String),
    Layer(String),
    Clip(String),
    Marks(String),
    Mark(String, usize),
    Binding(String, usize),
    Node(MemberRef),
    Edge(usize),
    Always(usize),
    Event(usize),
    Action(usize, usize),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Whole,
    Name,
    Description,
    Order,
    Time,
    Target,
    Controller,
    Port,
    Definition,
    Layout,
    Root(usize),
    Group(usize),
    Layer,
    Parameter(Name, Vec<usize>),
    Played(usize),
    From,
    To,
    Control,
    Source,
    Binding,
    Clip,
    Marks,
    Pixels,
    // Draft rows can have missing or duplicate names. Keep their position
    // until a form maps it back to the caller's row identity.
    PortName(usize),
    PortOutput(usize),
    PortChannels(usize),
    ControlName(usize),
    Input(usize),
    UniverseStart,
    UniverseCount,
    UniverseChannels,
    FseqChannel,
    Destination,
    Interface,
    SenderName,
    Priority,
    Device,
    FirstChannel,
    ColorOrder,
    Gamma,
    Brightness,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub owner: Id,
    pub member: Member,
    pub field: Field,
}
impl Site {
    pub fn object(owner: Id) -> Self {
        Self::member(owner, Member::Object)
    }
    pub fn member(owner: Id, member: Member) -> Self {
        Self {
            owner,
            member,
            field: Field::Whole,
        }
    }
    pub fn at(&self, field: Field) -> Self {
        Self {
            field,
            ..self.clone()
        }
    }
    fn reject(&self, message: impl Into<String>) -> Rejection {
        Rejection {
            site: self.clone(),
            message: message.into().into_boxed_str(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    pub site: Site,
    pub kind: Target,
    pub link: Link,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Object(Declaration),
    Route(Route),
    Port(Port),
    DonderPort(DonderPort),
    Control(InputControl),
    Fixture(LayoutItem),
    Shape(Shape),
    Layer(Layer),
    Clip(Clip),
    Marks(MarkCollection),
    Mark(String, MarkTime),
    Binding(String, Bound),
    Node(Node),
    Edge(Edge),
    Always(Always),
    Event(On),
    Action(usize, Action),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Rename(Site, String),
    Remove(Site),
    Put(Site, Item),
    /// New declarations use the ID and name reserved by the document owner.
    Insert {
        owner: Id,
        index: Option<usize>,
        item: Item,
    },
    Move(Site, usize),
    Copy(Site, String),
    Describe(Site, Option<String>),
    Parameter(Site, Name, Option<Value>),
    Retime {
        site: Site,
        start: Duration,
        duration: Duration,
        stretch: bool,
    },
    Split {
        site: Site,
        at: Duration,
        name: String,
    },
    RemoveLayer {
        site: Site,
        move_to: String,
    },
}

impl Edit {
    pub fn owner(&self) -> Id {
        match self {
            Self::Insert { owner, .. } => *owner,
            Self::Rename(s, _)
            | Self::Remove(s)
            | Self::Put(s, _)
            | Self::Move(s, _)
            | Self::Copy(s, _)
            | Self::Describe(s, _)
            | Self::Parameter(s, ..)
            | Self::Retime { site: s, .. }
            | Self::Split { site: s, .. }
            | Self::RemoveLayer { site: s, .. } => s.owner,
        }
    }
    pub fn structural(&self) -> bool {
        match self {
            Self::Describe(..)
            | Self::Parameter(..)
            | Self::Retime { .. }
            | Self::Split { .. }
            | Self::Move(..)
            | Self::RemoveLayer { .. } => false,
            Self::Insert { item, .. } => matches!(
                item,
                Item::Object(_)
                    | Item::Shape(_)
                    | Item::Fixture(_)
                    | Item::Port(_)
                    | Item::DonderPort(_)
            ),
            Self::Rename(s, _) | Self::Remove(s) | Self::Put(s, _) | Self::Copy(s, _) => matches!(
                s.member,
                Member::Object
                    | Member::Fixture(_)
                    | Member::Control(_)
                    | Member::Port(_)
                    | Member::Shape(_)
            ),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Remedy {
    Forget,
    Remove,
    Shrink,
    Reset,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Repair {
    pub site: Site,
    pub remedy: Remedy,
    pub reason: String,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Changes {
    pub touched: BTreeSet<Id>,
    pub repairs: Vec<Repair>,
}
impl Changes {
    pub fn needs_approval(&self) -> bool {
        self.repairs.iter().any(|r| r.remedy != Remedy::Forget)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rejection {
    pub site: Site,
    pub message: Box<str>,
}

impl Project {
    pub fn references(&self, owner: Id) -> Vec<Reference> {
        self.objects
            .get(&owner)
            .map_or_else(Vec::new, |d| references(owner, d))
    }
    /// Apply to the caller's private candidate. Discard the candidate on
    /// rejection or cancellation. Publication belongs to the host.
    pub fn apply(&mut self, batch: &[Edit]) -> Result<Changes, Rejection> {
        transaction::apply(self, batch)
    }
}
