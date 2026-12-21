use super::*;
use crate::edit::{Field as F, Member, Site};
use std::net::{Ipv4Addr, SocketAddrV4};

/// One per authored route, in authored order. Offsets and port indices
/// are zero-based. A network controller has one stream across all ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoute {
    pub channel: usize,
    pub port: usize,
    /// Indices in Geometry::pixels, in output wiring order.
    pub pixels: Vec<usize>,
}

pub(super) fn controller(id: Id, c: &Controller) -> Result<(), Problem> {
    let check = |field, valid, message| {
        require(valid, message).map_err(|m| Problem::at(Site::object(id).at(field), m))
    };
    let mut names = BTreeSet::new();
    let (ports, first, count, channels, fseq, limit) = match &c.protocol {
        Protocol::E131 {
            sender_name,
            bind_address,
            mode,
            priority,
            start_universe,
            universes,
            channels,
            fseq_channel,
            ports,
        } => {
            check(
                F::SenderName,
                !sender_name.is_empty() && sender_name.len() <= 63 && !sender_name.contains('\0'),
                "Invalid E1.31 sender name",
            )?;
            check(
                F::Interface,
                bind_address.parse::<Ipv4Addr>().is_ok(),
                "Invalid E1.31 bind address",
            )?;
            if let E131Mode::Unicast { destination } = mode {
                check(
                    F::Destination,
                    destination.parse::<Ipv4Addr>().is_ok(),
                    "Invalid E1.31 destination",
                )?;
            }
            check(
                F::Priority,
                (0..=200).contains(priority),
                "E1.31 priority must be 0 to 200",
            )?;
            check(
                F::UniverseStart,
                *start_universe >= 1,
                "E1.31 universes start at 1",
            )?;
            (
                ports,
                *start_universe,
                *universes,
                *channels,
                *fseq_channel,
                63999,
            )
        }
        Protocol::ArtNet {
            bind_address,
            destination,
            start_universe,
            universes,
            channels,
            fseq_channel,
            ports,
            ..
        } => {
            check(
                F::Interface,
                bind_address.parse::<SocketAddrV4>().is_ok(),
                "Invalid Art-Net bind address",
            )?;
            check(
                F::Destination,
                destination.parse::<SocketAddrV4>().is_ok(),
                "Invalid Art-Net destination",
            )?;
            (
                ports,
                *start_universe,
                *universes,
                *channels,
                *fseq_channel,
                32767,
            )
        }
        Protocol::Donder { device, ports } => {
            check(
                F::Device,
                device.len() == 12
                    && device
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "Invalid Donder device ID",
            )?;
            let mut outputs = BTreeSet::new();
            for (i, p) in ports.iter().enumerate() {
                check(
                    F::PortName(i),
                    !p.name.is_empty() && names.insert(&p.name),
                    "Empty or duplicate port name",
                )?;
                check(
                    F::PortOutput(i),
                    p.output > 0 && outputs.insert(p.output),
                    "Expected unique positive physical output",
                )?;
                check(
                    F::PortChannels(i),
                    p.slots > 0 && u32::try_from(p.slots).is_ok(),
                    "Invalid port capacity",
                )?;
            }
            return Ok(());
        }
    };
    check(
        F::UniverseStart,
        (0..=limit).contains(&first),
        "Invalid start universe",
    )?;
    check(
        F::UniverseCount,
        count > 0 && count <= limit - first + 1,
        "Invalid universe range",
    )?;
    check(
        F::UniverseChannels,
        (1..=512).contains(&channels),
        "Expected 1 to 512 channels",
    )?;
    check(
        F::FseqChannel,
        fseq.is_none_or(|n| n > 0 && n <= u32::MAX as i64 - count * channels + 1),
        "Invalid FSEQ address",
    )?;
    for (i, p) in ports.iter().enumerate() {
        check(
            F::PortName(i),
            !p.name.is_empty() && names.insert(&p.name),
            "Empty or duplicate port name",
        )?;
    }
    Ok(())
}

fn width(encoding: &Encoding) -> Check<usize> {
    let mut order = match encoding {
        Encoding::Rgb { order: (a, b, c) } => vec![*a, *b, *c],
        Encoding::Rgbw {
            order: (a, b, c, d),
        } => vec![*a, *b, *c, *d],
        Encoding::Channels { colors } => {
            require(
                (1..=4).contains(&colors.len()) && !colors.contains(&[0; 3]),
                "Expected 1 to 4 nonblack channel colors",
            )?;
            return Ok(colors.len());
        }
    };
    order.sort_unstable();
    require(
        order.iter().copied().eq(0..order.len() as i64),
        "Invalid channel permutation",
    )?;
    Ok(order.len())
}

fn overlap<T: Copy + Ord>(ranges: &mut [(usize, usize, T)]) -> Option<T> {
    ranges.sort_unstable();
    ranges.windows(2).find(|w| w[0].1 > w[1].0).map(|w| w[1].2)
}

impl Project {
    pub fn routes(&self) -> Result<Vec<ResolvedRoute>, Problem> {
        self.resolved_routes(&self.geometry()?)
    }
    pub(super) fn resolved_routes(&self, geo: &Geometry) -> Result<Vec<ResolvedRoute>, Problem> {
        self.route_limits(geo, &mut None)
    }
    /// A dependent route may only lose pixels from its end. Return the
    /// admissible prefix at the exact point used for admission and packing.
    pub(crate) fn route_limits(
        &self,
        geo: &Geometry,
        limit: &mut Option<(usize, usize)>,
    ) -> Result<Vec<ResolvedRoute>, Problem> {
        let settings = self.settings()?;
        let mut ports = BTreeMap::new();
        let mut fseq = Vec::new();
        for (&id, object) in &self.objects {
            let Declaration::Controller(c) = object.as_ref() else {
                continue;
            };
            controller(id, c)?;
            match &c.protocol {
                Protocol::E131 {
                    universes,
                    channels,
                    ports: p,
                    fseq_channel,
                    ..
                }
                | Protocol::ArtNet {
                    universes,
                    channels,
                    ports: p,
                    fseq_channel,
                    ..
                } => {
                    let capacity = (universes * channels) as usize;
                    if let Some(first) = fseq_channel {
                        let start = *first as usize - 1;
                        fseq.push((start, start + capacity, id));
                    }
                    for (index, port) in p.iter().enumerate() {
                        ports.insert((id, &port.name), (index, None, capacity));
                    }
                }
                Protocol::Donder { ports: p, .. } => {
                    for (index, port) in p.iter().enumerate() {
                        ports.insert((id, &port.name), (index, Some(index), port.slots as usize));
                    }
                }
            }
        }
        if let Some(id) = overlap(&mut fseq) {
            return Err(Problem::at(
                Site::object(id).at(F::FseqChannel),
                "Controllers overlap in FSEQ",
            ));
        }
        let route = |i| Site::member(self.root, Member::Route(i));
        let mut order = Vec::new();
        let mut resolved = Vec::new();
        for (i, r) in settings.routes.iter().enumerate() {
            let err = |field, message: &str| {
                Problem::at(route(i).at(field), format!("Route {}: {message}", i + 1))
            };
            let Some(&(port, stream, capacity)) = ports.get(&(r.controller.id, &r.port)) else {
                return Err(err(F::Port, "Unknown controller or port"));
            };
            if r.controller.member.is_some() {
                return Err(err(F::Controller, "Invalid controller"));
            }
            if !r.gamma.is_finite() || r.gamma <= 0. {
                return Err(err(F::Gamma, "Gamma must be positive"));
            }
            if !(0.0..=1.0).contains(&r.brightness) {
                return Err(err(F::Brightness, "Brightness must be between 0 and 1"));
            }
            let target = member(settings.layout.id, &r.target).map_err(|e| err(F::Target, &e))?;
            let Some(pixels) = geo
                .targets
                .get(target)
                .filter(|_| geo.fixtures.iter().any(|n| n == target))
                .and_then(|m| m.first())
            else {
                *limit = Some((i, 0));
                return Err(err(F::Target, "Expected a fixture"));
            };
            let mut pixels = if let Some(span) = &r.pixels {
                if span.start < 0
                    || span.count <= 0
                    || span.start > pixels.len() as i64 - span.count
                {
                    *limit = Some((i, pixels.len().saturating_sub(span.start as usize)));
                    return Err(err(F::Pixels, "Invalid pixel span"));
                }
                pixels[span.start as usize..(span.start + span.count) as usize].to_vec()
            } else {
                pixels.clone()
            };
            if r.reverse {
                pixels.reverse()
            }
            let size = width(&r.encoding).map_err(|e| err(F::ColorOrder, &e))? * pixels.len();
            order.push(((r.controller.id, stream), port, i, size, capacity));
            resolved.push(ResolvedRoute {
                channel: 0,
                port,
                pixels,
            });
        }
        // Resolve Next in physical port order, keeping authored order within each port.
        order.sort_unstable();
        let mut ranges = BTreeMap::new();
        for (stream, _, i, size, capacity) in order {
            let used: &mut Vec<(usize, usize, usize)> = ranges.entry(stream).or_default();
            let err = || {
                Problem::at(
                    route(i).at(F::FirstChannel),
                    format!("Route {} exceeds output capacity", i + 1),
                )
            };
            let first = match settings.routes[i].start {
                RouteStart::Next => used.last().map_or(0, |r| r.1),
                RouteStart::Channel { channel } => usize::try_from(channel).map_err(|_| err())?,
            };
            let Some(end) = first.checked_add(size).filter(|&end| end <= capacity) else {
                let channels = width(&settings.routes[i].encoding).map_err(|_| err())?;
                *limit = Some((i, capacity.saturating_sub(first) / channels));
                return Err(err());
            };
            resolved[i].channel = first;
            used.push((first, end, i));
        }
        for used in ranges.values_mut() {
            if let Some(i) = overlap(used) {
                return Err(Problem::at(
                    route(i).at(F::FirstChannel),
                    "Overlapping channel assignments",
                ));
            }
        }
        Ok(resolved)
    }
}
