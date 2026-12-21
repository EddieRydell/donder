use super::*;
use d::{ArtNetMode, E131Mode, Protocol};

dto! {
    struct ControllerGuiDocument{description:Option<String>,controller:SetupController}
    struct SetupController{source_ref:Reference,label:String,config:SetupControllerConfig,ports:Vec<SetupControllerPort>}
    struct SetupControllerPort{id:usize,name:String,description:Option<String>,donder:Option<SetupDonderOutput>}
    struct SetupDonderOutput{output:usize,slot_count:u32}
    struct SetupUniverses{start:u16,count:u16,channels:u16}
}
tagged! {
    enum SetupControllerConfig{
        E131{sender_name:String,bind_address:String,priority:u8,destination:Option<String>,universes:SetupUniverses,fseq_channel:Option<u32>},
        ArtNet{bind_address:String,destination:String,broadcast:bool,universes:SetupUniverses,fseq_channel:Option<u32>},
        Donder{device:String}
    }
}

pub(crate) fn controller(s: &ProjectSession, id: Id) -> Result<ControllerGuiDocument> {
    let Declaration::Controller(c) = s.project.get(id).map_err(|e| invalid(e.message))? else {
        return Err(invalid("Expected controller"));
    };
    let source_ref = reference(s, id)?;
    let network = |ports: &[d::Port]| {
        ports
            .iter()
            .enumerate()
            .map(|(i, p)| SetupControllerPort {
                id: i + 1,
                name: p.name.clone(),
                description: p.description.clone(),
                donder: None,
            })
            .collect::<Vec<_>>()
    };
    let span = |start: i64, count: i64, channels: i64| SetupUniverses {
        start: start as u16,
        count: count as u16,
        channels: channels as u16,
    };
    let (config, ports) = match &c.protocol {
        Protocol::E131 {
            sender_name,
            bind_address,
            priority,
            mode,
            start_universe,
            universes,
            channels,
            fseq_channel,
            ports,
        } => (
            SetupControllerConfig::E131 {
                sender_name: sender_name.clone(),
                bind_address: bind_address.clone(),
                priority: *priority as u8,
                destination: match mode {
                    E131Mode::Multicast => None,
                    E131Mode::Unicast { destination } => Some(destination.clone()),
                },
                universes: span(*start_universe, *universes, *channels),
                fseq_channel: fseq_channel.map(|v| v as u32),
            },
            network(ports),
        ),
        Protocol::ArtNet {
            bind_address,
            destination,
            mode,
            start_universe,
            universes,
            channels,
            fseq_channel,
            ports,
        } => (
            SetupControllerConfig::ArtNet {
                bind_address: bind_address.clone(),
                destination: destination.clone(),
                broadcast: matches!(mode, ArtNetMode::Broadcast),
                universes: span(*start_universe, *universes, *channels),
                fseq_channel: fseq_channel.map(|v| v as u32),
            },
            network(ports),
        ),
        Protocol::Donder { device, ports } => (
            SetupControllerConfig::Donder {
                device: device.clone(),
            },
            ports
                .iter()
                .enumerate()
                .map(|(i, p)| SetupControllerPort {
                    id: i + 1,
                    name: p.name.clone(),
                    description: p.description.clone(),
                    donder: Some(SetupDonderOutput {
                        output: p.output as usize,
                        slot_count: p.slots as u32,
                    }),
                })
                .collect(),
        ),
    };
    Ok(ControllerGuiDocument {
        description: c.description.clone(),
        controller: SetupController {
            label: source_ref.object_key.clone(),
            source_ref,
            config,
            ports,
        },
    })
}

pub(super) fn protocol(
    config: SetupControllerConfig,
    ports: Vec<SetupControllerPort>,
) -> Result<Protocol> {
    unique_ids(ports.iter().map(|p| p.id))?;
    let network = |ports: Vec<SetupControllerPort>| {
        ports
            .into_iter()
            .map(|p| {
                if p.donder.is_some() {
                    return Err(invalid("Network port has a physical output"));
                }
                Ok(d::Port {
                    name: p.name,
                    description: p.description,
                })
            })
            .collect::<Result<Vec<_>>>()
    };
    Ok(match config {
        SetupControllerConfig::E131 {
            sender_name,
            bind_address,
            priority,
            destination,
            universes,
            fseq_channel,
        } => Protocol::E131 {
            sender_name,
            bind_address,
            priority: priority.into(),
            mode: destination.map_or(E131Mode::Multicast, |destination| E131Mode::Unicast {
                destination,
            }),
            start_universe: universes.start.into(),
            universes: universes.count.into(),
            channels: universes.channels.into(),
            fseq_channel: fseq_channel.map(i64::from),
            ports: network(ports)?,
        },
        SetupControllerConfig::ArtNet {
            bind_address,
            destination,
            broadcast,
            universes,
            fseq_channel,
        } => Protocol::ArtNet {
            bind_address,
            destination,
            mode: if broadcast {
                ArtNetMode::Broadcast
            } else {
                ArtNetMode::Unicast
            },
            start_universe: universes.start.into(),
            universes: universes.count.into(),
            channels: universes.channels.into(),
            fseq_channel: fseq_channel.map(i64::from),
            ports: network(ports)?,
        },
        SetupControllerConfig::Donder { device } => Protocol::Donder {
            device,
            ports: ports
                .into_iter()
                .map(|p| {
                    let output = p.donder.ok_or_else(|| invalid("Missing physical output"))?;
                    Ok(d::DonderPort {
                        name: p.name,
                        description: p.description,
                        output: i64::try_from(output.output)
                            .map_err(|_| invalid("Invalid output number"))?,
                        slots: output.slot_count.into(),
                    })
                })
                .collect::<Result<_>>()?,
        },
    })
}

pub(crate) fn controller_edit(
    s: &mut ProjectSession,
    id: Id,
    config: SetupControllerConfig,
    ports: Vec<SetupControllerPort>,
) -> Result<Changes> {
    let old = controller(s, id)?;
    let mut edits = renames(
        id,
        Member::Port,
        old.controller.ports.iter().map(|p| p.name.as_str()),
        ports.iter().map(|p| (p.id, p.name.as_str())),
    );
    let value = d::Controller {
        description: old.description,
        protocol: protocol(config, ports)?,
    };
    edits.push(Edit::Put(
        Site::object(id),
        Item::Object(Declaration::Controller(value)),
    ));
    s.apply(&edits)
}
