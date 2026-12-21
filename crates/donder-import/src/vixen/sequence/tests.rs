use super::*;

#[test]
fn profile_and_timed_import_share_identity_after_save_and_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("profile");
    let system = folder.join("SystemData");
    fs_err::create_dir_all(&system).unwrap();
    fs_err::write(system.join("SystemConfig.xml"),r#"<System>
      <DefaultUpdateInterval>25</DefaultUpdateInterval>
      <Nodes><Node id="1" name="Garden"><Node id="2" channelId="a"/><Node id="3" channelId="b"/></Node></Nodes>
      <Previews><Preview name="demo" instanceId="preview"/></Previews>
    </System>"#).unwrap();
    fs_err::write(
        system.join("ModuleStore.xml"),
        r#"<Modules xmlns:i="http://www.w3.org/2001/XMLSchema-instance">
      <Module moduleInstance="preview"><VixenPreviewData><DisplayItems>
      <DisplayItem><Shape i:type="v:PreviewLine"><Name>Line</Name>
        <_points><Point><X>0</X><Y>0</Y></Point><Point><X>10</X><Y>0</Y></Point></_points>
        <Pixels><Pixel><NodeId>2</NodeId></Pixel><Pixel><NodeId>3</NodeId></Pixel></Pixels>
      </Shape></DisplayItem>
      </DisplayItems></VixenPreviewData></Module>
    </Modules>"#,
    )
    .unwrap();
    let tim = folder.join("test.tim");
    fs_err::write(&tim,"<Sequence><Length>PT1S</Length><Version>9</Version>
      <_dataModels><SpirographData><ModuleInstanceId>A</ModuleInstanceId><Speed>3</Speed></SpirographData></_dataModels>
      <_effectNodeSurrogates><Effect><InstanceId>A</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT1S</TimeSpan><TargetNodes><Target><NodeId>1</NodeId></Target></TargetNodes></Effect></_effectNodeSurrogates>
    </Sequence>").unwrap();
    let root = tmp.path().join("project");
    donder_project_io::create(&root, [100; 3]).unwrap();
    let mut candidate = donder_project_io::load(&root).unwrap();
    let opts = Options::default();
    let setup = crate::profile(&mut candidate, &folder, &opts).unwrap();
    assert_eq!(setup.fixtures, 1, "{setup}");
    candidate.save().unwrap();
    let mut candidate = donder_project_io::load(&root).unwrap();
    let report = crate::vixen_sequence(&mut candidate, &folder, &tim, "timed", &opts).unwrap();
    assert_eq!(report.played, 1, "{report}");
    candidate.save().unwrap();
    let mut saved = donder_project_io::load(&root).unwrap();
    let id = saved.find(Target::Sequence, "timed").unwrap();
    saved.demand(id).unwrap();
    let Declaration::Sequence(s) = saved.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(s.clips[0].target.name(), Some("garden"));
    let ClipContent::Effect { params, .. } = &s.clips[0].content else {
        panic!()
    };
    assert!(params.contains(&(Name("speed".into()), Value::Float(120.))));
}

#[test]
fn time_span_keeps_fractional_ticks_and_rejects_overflow() {
    assert_eq!(
        duration("P1DT2H3M4.0000012S").unwrap(),
        Duration(93784000001200)
    );
    for s in [
        "P",
        "PT",
        "3",
        "PT1.3H",
        "PT2S1M",
        "P99999999999999999D",
        "-PT5M",
    ] {
        assert!(duration(s).is_err(), "{s}")
    }
}

#[test]
fn advanced_strobe_interpolates_duty_at_each_flash() {
    let root = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let mut candidate = donder_project_io::load(root).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(tmp.path(), &tmp.path().join("show.tim"), tmp.path());
    let doc=xml::parse("<Sequence><Length>PT1S</Length><Version>9</Version>
      <_dataModels><StrobeData><ModuleInstanceId>A</ModuleInstanceId><CycleTime>250</CycleTime><StrobeMode>Advanced</StrobeMode>
      <OnTimeCurve><Points><Point><X>0</X><Y>20</Y></Point><Point><X>100</X><Y>100</Y></Point></Points></OnTimeCurve></StrobeData></_dataModels>
      <_effectNodeSurrogates><Effect><InstanceId>A</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT1S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Effect></_effectNodeSurrogates>
    </Sequence>").unwrap();
    let map = BTreeMap::from([("a".into(), "all_outputs".into())]);
    let report = convert(
        &mut candidate,
        &doc,
        &map,
        "flash_test",
        50.,
        &mut files,
        &mapping::Mapping::default(),
    )
    .unwrap();
    assert_eq!(report.played, 1);
    let id = candidate.find(Target::Sequence, "flash_test").unwrap();
    let Declaration::Sequence(s) = candidate.project.get(id).unwrap() else {
        panic!()
    };
    let windows = s
        .clips
        .iter()
        .map(|c| {
            let Placement::Timed { start, duration } = c.placement else {
                panic!()
            };
            (start.micros(), duration.micros())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        windows,
        [
            (0, 50_000),
            (250_000, 100_000),
            (500_000, 150_000),
            (750_000, 200_000)
        ]
    );
}
#[test]
fn grouped_pulses_follow_the_source_node_order_and_keep_the_overlap_in_time() {
    let root = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let mut candidate = donder_project_io::load(root).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(tmp.path(), &tmp.path().join("show.tim"), tmp.path());
    let system = xml::parse(
        r#"<System><Nodes><Node id="a"><Node id="c"/><Node id="b"/></Node></Nodes></System>"#,
    )
    .unwrap();
    let modules = xml::parse("<Modules/>").unwrap();
    let map = BTreeMap::from([
        ("a".into(), "all_outputs".into()),
        ("b".into(), "output_01".into()),
        ("c".into(), "output_02".into()),
    ]);
    let mapping = mapping::Mapping::read(&system, &modules, &map).unwrap();
    let doc=xml::parse("<Sequence><Length>PT1S</Length><Version>3</Version>
    <_dataModels><ChaseData><ModuleInstanceId>A</ModuleInstanceId><DepthOfEffect>1</DepthOfEffect><PulseOverlap>200</PulseOverlap><DefaultLevel>0.2</DefaultLevel></ChaseData></_dataModels>
    <_effectNodeSurrogates><Effect><InstanceId>A</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT1S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Effect></_effectNodeSurrogates>
    </Sequence>").unwrap();
    let report = convert(
        &mut candidate,
        &doc,
        &map,
        "pulse_test",
        50.,
        &mut files,
        &mapping,
    )
    .unwrap();
    assert_eq!(report.played, 1);
    let id = candidate.find(Target::Sequence, "pulse_test").unwrap();
    let Declaration::Sequence(s) = candidate.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(s.clips.len(), 3);
    assert_eq!(s.clips[0].target.name(), Some("all_outputs"));
    assert_eq!(s.clips[1].target.name(), Some("output_02"));
    assert_eq!(s.clips[2].target.name(), Some("output_01"));
    let Placement::Timed { start, duration } = s.clips[2].placement else {
        panic!()
    };
    assert_eq!((start.micros(), duration.micros()), (400_000, 600_000));
}

#[test]
fn joins_settings_targets_marks_layers_and_migrates_old_wipes() {
    let root = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let mut candidate = donder_project_io::load(root).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(tmp.path(), &tmp.path().join("sample.tim"), tmp.path());
    let doc=xml::parse(r#"<Sequence xmlns:i="http://www.w3.org/2001/XMLSchema-instance">
      <Version>6</Version><Length>PT3S</Length>
      <LabeledMarkCollections><Collection><Id>A</Id><Name>Music hits</Name>
        <_marks><Mark><StartTime>PT1.3S</StartTime><Text>Test</Text></Mark></_marks>
      </Collection></LabeledMarkCollections>
      <SequenceLayers><Layers>
        <Layer><Id>two</Id><LayerLevel>10</LayerLevel><LayerName>Upper</LayerName></Layer>
        <Layer><Id>one</Id><LayerLevel>0</LayerLevel><LayerName>Lower</LayerName><Type>Default</Type></Layer>
      </Layers><_effectLayerMap><Pair><Key>b</Key><Value>two</Value></Pair></_effectLayerMap></SequenceLayers>
      <_layerMixingFilterSurrogates><Mixer><LayerReferenceId>two</LayerReferenceId><TypeId>ACE0F097-7982-4EDC-B5DD-8989DCE60E1D</TypeId></Mixer></_layerMixingFilterSurrogates>
      <_dataModels>
        <anyType i:type="v:WipeData"><ModuleInstanceId>B</ModuleInstanceId><Direction>In</Direction><PassCount>2</PassCount><PulsePercent>25</PulsePercent></anyType>
        <anyType i:type="v:SetLevelData"><ModuleInstanceId>C</ModuleInstanceId><level>0.25</level><Other>unknown</Other></anyType>
        <anyType i:type="v:VideoData"><ModuleInstanceId>D</ModuleInstanceId></anyType>
      </_dataModels>
      <_effectNodeSurrogates>
        <Item><InstanceId>C</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT0.5S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Item>
        <Item><InstanceId>b</InstanceId><StartTime>PT1S</StartTime><TimeSpan>PT5S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Item>
        <Item><InstanceId>d</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT1S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Item>
      </_effectNodeSurrogates>
    </Sequence>"#).unwrap();
    let map = BTreeMap::from([("a".into(), "all_outputs".into())]);
    let report = convert(
        &mut candidate,
        &doc,
        &map,
        "vixen_test",
        50.,
        &mut files,
        &mapping::Mapping::default(),
    )
    .unwrap();
    assert_eq!((report.played, report.dropped), (2, 1));
    assert!(report.messages.iter().any(|m| m.contains("Other")));
    let id = candidate.find(Target::Sequence, "vixen_test").unwrap();
    let Declaration::Sequence(s) = candidate.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(s.marks[0].times[0].2.as_deref(), Some("Test"));
    assert_eq!(s.layers[0].name.0, "lower");
    assert!(s.graph.nodes.iter().any(|n|matches!(n,Node::OperatorNode{operator,..} if candidate.project.names[&operator.id]=="Mask")));
    let ClipContent::Effect { params, .. } = &s.clips[0].content else {
        panic!()
    };
    assert_eq!(params, &[(Name("intensity".into()), Value::Float(0.25))]);
    let c = &s.clips[1];
    assert!(matches!(
        c.placement,
        Placement::Timed {
            duration: Duration(2_000_000_000),
            ..
        }
    ));
    let ClipContent::Effect {
        layer,
        effect,
        params,
        ..
    } = &c.content
    else {
        panic!()
    };
    assert_eq!(layer.name(), Some("upper"));
    assert_eq!(candidate.project.names[&effect.id], "RadialWipe");
    assert!(params.contains(&(Name("reverse".into()), Value::Bool(true))));
    assert!(params.contains(&(Name("pulse_width".into()), Value::Float(0.125))));
    candidate.project.validate().unwrap();
}

#[test]
fn missing_and_colliding_media_never_replace_project_files() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(
        profile.path(),
        &profile.path().join("song.tim"),
        project.path(),
    );
    let mut report = Report::default();
    fs_err::create_dir(project.path().join("audio")).unwrap();
    fs_err::write(project.path().join("audio/song.wav"), "existing").unwrap();
    fs_err::write(profile.path().join("Song.wav"), "new").unwrap();
    let path = files
        .asset("audio", "Song.wav", &mut report)
        .unwrap()
        .unwrap();
    assert_eq!(path.0, "audio/song_2.wav");
    assert!(
        files
            .asset("audio", "missing.wav", &mut report)
            .unwrap()
            .is_none()
    );
    files.copy().unwrap();
    assert_eq!(
        fs_err::read_to_string(project.path().join(path.0)).unwrap(),
        "new"
    );
    assert_eq!(
        fs_err::read_to_string(project.path().join("audio/song.wav")).unwrap(),
        "existing"
    );
}

#[test]
fn all_library_ports_produce_typed_applications_and_speed_converts_per_profile() {
    let root = FilePath::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/starter");
    let mut candidate = donder_project_io::load(root).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(tmp.path(), &tmp.path().join("show.tim"), tmp.path());
    let mut data = String::new();
    let mut timings = String::new();
    let names = [
        "SetLevel",
        "Alternating",
        "Strobe",
        "Candle",
        "Twinkle",
        "Dissolve",
        "PinWheel",
        "Butterfly",
        "ColorWash",
        "Plasma",
        "Bars",
        "Border",
        "Spiral",
        "Shockwave",
        "Garlands",
        "Curtain",
        "Spirograph",
        "Fire",
        "Fireworks",
        "Meteors",
        "Snowflakes",
        "SnowStorm",
        "Pulse",
        "Chase",
        "Spin",
        "Wipe",
        "Text",
        "CountDown",
        "Picture",
        "Glediator",
        "VUMeter",
        "VerticalMeter",
        "Waveform",
        "LipSync",
        "Ball",
        "Shapes",
    ];
    for (id, effect) in names.iter().enumerate() {
        let extra = match *effect {
            "SetLevel" => "<level>0.2</level><color><R>128</R><G>50</G><B>80</B></color>",
            "Text" => "<Text><string>One</string><string>Two</string></Text>",
            "PinWheel" => "<Speed>10</Speed><MovementType>Speed</MovementType>",
            "Spirograph" => "<Speed>4</Speed>",
            "Bars" => {
                "<LevelCurve><Points><P><X>0</X><Y>100</Y></P><P><X>100</X><Y>0</Y></P></Points></LevelCurve>"
            }
            _ => "",
        };
        data.push_str(&format!(
            "<{effect}Data><ModuleInstanceId>{id}</ModuleInstanceId>{extra}</{effect}Data>"
        ));
        timings.push_str(&format!("<Effect><InstanceId>{id}</InstanceId><StartTime>PT0S</StartTime><TimeSpan>PT1S</TimeSpan><TargetNodes><Target><NodeId>A</NodeId></Target></TargetNodes></Effect>"));
    }
    let doc=xml::parse(&format!("<Sequence><Length>PT2S</Length><Version>9</Version><_dataModels>{data}</_dataModels><_effectNodeSurrogates>{timings}</_effectNodeSurrogates></Sequence>")).unwrap();
    let map = BTreeMap::from([("a".into(), "output_01".into())]);
    let system=xml::parse(r#"<System><Nodes><Node id="a"><Properties><Property instanceId="face"/></Properties></Node></Nodes></System>"#).unwrap();
    let modules=xml::parse(r#"<Modules><Module moduleInstance="face"><FaceData><FaceComponents><Pair><Key>Outlines</Key><Value>true</Value></Pair></FaceComponents><DefaultColor><R>1</R><G>2</G><B>3</B></DefaultColor></FaceData></Module></Modules>"#).unwrap();
    let mapping = mapping::Mapping::read(&system, &modules, &map).unwrap();
    let report = convert(
        &mut candidate,
        &doc,
        &map,
        "ports",
        25.,
        &mut files,
        &mapping,
    )
    .unwrap();
    assert_eq!(report.played, names.len(), "{report}");
    let id = candidate.find(Target::Sequence, "ports").unwrap();
    let Declaration::Sequence(s) = candidate.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(s.clips.len(), names.len() + 1);
    let value = |effect_name: &str, name: &str| {
        let clip=s.clips.iter().find(|c|matches!(&c.content,ClipContent::Effect{effect,..} if candidate.project.names[&effect.id]==effect_name)).unwrap();
        let ClipContent::Effect { params, .. } = &clip.content else {
            panic!()
        };
        &params.iter().find(|(n, _)| n.0 == name).unwrap().1
    };
    assert_eq!(
        value("SetLevel", "light_color"),
        &Value::Color([128, 50, 80])
    );
    assert_eq!(value("Spirograph", "speed"), &Value::Float(160.));
    assert_eq!(value("Pinwheel", "speed"), &Value::Float(118.));
    assert_eq!(
        value("Bars", "intensity"),
        &Value::Curve(InlineCurve::Curve {
            points: vec![(0., 1.), (1., 0.)]
        })
    );
    candidate.project.validate().unwrap();
}

#[test]
fn glediator_frames_become_an_animated_picture() {
    use image::AnimationDecoder;
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut files = assets::Files::new(
        profile.path(),
        &profile.path().join("test.tim"),
        project.path(),
    );
    let mut report = Report::default();
    fs_err::write(
        profile.path().join("test.gled"),
        [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
    )
    .unwrap();
    let grid = assets::Grid {
        width: 2,
        height: 1,
        interval_ms: 50,
    };
    let path = files
        .stage("images", "test.gled", &mut report, Some(grid))
        .unwrap()
        .unwrap();
    files.copy().unwrap();
    let gif = fs_err::File::open(project.path().join(path.0)).unwrap();
    let frames = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(gif))
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].buffer().get_pixel(1, 0).0, [0, 255, 0, 255]);
    assert_eq!(frames[1].buffer().get_pixel(0, 0).0, [0, 0, 255, 255]);
}
