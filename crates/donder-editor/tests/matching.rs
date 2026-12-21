use donder_editor::{
    Workspace,
    dto::SequenceSelection,
    matching::{SequenceClipMatchRequest, SequenceClipParamMatch, SequenceClipTimeMatch},
};
use donder_model::data::{Id, Target};
use donder_project_io::{ROOT, load_documents};
use std::collections::BTreeMap;

fn sequence() -> (Workspace, Id) {
    let source = r#"
import fx from <fx.donder>;
Project p { format:10, description:none, layout:plan, routes:[] }
Layout plan {
  description:none, root:[left,right],
  items:[Group { name:left,description:none,members:[] },Group { name:right,description:none,members:[] }]
}
Sequence demo {
  description:none, duration:8s, frame_rate:100, audio:none, marks:[],
  layers:[Layer { name:base, description:none, color:#ff0000, enabled:true }],
  clips:[
    Clip { name:one,description:none,target:left,placement:Timed { start:1s,duration:1s },
      content:Effect { layer:base,scope:WholeTarget,effect:fx.Glow,params:{ steps:[0,2] } } },
    Clip { name:two,description:none,target:right,placement:Timed { start:1.001s,duration:1s },
      content:Effect { layer:base,scope:WholeTarget,effect:fx.Glow,params:{ steps:[0,3],gain:0.5 } } },
    Clip { name:three,description:none,target:left,placement:Timed { start:1s,duration:2s },
      content:Effect { layer:base,scope:WholeTarget,effect:fx.Glow,params:{ steps:[1,2],gain:0.625 } } },
    Clip { name:four,description:none,target:left,placement:Timed { start:2s,duration:1s },
      content:Effect { layer:base,scope:WholeTarget,effect:fx.Glow,params:{ steps:[1],gain:0.75 } } },
    Clip { name:five,description:none,target:right,placement:Timed { start:2s,duration:2s },
      content:Effect { layer:base,scope:WholeTarget,effect:fx.Flash,params:{} } },
    Clip { name:six,description:none,target:left,placement:Timed { start:1s,duration:1s },
      content:Automation { curve:Curve { points:[(0,0),(1,1)] },bindings:[] } },
    Clip { name:seven,description:none,target:right,placement:Timed { start:2s,duration:1s },
      content:Automation { curve:Curve { points:[(0,0),(1,1)] },bindings:[] } }
  ],
  graph: Graph {
    nodes:[LayerNode { layer:base,position:(0,0) }, RootNode { position:(1,1) }],
    edges:[Edge { from:layers.base,to:root }]
  }
}"#;
    let script = "effect Glow {
  param steps: array<int>;
  param gain: float in 0..1 = 0.5;
  sample { #ff0000 * gain }
}
effect Flash { sample { #ffffff } }";
    let session = load_documents(&BTreeMap::from([
        (ROOT.into(), source.into()),
        ("fx.donder".into(), script.into()),
    ]))
    .unwrap();
    let id = session.find(Target::Sequence, "demo").unwrap();
    (Workspace::new(session), id)
}

fn request(ids: &[usize]) -> SequenceClipMatchRequest {
    SequenceClipMatchRequest {
        ids: ids.to_vec(),
        criteria: Default::default(),
        params: vec![],
    }
}

fn selection(ids: &[usize]) -> SequenceSelection {
    SequenceSelection::Clips { ids: ids.to_vec() }
}

#[test]
fn effect_and_lane_matching_retains_original_selection_in_document_order() {
    let (w, id) = sequence();
    let mut r = request(&[6, 1, 6]);
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2, 3, 4, 6]));
    r.criteria.automations = true;
    assert_eq!(
        w.match_clips(id, &r).unwrap(),
        selection(&[1, 2, 3, 4, 6, 7])
    );
    r.criteria.same_lane = true;
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 3, 4, 6]));
    r.criteria.effect_type = false;
    r.criteria.same_lane = false;
    assert_eq!(
        w.match_clips(id, &r).unwrap(),
        selection(&[1, 2, 3, 4, 5, 6, 7])
    );
    assert_eq!(w.history(), (0, 0));
}

#[test]
fn start_end_and_length_match_inclusive_nanosecond_windows_on_one_seed() {
    let (w, id) = sequence();
    let mut r = request(&[1]);
    r.criteria.start = SequenceClipTimeMatch {
        enabled: true,
        tolerance_seconds: 0.001,
    };
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2, 3]));
    r.criteria.end = r.criteria.start.clone();
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2]));
    r.criteria.end.tolerance_seconds = 0.000999999;
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1]));
    r.criteria.end.enabled = false;
    r.criteria.duration.enabled = true;
    r.ids = vec![3, 4];
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[3, 4]));
}

#[test]
fn implicit_defaults_match_explicit_values_and_array_shapes_are_exact() {
    let (w, id) = sequence();
    let mut r = request(&[1]);
    r.criteria.effect_type = false;
    r.params.push(SequenceClipParamMatch {
        name: "gain".into(),
        tolerance: 0.,
    });
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2]));
    r.params[0].tolerance = 0.125;
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2, 3]));
    r.params[0].tolerance = 1.;
    r.params.push(SequenceClipParamMatch {
        name: "steps".into(),
        tolerance: 1.,
    });
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1, 2, 3]));
    r.params[1].tolerance = 0.99;
    assert_eq!(w.match_clips(id, &r).unwrap(), selection(&[1]));
    r.params[1].tolerance = f64::NAN;
    assert!(w.match_clips(id, &r).is_err());
    assert!(w.match_clips(id, &request(&[0])).is_err());
}
