use super::*;
use donder_model::data::{LayoutItem, RouteStart};
use donder_project_io::{create, load};

fn empty() -> (tempfile::TempDir, ProjectSession) {
    let tmp =
        tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
    let root = tmp.path().join("show");
    create(&root, [255; 3]).unwrap();
    let session = load(&root).unwrap();
    (tmp, session)
}

#[test]
fn oklahoma_saved_show() {
    let (tmp, mut s) = empty();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/oklahoma_house");
    let report = crate::profile(&mut s, &src, &Options::default()).unwrap();
    let geometry = s.project.geometry().unwrap();
    let groups = s
        .project
        .layout()
        .unwrap()
        .items
        .iter()
        .filter(|g| matches!(g, LayoutItem::Group { .. }))
        .count();
    assert_eq!(
        (
            report.fixtures,
            geometry.pixels.len(),
            groups,
            report.controllers,
            report.routes
        ),
        (262, 27053, 63, 33, 292),
        "{report}"
    );
    assert_eq!((report.pixels, report.groups), (27053, 63));
    let first = &geometry.pixels[geometry.targets["penguin"][0][0]];
    assert!((first.position[0].get().unwrap() + 2.245983).abs() < 1e-5);
    let split = report
        .messages
        .iter()
        .filter(|m| m.contains("split universe"))
        .collect::<Vec<_>>();
    assert_eq!(split.len(), 2);
    assert!(split[0].contains("Unnamed_9: split universe 34 at FSEQ 16309"));
    assert!(split[1].contains("Unnamed_10: split universe 40 at FSEQ 18778"));
    assert!(
        report
            .messages
            .iter()
            .any(|s| s.contains("QR Code") && s.contains("unpatched"))
    );
    assert!(
        report
            .messages
            .iter()
            .any(|s| s.contains("Left bushes") && s.contains("Garage bush"))
    );
    s.save().unwrap();
    let reopened = load(tmp.path().join("show")).unwrap();
    assert_eq!(geometry.pixels, reopened.project.geometry().unwrap().pixels);
    check_addresses(&src, &reopened);
}

fn check_addresses(src: &Path, s: &ProjectSession) {
    use donder_model::data::{Declaration, E131Mode, Protocol};
    use std::collections::BTreeMap;
    let file = crate::xml::read(&src.join("xlights_networks.xml")).unwrap();
    let mut expected = BTreeMap::new();
    let mut fseq = 1_i64;
    for device in file.children.iter().filter(|n| n.name == "Controller") {
        for output in device.children.iter().filter(|n| n.name == "network") {
            let width = output.attrs["MaxChannels"].parse::<i64>().unwrap();
            if device.attr("Protocol") == Some("E131") {
                let number = output.attrs["BaudRate"].parse::<i64>().unwrap();
                let address = device.attrs["IP"].clone();
                assert!(expected.insert((address, number), (fseq, width)).is_none());
            }
            fseq += width;
        }
    }
    let mut actual = BTreeMap::new();
    for object in s.project.objects.values() {
        let Declaration::Controller(c) = object.as_ref() else {
            continue;
        };
        let Protocol::E131 {
            mode: E131Mode::Unicast { destination },
            start_universe,
            universes,
            channels,
            fseq_channel: Some(start),
            ..
        } = &c.protocol
        else {
            panic!("unexpected output protocol")
        };
        for index in 0..*universes {
            let key = (destination.clone(), start_universe + index);
            assert!(
                actual
                    .insert(key, (start + index * channels, *channels))
                    .is_none()
            );
        }
    }
    assert_eq!(actual, expected);
    let spans = s.project.settings().unwrap().routes.iter()
        .filter(|r|matches!(&r.target.member, Some(donder_model::data::MemberRef::Name(n)) if n == "poly_line"))
        .map(|r|{
            let Declaration::Controller(c) = s.project.objects[&r.controller.id].as_ref() else { panic!() };
            let Protocol::E131 { start_universe, .. } = &c.protocol else { panic!() };
            let span = r.pixels.as_ref().unwrap();
            assert_eq!(r.start, RouteStart::Next);
            (span.start, span.count, *start_universe)
        }).collect::<Vec<_>>();
    assert_eq!(spans, [(0, 166, 33), (166, 73, 34), (239, 1, 35)]);
}

#[test]
fn short_tail_can_use_padding_before_inactive_outputs() {
    let (tmp, mut s) = empty();
    let src = tmp.path();
    fs_err::write(
        src.join("xlights_networks.xml"),
        r#"<Networks>
        <Controller Protocol="E131" IP="127.0.0.1">
            <network MaxChannels="9" BaudRate="1"/>
            <network MaxChannels="6" BaudRate="2"/>
        </Controller>
        <Controller Protocol="E131" IP="127.0.0.2" ActiveState="Inactive">
            <network MaxChannels="3" BaudRate="3"/>
        </Controller>
        <Controller Protocol="E131" IP="127.0.0.3">
            <network MaxChannels="6" BaudRate="4"/>
            <network MaxChannels="3" BaudRate="5"/>
        </Controller>
    </Networks>"#,
    )
    .unwrap();
    fs_err::write(src.join("xlights_rgbeffects.xml"),r#"<xrgb><models>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="First" StartChannel="1" parm2="5" X2="10"/>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="Last" StartChannel="19" parm2="3" X2="5"/>
    </models></xrgb>"#).unwrap();
    let report = crate::profile(&mut s, src, &Options::default()).unwrap();
    assert_eq!((report.controllers, report.routes), (2, 2), "{report}");
    assert!(!report.messages.iter().any(|m| m.contains("split universe")));
}

#[test]
fn split_overlap_chains_and_numbering_in_old_networks() {
    let (tmp, mut s) = empty();
    let src = tmp.path();
    fs_err::write(
        src.join("xlights_networks.xml"),
        r#"<Networks>
      <network NetworkType="DDP" ComPort="127.0.0.1" MaxChannels="100" BaudRate="1"/>
      <network NetworkType="E131" ComPort="127.0.0.2" MaxChannels="9" BaudRate="5"/>
      <network NetworkType="E131" ComPort="127.0.0.2" MaxChannels="9" BaudRate="6"/>
      <network NetworkType="E131" ComPort="127.0.0.2" MaxChannels="9" BaudRate="7"/>
    </Networks>"#,
    )
    .unwrap();
    fs_err::write(src.join("xlights_rgbeffects.xml"),r#"<xrgb><models>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="First" StringType="GRB Nodes" StartChannel="2:1" parm2="6" X2="10">
          <subModel type="ranges" name="Ends" line0="1,6"/>
          <subModel type="ranges" name="Front" line0="1-3"/>
      </model>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="Ignored" StartChannel="2:1" parm2="1" xyz="1"/>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="Tail" StartChannel="&gt;First:1" parm2="3" X2="5" ModelBrightness="-25"/>
      <model LayoutGroup="Default" DisplayAs="Single Line" name="Loop" StartChannel="&gt;Loop:1" parm2="1"/>
    </models><modelGroups><modelGroup name="Pair" models="First/Front,Tail"/></modelGroups></xrgb>"#).unwrap();
    let report = crate::profile(&mut s, src, &Options::default()).unwrap();
    assert_eq!(
        (report.fixtures, report.controllers, report.routes),
        (5, 1, 5),
        "{report}"
    );
    assert!(report.messages.iter().any(|s| s.contains("xyz")));
    let routes = &s.project.settings().unwrap().routes;
    assert_eq!(routes[0].encoding, Encoding::Rgb { order: (1, 0, 2) });
    assert_eq!(routes[4].brightness, 0.75);
    assert_eq!(routes[4].start, RouteStart::Next);
    assert!(s.project.geometry().unwrap().targets.contains_key("pair"));
}

#[test]
fn tilted_circle_is_an_arc_and_channel_order_survives_reopening() {
    let (tmp, mut s) = empty();
    let src = tmp.path();
    fs_err::write(src.join("xlights_networks.xml"), "<Networks/>").unwrap();
    fs_err::write(src.join("xlights_rgbeffects.xml"),r#"<xrgb>
      <view_objects><view_object DisplayAs="Ruler" X2="9" Units="1" Length="90"/></view_objects>
      <models>
        <model LayoutGroup="Default" DisplayAs="Circle" name="Wheel" parm1="1" parm2="8" StartSide="B" WorldPosX="10" ScaleX="2" RotateX="90"/>
        <model LayoutGroup="Default" DisplayAs="Vert Matrix" name="Grid" parm1="1" parm2="6" parm3="2" StartSide="B" Dir="L"/>
        <model LayoutGroup="Default" DisplayAs="Tree 360" name="Bad Tree" parm1="3" parm2="6" exportFirstStrand="3"/>
        <model LayoutGroup="Default" DisplayAs="Icicles" name="Empty" DropPattern="0,0,0"/>
        <model LayoutGroup="Default" DisplayAs="Poly Line" name="OOB" NumPoints="1000001" PointData="0,0,0"/>
      </models></xrgb>"#).unwrap();
    let report = crate::profile(&mut s, src, &Options::default()).unwrap();
    assert_eq!(
        (report.fixtures, report.controllers, report.routes),
        (2, 0, 0),
        "{report}"
    );
    for missing in ["Bad Tree", "Empty", "OOB"] {
        assert!(
            report
                .messages
                .iter()
                .any(|s| s.contains(missing) && s.contains("omitted"))
        );
    }
    s.save().unwrap();
    let s = load(tmp.path().join("show")).unwrap();
    let geometry = s.project.geometry().unwrap();
    let position = |i: usize| geometry.pixels[i].position.map(|x| x.get().unwrap());
    for (i, expected) in [
        (0, [1., 0., -0.4]),
        (2, [0.2, 0., 0.]),
        (4, [1., 0., 0.4]),
        (6, [1.8, 0., 0.]),
        (8, [-0.1, -0.1, 0.]),
        (11, [0., 0.1, 0.]),
        (13, [0., -0.1, 0.]),
    ] {
        for (a, b) in position(i).into_iter().zip(expected) {
            assert!((a - b).abs() < 2e-6, "pixel {i} got {a} expected {b}");
        }
    }
    let id = s
        .find(donder_model::data::Target::FixtureDefinition, "wheel")
        .unwrap();
    let donder_model::data::Declaration::FixtureDefinition(def) = s.project.objects[&id].as_ref()
    else {
        panic!()
    };
    assert_eq!(def.shapes.len(), 1);
    assert!(matches!(
        def.shapes[0].geometry,
        donder_model::data::Geometry::Arc {
            closed: true,
            count: 8,
            ..
        }
    ));
}

#[test]
fn grid_fold_order_tree_radii_and_sphere_latitudes() {
    let points =
        |attrs: &str| grid::points(&xml::parse(&format!("<model {attrs}/>")).unwrap()).unwrap();
    let rows = points(
        "DisplayAs='Horiz Matrix' NumStrings='2' NodesPerString='6' StrandsPerString='2' StartSide='T' Dir='R'",
    );
    assert_eq!(
        [rows[0], rows[3], rows[6]],
        [
            DVec3::new(1., 1., 0.),
            DVec3::new(-1., 0., 0.),
            DVec3::new(1., -1., 0.)
        ]
    );
    let tree =
        points("DisplayAs='Tree 180' parm1='3' parm2='3' TreeBottomTopRatio='2' TreeRotation='0'");
    assert!(tree[0].distance(DVec3::new(-2.5, -4.5, 0.)) < 1e-9);
    assert!(tree[5].distance(DVec3::new(0., 4.5, 1.25)) < 1e-9);
    let sphere = points(
        "DisplayAs='Sphere' versionNumber='8' parm1='4' parm2='3' StartLatitude='-90' EndLatitude='90'",
    );
    assert_eq!(sphere.len(), 12);
    let (columns, tail) = sphere.as_chunks::<3>();
    assert!(tail.is_empty());
    for col in columns {
        assert!((col[0].y + 4. / 3.6).abs() < 1e-9);
        assert!((col[2].y - 4. / 3.6).abs() < 1e-9);
        assert!((col[1].length() - 4. / 3.6).abs() < 1e-9);
    }
}

#[test]
fn individual_polyline_segments_preserve_shared_endpoints_and_drops() {
    let n=xml::parse("<model DisplayAs='Poly Line' parm2='4' NumPoints='3' PointData='0,0,0,4,0,0,4,4,0' Seg1='2' Seg2='2' Corner1='Trailing Segment' Corner2='Trailing Segment' Corner3='Trailing Segment'/>").unwrap();
    let points = positions(&n).unwrap();
    assert_eq!(
        points,
        [
            DVec3::ZERO,
            DVec3::X * 2.,
            DVec3::X * 4.,
            DVec3::new(4., 2., 0.)
        ]
    );
    let n=xml::parse("<model DisplayAs='Poly Line' parm2='4' NumPoints='2' PointData='0,0,0,4,0,0' DropPattern='2,-2' ModelHeight='0.5'/>").unwrap();
    let points = positions(&n).unwrap();
    assert_eq!(
        points,
        [
            DVec3::ZERO,
            DVec3::Y * (-5.),
            DVec3::X * 2.,
            DVec3::new(2., 5., 0.)
        ]
    );
}
