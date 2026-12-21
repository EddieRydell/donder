use super::*;
use crate::dto::{GuiEdit, GuiField as G, GuiMember as M, GuiSite, GuiValue};
use donder_model::edit::Field as F;

/// Validation runs on the candidate's ordered vectors. A form retains its
/// own IDs across reorders and deletions, including rows added in a draft.
pub(crate) fn problem_site(s: &ProjectSession, site: &Site, edits: &[GuiEdit]) -> Option<GuiSite> {
    let port = |i: usize| match edits {
        [
            GuiEdit::Put {
                value: GuiValue::Controller { ports, .. },
                ..
            },
        ]
        | [
            GuiEdit::Project {
                edit: ProjectGuiEdit::AddController { ports, .. },
            },
        ] => ports.get(i).map(|p| p.id),
        _ => Some(i + 1),
    };
    let control = |i: usize| match edits {
        [
            GuiEdit::Put {
                value: GuiValue::InputDevice { controls, .. },
                ..
            },
        ]
        | [
            GuiEdit::Project {
                edit: ProjectGuiEdit::AddInputDevice { controls, .. },
            },
        ] => controls.get(i).map(|c| c.id),
        _ => Some(i + 1),
    };
    let (member, field) = match (&site.member, &site.field) {
        (Member::Route(i), field) => {
            let id = match edits {
                [
                    GuiEdit::Put {
                        value: GuiValue::Routes { routes },
                        ..
                    },
                ] => routes.get(*i)?.id,
                _ => i + 1,
            };
            let field = match field {
                F::Target => G::Target,
                F::Pixels => G::Pixels,
                F::Controller => G::Controller,
                F::Port => G::Port,
                F::FirstChannel => G::FirstChannel,
                F::ColorOrder => G::ColorOrder,
                F::Gamma => G::Gamma,
                F::Brightness => G::Brightness,
                _ => return None,
            };
            (Some(M::Route { id }), field)
        }
        (Member::Control(name), F::Name) => {
            let device = input::view(s, site.owner).ok()?;
            let id = device.controls.iter().find(|c| c.name == *name)?.id;
            (Some(M::Control { id }), G::Name)
        }
        (Member::Object, F::ControlName(i)) => (Some(M::Control { id: control(*i)? }), G::Name),
        (Member::Object, F::Input(i)) => (Some(M::Control { id: control(*i)? }), G::Input),
        (Member::Object, F::PortName(i)) => (Some(M::Port { id: port(*i)? }), G::Name),
        (Member::Object, F::PortOutput(i)) => (Some(M::Port { id: port(*i)? }), G::Output),
        (Member::Object, F::PortChannels(i)) => (Some(M::Port { id: port(*i)? }), G::Channels),
        (Member::Object, field) => (
            None,
            match field {
                F::Port => G::Port,
                F::UniverseStart => G::UniverseStart,
                F::UniverseCount => G::UniverseCount,
                F::UniverseChannels => G::UniverseChannels,
                F::FseqChannel => G::FseqChannel,
                F::Destination => G::Destination,
                F::Interface => G::Interface,
                F::SenderName => G::SenderName,
                F::Priority => G::Priority,
                F::Device => G::Device,
                _ => return None,
            },
        ),
        _ => return None,
    };
    Some(GuiSite {
        member,
        field,
        object: None,
    })
}
