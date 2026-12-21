use super::*;
use donder_model::data::Target;
use donder_project_io::{ROOT, load_documents};
use std::collections::BTreeMap;
use std::sync::Arc;

fn fixture() -> Prepared {
    let setup = r#"
import fx from <fx.donder>;
Project show { format:10,description:none,layout:stage,routes:[] }
Layout stage { description:none,root:[strip],items:[
    Fixture {name:strip,description:none,definition:line,transform:Transform {position:(0m,0m,0m),rotation:(0,0,0),scale:(1,1,1)}}
]}
FixtureDefinition line {description:none,shapes:[
    Shape {name:wire,diameter:0.01m,reverse:false,transform:Transform {position:(0m,0m,0m),rotation:(0,0,0),scale:(1,1,1)},geometry:Line {length:1,count:2}}
]}
Sequence demo {
    description:none,duration:4s,frame_rate:60,audio:none,marks:[],
    layers:[Layer {name:base,description:none,color:#ffffff,enabled:true}],
    clips:[
        Clip {name:auto,description:none,target:strip,placement:Timed {start:0s,duration:1s},
            content:Automation {curve:Curve {points:[(0,0),(1,1)]},bindings:[]}},
        Clip {name:red,description:none,target:strip,placement:Timed {start:2s,duration:1s},
            content:Effect {layer:base,scope:WholeTarget,effect:fx.Red,params:{}}},
        Clip {name:green,description:none,target:strip,placement:Timed {start:2s,duration:1s},
            content:Effect {layer:base,scope:WholeTarget,effect:fx.Green,params:{}}}
    ],
    graph:Graph {nodes:[LayerNode {layer:base,position:(0,0)},RootNode {position:(1,1)}],edges:[Edge {from:layers.base,to:root}]}
}
"#;
    let fx = "effect Red { sample { #ff0000 } }\neffect Green { sample { #00ff00 } }";
    let session = load_documents(&BTreeMap::from([
        (ROOT.into(), setup.into()),
        ("fx.donder".into(), fx.into()),
    ]))
    .unwrap();
    let id = session.find(Target::Sequence, "demo").unwrap();
    crate::prepare(Arc::new(session), id).unwrap()
}

#[test]
fn isolated_clip_rasters_preserve_requested_order_and_use_timed_origin() {
    let prepared = fixture();
    let r = |id| RasterRequest {
        id,
        width: 3,
        height: 2,
    };
    let rasters = sample(&prepared, &[r(3), r(2)], || true).unwrap();
    assert_eq!(rasters[0].rgba, [0, 255, 0, 255].repeat(6));
    assert_eq!(rasters[1].rgba, [255, 0, 0, 255].repeat(6));
    assert!(sample(&prepared, &[r(1)], || true).is_err());
    assert!(sample(&prepared, &[r(2)], || false).is_err());
}
