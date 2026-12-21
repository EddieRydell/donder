//! XmlDataFlowPatchSerializer names the upstream component and output.
//! Trace each active slot back through the filter graph to its element.
use super::{Node, Store, color, curve, entries, id};
use crate::{
    Error,
    setup::{Device, Patch, Setup, Universe},
};
use donder_model::data::Encoding;
use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

pub(super) type Wiring = BTreeMap<String, (Patch, bool)>;

struct Slot {
    bank: usize,
    channel: usize,
    universe: usize,
    color: [u8; 3],
    count: usize,
    mix: bool,
    dimmed: bool,
    brightness: f32,
    gamma: f32,
}

fn fit(node: &Node) -> Option<(f32, f32)> {
    let points = curve(node.child("Curve")?).ok()?;
    let full = points.last()?.1;
    if !(0.0..=1.).contains(&full) {
        return None;
    }
    let (mut xy, mut xx) = (0., 0.);
    for (x, y) in points {
        if x > 0. && x < 1. && y > 0. && full > 0. {
            xy += x.ln() * (y / full).ln();
            xx += x.ln().powi(2);
        }
    }
    Some((full, if xy > 0. && xx > 0. { xy / xx } else { 1. }))
}

struct Filters<'a> {
    inputs: BTreeMap<String, (String, usize)>,
    data: &'a Store<'a>,
    leaves: BTreeSet<String>,
}
impl Filters<'_> {
    fn trace(
        &self,
        output: String,
        bank: usize,
        channel: usize,
        universe: usize,
    ) -> Option<(String, Slot)> {
        let mut slot = Slot {
            bank,
            channel,
            universe,
            color: [255; 3],
            count: 1,
            mix: false,
            dimmed: false,
            brightness: 1.,
            gamma: 1.,
        };
        let mut current = &output;
        let mut seen = BTreeSet::new();
        let mut split = false;
        while seen.insert(current) {
            let (source, index) = self.inputs.get(current)?;
            if self.leaves.contains(source) {
                return (*index == 0).then(|| (source.clone(), slot));
            }
            let data = self.data.get(source)?;
            match data.name.as_str() {
                "ColorBreakdownData" if !split && data.value("_16Bit") != Some("true") => {
                    let items = entries(data, "BreakdownItems");
                    if items.len() > 4 {
                        return None;
                    }
                    slot.count = items.len();
                    slot.color = color(items.get(*index)?.child("Color")?).ok()?;
                    slot.mix = data.value("MixColors") == Some("true");
                    split = true;
                }
                "DimmingCurveData" if *index == 0 => {
                    let (brightness, gamma) = fit(data)?;
                    slot.dimmed = true;
                    slot.brightness *= brightness.powf(slot.gamma);
                    slot.gamma *= gamma;
                }
                _ => return None,
            }
            current = source;
        }
        None
    }
}

fn combine(slots: Vec<Slot>) -> Option<(Patch, bool)> {
    let first = slots.first()?;
    let n = slots.len();
    if n != first.count
        || slots.iter().enumerate().any(|(i, s)| {
            s.bank != first.bank
                || s.universe != first.universe
                || s.channel != first.channel + i
                || s.mix != first.mix
                || s.count != n
        })
    {
        return None;
    }
    let colors = slots.iter().map(|s| s.color).collect::<Vec<_>>();
    let encoding = if first.mix {
        let order = colors
            .iter()
            .map(|rgb| match rgb {
                [255, 0, 0] => 0,
                [0, 255, 0] => 1,
                [0, 0, 255] => 2,
                [255, 255, 255] => 3,
                _ => -1,
            })
            .collect::<Vec<_>>();
        if !(0..n as i64).all(|k| order.contains(&k)) {
            return None;
        }
        match *order.as_slice() {
            [a, b, c] => Encoding::Rgb { order: (a, b, c) },
            [a, b, c, w] => Encoding::Rgbw {
                order: (a, b, c, w),
            },
            _ => return None,
        }
    } else if colors.contains(&[0; 3]) {
        return None;
    } else {
        Encoding::Channels { colors }
    };
    let gamma = slots.iter().map(|s| s.gamma).sum::<f32>() / n as f32;
    let brightness = slots.iter().map(|s| s.brightness).sum::<f32>() / n as f32;
    Some((
        Patch {
            bank: first.bank,
            channel: first.channel,
            encoding,
            gamma,
            brightness,
        },
        slots.iter().any(|s| s.dimmed),
    ))
}

// E131ModuleDataModel and UniverseEntry.Start use zero-based controller
// output offsets. Universes may skip some of the controller's outputs.
fn network(
    data: &Node,
    base: usize,
    count: usize,
) -> Result<(&str, i64, Vec<Universe>), &'static str> {
    if data.name != "E131ModuleDataModel" {
        return Err("not an E1.31 controller");
    }
    if data.value("Blind") == Some("true") {
        return Err("blind output");
    }
    let priority = data
        .value("Priority")
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=200).contains(n))
        .ok_or("invalid E1.31 priority")?;
    let address = if let Some(addr) = data.value("Unicast").filter(|s| !s.is_empty()) {
        addr.parse::<Ipv4Addr>().map_err(|_| "invalid IP address")?;
        addr
    } else if data.value("Multicast").is_some_and(|s| !s.is_empty()) {
        "MULTICAST"
    } else {
        return Err("missing E1.31 address");
    };
    let mut numbers = BTreeSet::new();
    let mut universes = Vec::new();
    for u in entries(data, "Universes")
        .iter()
        .filter(|u| u.value("Active") == Some("true"))
    {
        let field = |key| {
            u.value(key)
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or("invalid E1.31 universe")
        };
        let number = field("Universe")?;
        let size = field("Size")?;
        let start = field("Start")?;
        if !(1..=63999).contains(&number)
            || !numbers.insert(number)
            || !(1..=512).contains(&size)
            || start > count.saturating_sub(size)
            || size > count
        {
            return Err("invalid or repeated universe");
        }
        universes.push(Universe {
            number,
            size,
            absolute: base + start,
        });
    }
    universes.sort_by_key(|u| u.absolute);
    if universes.is_empty() {
        return Err("no active universes");
    }
    if universes
        .windows(2)
        .any(|w| w[0].absolute + w[0].size > w[1].absolute)
    {
        return Err("overlapping universes");
    }
    Ok((address, priority, universes))
}

pub(super) fn load(
    system: &Node,
    store: &Store<'_>,
    disabled: &BTreeSet<String>,
    setup: &mut Setup,
) -> Result<Wiring, Error> {
    let mut filters = Filters {
        inputs: BTreeMap::new(),
        data: store,
        leaves: entries(system, "Channels")
            .iter()
            .map(|n| id(n, "id"))
            .collect(),
    };
    for patch in entries(system, "Patches")
        .iter()
        .filter(|p| p.attr("sourceId").is_some())
    {
        let source = id(patch, "sourceId");
        let index = patch
            .attr("output")
            .unwrap_or("0")
            .parse()
            .map_err(|_| Error("Invalid Vixen patch output".into()))?;
        if filters
            .inputs
            .insert(id(patch, "componentId"), (source, index))
            .is_some()
        {
            return Err(Error("Duplicate Vixen patch".into()));
        }
    }
    let mut slots: BTreeMap<String, Vec<Slot>> = BTreeMap::new();
    let mut absolute = 0;
    let mut devices = Vec::new();
    let mut mappings = Vec::new();
    for controller in entries(system, "Controllers") {
        let name = controller.attr("name").unwrap_or("controller");
        let outputs = entries(controller, "Outputs");
        let base = absolute;
        absolute += outputs.len();
        let setup_data = if disabled.contains(&id(controller, "id")) {
            Err("disabled controller")
        } else {
            store
                .get(&id(controller, "hardwareInstanceId"))
                .ok_or("missing output module")
                .and_then(|data| network(data, base, outputs.len()))
        };
        let (address, priority, universes) = match setup_data {
            Err(issue) => {
                setup
                    .report
                    .messages
                    .push(format!("{name} omitted: {issue}"));
                continue;
            }
            Ok(data) => data,
        };
        devices.push(Device {
            name,
            address,
            priority: Some(priority),
            universes,
        });
        mappings.push((outputs, base));
    }
    let banks = setup.networks(&devices);
    for (device, (outputs, base)) in devices.iter().zip(mappings) {
        for u in &device.universes {
            let (bank, offset) = banks[&u.absolute];
            for i in 0..u.size {
                if let Some((leaf, slot)) = filters.trace(
                    id(&outputs[u.absolute - base + i], "id"),
                    bank,
                    offset + i,
                    u.number,
                ) {
                    slots.entry(leaf).or_default().push(slot);
                }
            }
        }
    }
    Ok(slots
        .into_iter()
        .filter_map(|(leaf, s)| Some((leaf, combine(s)?)))
        .collect())
}
