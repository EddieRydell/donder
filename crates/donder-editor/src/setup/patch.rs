use super::*;
use d::{Encoding, LayoutItem, RouteStart};

dto! {
    struct PatchGuiDocument{controllers:Vec<SetupController>,fixtures:Vec<PatchFixture>,routes:Vec<GuiPixelRoute>,placements:Vec<RoutePlacement>}
    struct PatchFixture{id:usize,name:String,pixel_count:usize}
    struct RoutePlacement{route:usize,place:RoutePlace}
    struct GuiPixelSpan{start:u32,count:u32}
    struct GuiPixelRoute{
        id:usize,fixture:usize,pixels:Option<GuiPixelSpan>,reverse:bool,controller:Reference,port:usize,
        start:GuiRouteStart,encoding:GuiRouteEncoding,gamma:f32,brightness:f32,dither:bool
    }
}
tagged! {
    enum RoutePlace{
        Universes{first_universe:usize,first_channel:usize,last_universe:usize,last_channel:usize},
        Port{port:String,first:usize,last:usize}
    }
    enum GuiRouteStart{Next,Channel{channel:u32}}
    enum GuiRouteEncoding{Rgb{order:[u8;3]},Rgbw{order:[u8;4]},Channels{colors:Vec<String>}}
}

fn place(config: &SetupControllerConfig, port: &str, first: usize, last: usize) -> RoutePlace {
    match config {
        SetupControllerConfig::E131 { universes: u, .. }
        | SetupControllerConfig::ArtNet { universes: u, .. } => {
            let channels = usize::from(u.channels);
            let start = usize::from(u.start);
            RoutePlace::Universes {
                first_universe: start + first / channels,
                first_channel: 1 + first % channels,
                last_universe: start + last / channels,
                last_channel: 1 + last % channels,
            }
        }
        SetupControllerConfig::Donder { .. } => RoutePlace::Port {
            port: port.to_owned(),
            first: first + 1,
            last: last + 1,
        },
    }
}

pub(crate) fn patch(s: &ProjectSession) -> Result<PatchGuiDocument> {
    let p = &s.project;
    let layout = p.layout().map_err(|e| invalid(e.message))?;
    let geo = p.geometry().map_err(|e| invalid(e.message))?;
    let mut fixtures = Vec::new();
    for (i, item) in layout.items.iter().enumerate() {
        if let LayoutItem::Fixture { name, .. } = item {
            let pixels = geo
                .targets
                .get(&name.0)
                .and_then(|m| m.first())
                .ok_or_else(|| invalid("Unknown fixture geometry"))?;
            fixtures.push(PatchFixture {
                id: i + 1,
                name: name.0.clone(),
                pixel_count: pixels.len(),
            });
        }
    }
    let controllers = s
        .documents()
        .flat_map(|(_, doc)| doc.declarations.iter())
        .filter(|id| p.target(**id) == Some(Target::Controller))
        .map(|&id| controller(s, id).map(|d| d.controller))
        .collect::<Result<Vec<_>>>()?;
    let settings = p.settings().map_err(|e| invalid(e.message))?;
    let mut routes = Vec::new();
    let mut placements = Vec::new();
    // The model alone resolves stream order, Next and spans. Convert the
    // resulting zero-based channel interval to human-readable labels.
    for (i, (r, resolved)) in settings
        .routes
        .iter()
        .zip(p.routes().map_err(|e| invalid(e.message))?)
        .enumerate()
    {
        let id = i + 1;
        let fixture = fixtures
            .iter()
            .find(|f| Some(f.name.as_str()) == r.target.name())
            .ok_or_else(|| invalid("Unknown fixture"))?
            .id;
        let controller = reference(s, r.controller.id)?;
        let output = controllers
            .iter()
            .find(|c| c.source_ref == controller)
            .ok_or_else(|| invalid("Unknown controller"))?;
        let (encoding, width) = match &r.encoding {
            Encoding::Rgb { order: (a, b, c) } => (
                GuiRouteEncoding::Rgb {
                    order: [*a as u8, *b as u8, *c as u8],
                },
                3,
            ),
            Encoding::Rgbw {
                order: (a, b, c, d),
            } => (
                GuiRouteEncoding::Rgbw {
                    order: [*a as u8, *b as u8, *c as u8, *d as u8],
                },
                4,
            ),
            Encoding::Channels { colors } => (
                GuiRouteEncoding::Channels {
                    colors: colors.iter().copied().map(hex).collect(),
                },
                colors.len(),
            ),
        };
        let size = width * resolved.pixels.len();
        if size > 0 {
            placements.push(RoutePlacement {
                route: id,
                place: place(
                    &output.config,
                    &r.port,
                    resolved.channel,
                    resolved.channel + size - 1,
                ),
            });
        }
        routes.push(GuiPixelRoute {
            id,
            fixture,
            controller,
            port: resolved.port + 1,
            encoding,
            pixels: r.pixels.as_ref().map(|p| GuiPixelSpan {
                start: p.start as u32,
                count: p.count as u32,
            }),
            reverse: r.reverse,
            gamma: r.gamma,
            brightness: r.brightness,
            dither: r.dither,
            start: match r.start {
                RouteStart::Next => GuiRouteStart::Next,
                RouteStart::Channel { channel } => GuiRouteStart::Channel {
                    channel: channel as u32,
                },
            },
        });
    }
    Ok(PatchGuiDocument {
        controllers,
        fixtures,
        routes,
        placements,
    })
}

pub(crate) fn patch_edit(s: &mut ProjectSession, routes: Vec<GuiPixelRoute>) -> Result<Changes> {
    use donder_model::edit::Field;
    unique_ids(routes.iter().map(|r| r.id))?;
    let mut settings = s
        .project
        .settings()
        .map_err(|e| invalid(e.message))?
        .clone();
    let layout = s.project.layout().map_err(|e| invalid(e.message))?;
    settings.routes = routes
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let site = Site::member(s.project.root, Member::Route(i));
            let Some(LayoutItem::Fixture { name, .. }) =
                layout.items.get(r.fixture.wrapping_sub(1))
            else {
                return Err(rejected(site.at(Field::Target), "Expected fixture"));
            };
            let id = s
                .find_address(&r.controller.path, &r.controller.object_key)
                .ok_or_else(|| rejected(site.at(Field::Controller), "Unknown controller"))?;
            let controller = controller(s, id)
                .map_err(|e| rejected(site.at(Field::Controller), e.to_string()))?
                .controller;
            let port = controller
                .ports
                .get(r.port.wrapping_sub(1))
                .ok_or_else(|| rejected(site.at(Field::Port), "Unknown controller port"))?;
            Ok(d::Route {
                target: link(settings.layout.id, MemberRef::Name(name.0.clone())),
                controller: d::Link { id, member: None },
                port: port.name.clone(),
                reverse: r.reverse,
                gamma: r.gamma,
                brightness: r.brightness,
                dither: r.dither,
                pixels: r.pixels.map(|p| d::PixelSpan {
                    start: p.start.into(),
                    count: p.count.into(),
                }),
                start: match r.start {
                    GuiRouteStart::Next => RouteStart::Next,
                    GuiRouteStart::Channel { channel } => RouteStart::Channel {
                        channel: channel.into(),
                    },
                },
                encoding: match r.encoding {
                    GuiRouteEncoding::Rgb { order: [a, b, c] } => Encoding::Rgb {
                        order: (a.into(), b.into(), c.into()),
                    },
                    GuiRouteEncoding::Rgbw {
                        order: [a, b, c, d],
                    } => Encoding::Rgbw {
                        order: (a.into(), b.into(), c.into(), d.into()),
                    },
                    GuiRouteEncoding::Channels { colors } => Encoding::Channels {
                        colors: colors
                            .iter()
                            .map(|s| color(s))
                            .collect::<Result<_>>()
                            .map_err(|e| rejected(site.at(Field::ColorOrder), e.to_string()))?,
                    },
                },
            })
        })
        .collect::<Result<_>>()?;
    s.apply(&[Edit::Put(
        Site::object(s.project.root),
        Item::Object(Declaration::Project(settings)),
    )])
}
