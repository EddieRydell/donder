//! OutputManager numbers all controller outputs before models resolve
//! their start expressions. Inactive and unsupported devices retain slots.
use super::Node;
use crate::{
    Error,
    setup::{Device, Patch, Setup, Universe},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

struct Output {
    address: String,
    universe: Universe,
    bank: Option<(usize, usize)>,
}

#[derive(Default)]
pub(super) struct Network {
    names: BTreeMap<String, usize>,
    outputs: Vec<Output>,
    total: usize,
}

impl Network {
    pub(super) fn read(n: &Node, setup: &mut Setup) -> Result<Self, Error> {
        let mut result = Self::default();
        let mut devices = Vec::new();
        let mut rest = &n.children[..];
        while let Some((item, tail)) = rest.split_first() {
            rest = tail;
            match item.name.as_str() {
                "Controller" => {
                    let networks = item
                        .children
                        .iter()
                        .filter(|x| x.name == "network")
                        .collect::<Vec<_>>();
                    result.device(item, &networks, setup, &mut devices)?;
                }
                "network" => {
                    let mut old = vec![item];
                    while let Some((next, tail)) = rest.split_first() {
                        if next.name != "network"
                            || next.attr("ComPort") != item.attr("ComPort")
                            || next.attr("NetworkType") != item.attr("NetworkType")
                        {
                            break;
                        }
                        old.push(next);
                        rest = tail;
                    }
                    result.device(item, &old, setup, &mut devices)?;
                }
                _ => {}
            }
        }
        let banks = setup.networks(&devices);
        for output in &mut result.outputs {
            if output.universe.size > 0 {
                output.bank = banks.get(&output.universe.absolute).copied();
            }
        }
        Ok(result)
    }
    // ControllerEthernet::SetProtocol, IP and network output order.
    fn device<'a>(
        &mut self,
        c: &'a Node,
        outputs: &[&Node],
        setup: &mut Setup,
        devices: &mut Vec<Device<'a>>,
    ) -> Result<(), Error> {
        let addr = c.attr("IP").or_else(|| c.attr("ComPort")).unwrap_or("");
        let protocol = c
            .attr("Protocol")
            .or_else(|| c.attr("NetworkType"))
            .unwrap_or("");
        let name = c.attr("Name").unwrap_or(addr);
        if protocol != "Player Only" {
            self.names.insert(name.to_owned(), self.total);
        }
        let (priority, range) = match protocol {
            "E131" | "E1.31" => (
                Some(c.attr("Priority").unwrap_or("100").parse().unwrap_or(0)),
                1..=63999,
            ),
            "ArtNet" | "Art-Net" => (None, 0..=32767),
            _ => (None, 0..=0),
        };
        let mut issue = if !matches!(c.attr("ActiveState"), None | Some("Active")) {
            Some("inactive controller")
        } else if *range.end() == 0 || c.attr("Type").is_some_and(|s| s != "Ethernet") {
            Some("unsupported controller protocol")
        } else if !(addr.parse::<Ipv4Addr>().is_ok() || priority.is_some() && addr == "MULTICAST") {
            Some("invalid IP address")
        } else if priority.is_some_and(|p| !(1..=200).contains(&p)) {
            Some("invalid E1.31 priority")
        } else if outputs.is_empty() {
            Some("no outputs")
        } else {
            None
        };
        let mut seen = BTreeSet::new();
        let mut universes = Vec::new();
        for n in outputs {
            let size = n
                .attr("MaxChannels")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0) as usize;
            let number = n
                .attr("BaudRate")
                .and_then(|v| v.parse().ok())
                .unwrap_or(usize::MAX);
            let count = n
                .attr("NumUniverses")
                .unwrap_or("1")
                .parse::<usize>()
                .ok()
                .filter(|&v| v > 0 && v <= 1_000_000)
                .ok_or_else(|| Error(format!("{name}: invalid output count")))?;
            for i in 0..count {
                let number = number.saturating_add(i);
                if !range.contains(&number)
                    || !seen.insert(number)
                    || !(1..=512).contains(&size)
                    || n.attr("NetworkType").is_some_and(|p| p != protocol)
                {
                    issue.get_or_insert("invalid, mixed or repeated universe");
                }
                universes.push(Universe {
                    number,
                    size,
                    absolute: self.total,
                });
                self.total += size;
                if self.total > u32::MAX as usize || universes.len() > 1_000_000 {
                    return Err(Error(format!("{name}: output address range too large")));
                }
            }
        }
        self.outputs
            .extend(universes.iter().map(|&universe| Output {
                address: addr.to_owned(),
                universe,
                bank: None,
            }));
        if let Some(reason) = issue {
            setup
                .report
                .messages
                .push(format!("{name} omitted: {reason}"));
        } else {
            devices.push(Device {
                name,
                address: addr,
                priority,
                universes,
            });
        }
        Ok(())
    }

    pub(super) fn patch(
        &self,
        start: usize,
        count: usize,
        prototype: &Patch,
    ) -> Option<Vec<Patch>> {
        let mut out = Vec::with_capacity(count);
        let width = prototype.width();
        for i in 0..count {
            let at = start.checked_add(i * width)?;
            let (bank, channel) = self.slot(at)?;
            if self.slot(at.checked_add(width - 1)?)? != (bank, channel + width - 1) {
                return None;
            }
            out.push(Patch {
                bank,
                channel,
                ..prototype.clone()
            });
        }
        Some(out)
    }
    fn slot(&self, at: usize) -> Option<(usize, usize)> {
        let i = self
            .outputs
            .partition_point(|o| o.universe.absolute + o.universe.size <= at);
        let output = self.outputs.get(i)?;
        let (bank, start) = output.bank?;
        Some((bank, start + at - output.universe.absolute))
    }
    // Model::GetNumberFromChannelString. All starts crossing this boundary
    // are converted to zero-based absolute offsets exactly once.
    fn absolute(&self, s: &str) -> Option<usize> {
        let offset = |s: &str| {
            s.trim()
                .parse::<u32>()
                .ok()?
                .checked_sub(1)
                .map(|n| n as usize)
        };
        if let Some(s) = s.strip_prefix('#') {
            let (device, k) = s.rsplit_once(':')?;
            let (address, universe) = device.rsplit_once(':').unwrap_or(("", device));
            let number = universe.parse::<usize>().ok()?;
            let output = self.outputs.iter().find(|o| {
                o.universe.number == number && (address.is_empty() || address == o.address)
            })?;
            output.universe.absolute.checked_add(offset(k)?)
        } else if let Some(s) = s.strip_prefix('!') {
            let (name, k) = s.rsplit_once(':')?;
            self.names.get(name.trim())?.checked_add(offset(k)?)
        } else if let Some((nth, k)) = s.split_once(':') {
            self.outputs
                .get(offset(nth)?)?
                .universe
                .absolute
                .checked_add(offset(k)?)
        } else {
            offset(s)
        }
    }
    pub(super) fn resolve(
        &self,
        name: &str,
        models: &BTreeMap<&str, (&Node, Option<usize>)>,
    ) -> Option<usize> {
        let mut visited = BTreeSet::new();
        let mut name = name;
        let mut relative = 0usize;
        loop {
            if !visited.insert(name) {
                return None;
            }
            let (m, _) = models.get(name)?;
            let s = m.attr("StartChannel").unwrap_or("1").trim();
            if !s.starts_with(['@', '>', '<']) {
                return self.absolute(s)?.checked_add(relative);
            }
            let (base, extra) = s[1..].rsplit_once(':')?;
            name = base.trim();
            let (previous, width) = models.get(name)?;
            if s.starts_with('>') && previous.attr("Controller") == Some("No Controller") {
                return None;
            }
            if !s.starts_with('@') {
                relative = relative.checked_add((*width)?)?;
            }
            relative = relative.checked_add(extra.parse::<usize>().ok()?.checked_sub(1)?)?;
        }
    }
}
