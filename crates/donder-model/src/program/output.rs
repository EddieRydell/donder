use super::{Project, color, d, ir};
use crate::Problem;
use donder_values::Number;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Output {
    pub controller: d::Id,
    /// Zero-based stream. Network controllers have one stream.
    pub port: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Controllers(Vec<d::Id>),
    Ports(Vec<Output>),
}
impl Selection {
    /// Project ports in physical output order, independent of declaration order.
    pub fn physical(controller: d::Id, ports: &[d::DonderPort]) -> Result<Self, Problem> {
        let mut sorted = ports.iter().enumerate().collect::<Vec<_>>();
        sorted.sort_by_key(|(_, p)| p.output);
        if sorted.is_empty()
            || sorted
                .iter()
                .enumerate()
                .any(|(i, (_, p))| p.output != i as i64 + 1)
        {
            return Err(Problem::new(
                controller,
                "Number the controller outputs consecutively starting at 1",
            ));
        }
        Ok(Selection::Ports(
            sorted
                .into_iter()
                .map(|(port, _)| Output { controller, port })
                .collect(),
        ))
    }
}
impl Project {
    pub fn outputs(&self, selection: &Selection) -> Result<Vec<(Output, usize)>, Problem> {
        let mut result = Vec::new();
        let mut add = |controller, port: Option<usize>| {
            let d::Declaration::Controller(c) = self.get(controller)? else {
                return Err(Problem::new(controller, "Unknown output controller"));
            };
            let sizes = match &c.protocol {
                d::Protocol::Donder { ports, .. } => {
                    ports.iter().map(|p| p.slots as usize).collect()
                }
                d::Protocol::E131 {
                    channels,
                    universes,
                    ..
                }
                | d::Protocol::ArtNet {
                    channels,
                    universes,
                    ..
                } => vec![(channels * universes) as usize],
            };
            if port.is_some_and(|i| i >= sizes.len()) {
                return Err(Problem::new(controller, "Unknown output port"));
            }
            for (i, size) in sizes.into_iter().enumerate() {
                let pair = (
                    Output {
                        controller,
                        port: i,
                    },
                    size,
                );
                if port.is_none_or(|p| i == p) && !result.contains(&pair) {
                    result.push(pair)
                }
            }
            Ok(())
        };
        match selection {
            Selection::All => {
                for (&id, decl) in &self.objects {
                    if matches!(&**decl, d::Declaration::Controller(_)) {
                        add(id, None)?
                    }
                }
            }
            Selection::Controllers(ids) => {
                for &id in ids {
                    add(id, None)?
                }
            }
            Selection::Ports(list) => {
                for p in list {
                    add(p.controller, Some(p.port))?
                }
            }
        }
        Ok(result)
    }
    pub(super) fn patch(&self, outputs: &[Output]) -> Result<Vec<ir::Route>, Problem> {
        let mut routes = vec![];
        for (r, mapped) in self.settings()?.routes.iter().zip(self.routes()?) {
            let controller = r.controller.id;
            let port = if matches!(
                self.get(controller)?,
                d::Declaration::Controller(d::Controller {
                    protocol: d::Protocol::Donder { .. },
                    ..
                })
            ) {
                mapped.port
            } else {
                0
            };
            let Some(output) = outputs
                .iter()
                .position(|p| *p == Output { controller, port })
            else {
                continue;
            };
            let encoding = match &r.encoding {
                d::Encoding::Rgb { order: (a, b, c) } => {
                    ir::Encoding::Rgb([*a, *b, *c].map(|x| x as u8))
                }
                d::Encoding::Rgbw {
                    order: (a, b, c, w),
                } => ir::Encoding::Rgbw([*a, *b, *c, *w].map(|x| x as u8)),
                d::Encoding::Channels { colors } => {
                    ir::Encoding::Channels(colors.iter().copied().map(color).collect())
                }
            };
            routes.push(ir::Route {
                output,
                encoding,
                pixels: mapped.pixels,
                offset: mapped.channel,
                gamma: Number::new(r.gamma),
                brightness: Number::new(r.brightness),
                dither: r.dither,
            });
        }
        Ok(routes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_order_uses_one_based_output_numbers_and_keeps_authored_indices() {
        let controller = d::Id(42);
        let port = |output: i64| d::DonderPort {
            name: format!("lane{output}"),
            description: None,
            output,
            slots: 90,
        };
        let outputs = Selection::physical(controller, &[port(2), port(3), port(1)]).unwrap();
        assert_eq!(
            outputs,
            Selection::Ports([2, 0, 1].map(|port| Output { controller, port }).to_vec())
        );
        for invalid in [
            vec![],
            vec![port(0)],
            vec![port(1), port(3)],
            vec![port(1), port(1)],
        ] {
            assert_eq!(
                Selection::physical(controller, &invalid).unwrap_err().owner,
                controller
            );
        }
    }
}
