use super::*;
use donder_model::data::{Encoding, LayoutItem, Member, Target};
use donder_project_io::{create, load};

#[test]
fn imports_wiring_in_channel_order_across_boundary_and_keeps_group_slices() {
    let tmp =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    let root = tmp.path().join("show");
    create(&root, [255; 3]).unwrap();
    let data = tmp.path().join("SystemData");
    fs_err::create_dir(&data).unwrap();
    let mut patches = String::new();
    let mut module_data = String::new();
    let mut outputs = String::new();
    let mut leaves = String::new();
    let mut channels = String::new();
    let mut pixels = String::new();
    for i in 0..4 {
        leaves.push_str(&format!("<Node id='n{i}' name='light' channelId='c{i}'/>"));
        channels.push_str(&format!("<Channel id='c{i}' name='p{i}'/>"));
        pixels.push_str(&format!(
            "<PreviewPixel><NodeId>n{}</NodeId></PreviewPixel>",
            3 - i
        ));
        patches.push_str(&format!("<Patch componentId='rgb{i}' sourceId='d{i}'/><Patch componentId='d{i}' sourceId='c{i}'/>"));
        for k in 0..3 {
            outputs.push_str(&format!("<Output id='o{i}-{k}'/>"));
            patches.push_str(&format!(
                "<Patch componentId='o{i}-{k}' sourceId='rgb{i}' output='{k}'/>"
            ));
        }
        module_data.push_str(&format!("<Module moduleInstance='rgb{i}'><ColorBreakdownData><BreakdownItems>
          <ColorBreakdownItem><Color><value>65280</value></Color></ColorBreakdownItem>
          <ColorBreakdownItem><Color><value>16711680</value></Color></ColorBreakdownItem>
          <ColorBreakdownItem><Color><value>255</value></Color></ColorBreakdownItem>
        </BreakdownItems><MixColors>true</MixColors></ColorBreakdownData></Module>
        <Module moduleInstance='d{i}'><DimmingCurveData><Curve><Points>
          <PointPair><X>0</X><Y>0</Y></PointPair><PointPair><X>50</X><Y>20</Y></PointPair><PointPair><X>100</X><Y>80</Y></PointPair>
        </Points></Curve></DimmingCurveData></Module>"));
    }
    let config=format!("<SystemConfig><Nodes><Node name='Row' id='row'>{leaves}</Node>
      <Node name='Ends' id='ends'><Node id='n0' channelId='c0'/><Node id='n3' channelId='c3'/></Node></Nodes>
      <Channels>{channels}</Channels><Controllers>
      <Controller id='other' name='DMX'><Outputs><Output id='skip'/></Outputs></Controller>
      <Controller id='ctl' name='Outside' hardwareInstanceId='e'><Outputs>{outputs}</Outputs></Controller>
      </Controllers><Patches>{patches}</Patches><Previews><Preview name='House' instanceId='p'/></Previews></SystemConfig>");
    let modules=format!("<ModuleStore><ModuleData>{module_data}
      <Module moduleInstance='e'><E131ModuleDataModel><Unicast>192.168.2.2</Unicast><Priority>100</Priority><Universes>
      <UniverseEntry><Active>true</Active><Universe>7</Universe><Start>0</Start><Size>6</Size></UniverseEntry>
      <UniverseEntry><Active>true</Active><Universe>8</Universe><Start>6</Start><Size>6</Size></UniverseEntry>
      </Universes></E131ModuleDataModel></Module>
      <Module moduleInstance='p'><VixenPreviewData><DisplayItems><DisplayItem><Shape type='PreviewLine'>
      <Name>String</Name><Pixels>{pixels}</Pixels><_points><PreviewPoint><X>0</X><Y>2</Y></PreviewPoint><PreviewPoint><X>1</X><Y>2</Y></PreviewPoint></_points>
      </Shape></DisplayItem></DisplayItems></VixenPreviewData></Module>
      <Module><CurveLibraryStaticData><_library><Pair><Key>Ramp</Key><Value><Points><PointPair><X>0</X><Y>0</Y></PointPair><PointPair><X>100</X><Y>70</Y></PointPair></Points></Value></Pair></_library></CurveLibraryStaticData></Module>
      <Module><ColorGradientLibraryStaticData><_library><Pair><Key>Sunset</Key><Value><_colors><ColorPoint><_position>0</_position><_color><_x>41.24</_x><_y>21.26</_y><_z>1.93</_z></_color></ColorPoint></_colors></Value></Pair></_library></ColorGradientLibraryStaticData></Module>
      </ModuleData></ModuleStore>");
    fs_err::write(data.join("SystemConfig.xml"), config).unwrap();
    fs_err::write(data.join("ModuleStore.xml"), modules).unwrap();
    let mut session = load(&root).unwrap();
    let report = crate::profile(&mut session, tmp.path(), &Options::default()).unwrap();
    assert_eq!(
        (report.fixtures, report.controllers, report.routes),
        (1, 1, 1),
        "{report}"
    );
    assert!(report.messages.iter().any(|s| s.contains("fitted")));
    session.save().unwrap();
    let mut session = load(&root).unwrap();
    let r = &session.project.settings().unwrap().routes[0];
    assert_eq!((r.brightness, r.gamma), (0.8, 2.));
    assert_eq!(r.encoding, Encoding::Rgb { order: (1, 0, 2) });
    assert!(session.find(Target::Curve, "ramp").is_some());
    let sunset = session.find(Target::Gradient, "sunset").unwrap();
    assert!(
        matches!(session.project.objects[&sunset].as_ref(),donder_model::data::Declaration::Gradient(g) if g.stops==[(0.,[255,0,0])])
    );
    let layout = session.project.layout().unwrap();
    assert!(
        matches!(&layout.items[0],LayoutItem::Fixture{name,transform,..} if name.0=="row"&&transform.position.0.0==225000)
    );
    assert!(
        matches!(&layout.items[1],LayoutItem::Group{members,..} if matches!(&members[..],[Member::Slice(a),Member::Slice(b)] if (a.start,b.start)==(0,3)))
    );
    assert!(crate::profile(&mut session, tmp.path(), &Options::default()).is_err());
}

#[test]
fn preview_layout_preserves_unrounded_centres_links_rotation_and_child_order() {
    let xy = |name: &str, x: i32, y: i32| format!("<{name}><X>{x}</X><Y>{y}</Y></{name}>");
    let pixels = |start: usize, count: usize| {
        (start..start + count)
            .map(|i| format!("<PreviewPixel><NodeId>N{i}</NodeId></PreviewPixel>"))
            .collect::<String>()
    };
    let shape = |kind: &str, details: &str, lights: usize| {
        let src = format!(
            "<Shape>{details}<Pixels>{}</Pixels></Shape>",
            pixels(0, lights)
        );
        shapes::pixels(&xml::parse(&src).unwrap(), kind)
    };
    let bounds = xy("_topLeft", 0, 0) + &xy("_bottomRight", 20, 10);
    let endpoints = format!("<_points>{}{}</_points>", xy("P", 0, 0), xy("P", 1, 0));
    let line = shape("PreviewLine", &endpoints, 5).unwrap();
    assert_eq!(line[1], ("n1".into(), glam::DVec3::X * 0.25));
    let tilted = shape(
        "PreviewLine",
        &format!("{endpoints}<RotationAngle>90</RotationAngle>"),
        5,
    )
    .unwrap();
    assert!(tilted[0].1.distance(glam::DVec3::new(0.5, 0.5, 0.)) < 1e-9);
    let arch = shape("PreviewArch", &bounds, 5).unwrap();
    assert!(arch[2].1.distance(glam::DVec3::new(10., 0., 0.)) < 1e-9);
    let ellipse = shape("PreviewEllipse", &bounds, 8).unwrap();
    assert!(ellipse[4].1.distance(glam::DVec3::new(0., -5., 0.)) < 1e-9);
    let pairs = (0..2)
        .map(|i| {
            format!(
                "<Shape type='v:PreviewLine'><Pixels>{}</Pixels></Shape>",
                pixels(3 * i, 3)
            )
        })
        .collect::<String>();
    let strings = format!(
        "<_stringCount>2</_stringCount><_lightsPerString>3</_lightsPerString><_strings>{pairs}</_strings>"
    );
    let grid = shape(
        "PreviewPixelGrid",
        &format!("{bounds}{strings}<_stringOrientation>Vertical</_stringOrientation>"),
        0,
    )
    .unwrap();
    assert_eq!(grid[4], ("n4".into(), glam::DVec3::new(20., -5., 0.)));
    let tree=shape("PreviewMegaTree",&format!("{bounds}{strings}<_degrees>180</_degrees><_degreeOffset>0</_degreeOffset><_topHeight>0</_topHeight><_topWidth>0</_topWidth><_baseHeight>0</_baseHeight>"),0).unwrap();
    assert!(tree[0].1.distance(glam::DVec3::new(0., -10., 0.)) < 1e-9);
    assert_eq!(tree[3].1, glam::DVec3::new(20., -10., 0.));
    let custom=shape("PreviewCustomProp","<PropPixels><PreviewPixel><NodeId>X</NodeId><IsHighPrecision>true</IsHighPrecision><Location><x>31</x><y>45</y></Location></PreviewPixel></PropPixels>",0).unwrap();
    assert_eq!(custom[0].1, glam::DVec3::new(31., -45., 0.));
    for (kind, details) in [
        ("PreviewNet", ""),
        ("PreviewFlood", ""),
        ("PreviewMovingHead", ""),
        ("PreviewTriangle", &strings),
        (
            "PreviewLine",
            "<_points><P><X>0</X><Y>0</Y></P><P><X>0</X><Y>0</Y></P></_points>",
        ),
    ] {
        assert!(shape(kind, details, 2).is_err(), "{kind}");
    }
}

#[test]
fn named_preview_omits_unlinked_duplicate_and_unsupported_shapes_with_reasons() {
    let tmp =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    let dir = tmp.path().join("SystemData");
    fs_err::create_dir(&dir).unwrap();
    fs_err::write(dir.join("SystemConfig.xml"),"<SystemConfig><Channels><Channel id='c'/></Channels><Nodes><Node id='a' channelId='c'/></Nodes><Previews><Preview name='Left' instanceId='left'/><Preview name='Right' instanceId='right'/></Previews></SystemConfig>").unwrap();
    let single = |id: &str, name: &str| {
        format!(
            "<DisplayItem><Shape type='PreviewSingle'><Name>{name}</Name><p1><X>2</X><Y>0</Y></p1><Pixels><PreviewPixel><NodeId>{id}</NodeId></PreviewPixel></Pixels></Shape></DisplayItem>"
        )
    };
    let xml = format!(
        "<ModuleStore><Module moduleInstance='right'><VixenPreviewData><DisplayItems>{}{}{}<DisplayItem><Shape type='PreviewFlood'><Name>Flood</Name></Shape></DisplayItem></DisplayItems></VixenPreviewData></Module></ModuleStore>",
        single("a", "First"),
        single("a", "Copy"),
        single("unknown", "Unlinked")
    );
    fs_err::write(dir.join("ModuleStore.xml"), xml).unwrap();
    assert!(
        matches!(read(tmp.path(),&Options::default()),Err(e) if e.to_string().contains("--preview"))
    );
    let profile = read(
        tmp.path(),
        &Options {
            pixel_spacing: None,
            preview: Some("Right".into()),
        },
    )
    .unwrap();
    assert_eq!(profile.setup.fixtures.len(), 1);
    assert_eq!(profile.setup.fixtures[0].name, "first");
    let report = profile.setup.report.to_string();
    for message in [
        "First unpatched",
        "Copy omitted",
        "Unlinked omitted",
        "Flood omitted",
    ] {
        assert!(report.contains(message), "{report}");
    }
}
