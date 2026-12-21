//! Checked lighting expressions. Identifiers are local to one immutable arena.
#![forbid(unsafe_code)]

mod builder;
mod resource;
mod show;
pub use resource::{
    Analysis, Audio, DrivenCurve, Driver, Font, Glyph, Image, Mark, Resource, Space, Window,
};
mod term;
pub use builder::{Builder, Definitions, Error, Program};
pub use show::{
    Action, Clock, Control, Edge, Encoding, Event, Length, Pixel, Route, Scope, Show, Transition,
};
pub use term::{Domain, Literal, Observation, Op, Term, Type};

macro_rules! identity {
    ($($name:ident),+) => {$(
        #[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord,Hash)]
        pub struct $name { owner: usize, index: usize }
    )+};
}
identity!(ExprId, Binder, EnumId, ResourceId, TargetId, ClipId);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ResourceKind {
    Marks,
    Curve,
    Gradient,
    Font,
    Image,
    Audio,
    Automation,
}
