//! One typed traversal for reading and rewriting references. Layout roots,
//! slices and physical port names have implicit owners in the source syntax.
use super::*;

pub fn references(owner: Id, d: &Declaration) -> Vec<Reference> {
    let mut out = Read(Vec::new());
    out.visit(owner, d);
    out.0
}

/// Visit each reference once against the original declaration. Returning
/// None preserves it. Only clips containing a replacement are made mutable.
pub fn remap(owner: Id, d: &mut Declaration, mut f: impl FnMut(&Reference) -> Option<Link>) {
    let mut write = Write::default();
    for r in references(owner, d) {
        if let Some(link) = f(&r)
            && link != r.link
        {
            if let Member::Clip(name) | Member::Binding(name, _) = &r.site.member {
                write.clips.insert(name.clone());
            }
            write.links.insert(r.site, link);
        }
    }
    if !write.links.is_empty() {
        write.visit(owner, d);
    }
}

struct Read(Vec<Reference>);
impl Read {
    fn link(&mut self, site: Site, kind: Target, link: &Link) {
        self.0.push(Reference {
            site,
            kind,
            link: link.clone(),
        });
    }
    fn local(&mut self, site: Site, kind: Target, owner: Id, name: &str) {
        self.link(
            site,
            kind,
            &Link {
                id: owner,
                member: Some(MemberRef::Name(name.to_owned())),
            },
        );
    }
    fn clip<'a>(&self, c: &'a Arc<Clip>) -> Option<&'a Clip> {
        Some(c)
    }
}

#[derive(Default)]
struct Write {
    links: BTreeMap<Site, Link>,
    clips: BTreeSet<String>,
}
impl Write {
    fn link(&mut self, site: Site, _kind: Target, link: &mut Link) {
        if let Some(new) = self.links.remove(&site) {
            *link = new;
        }
    }
    fn local(&mut self, site: Site, _kind: Target, _owner: Id, name: &mut String) {
        if let Some(Link {
            member: Some(MemberRef::Name(new)),
            ..
        }) = self.links.remove(&site)
        {
            *name = new;
        }
    }
    fn clip<'a>(&self, c: &'a mut Arc<Clip>) -> Option<&'a mut Clip> {
        self.clips.contains(&c.name.0).then(|| Arc::make_mut(c))
    }
}

// Specialize the borrow only. Keep matching exhaustive so that new arms
// require a single decision about the references they introduce.
macro_rules! traversal {
    ($visitor:ident $($m:ident)?) => {
        impl $visitor {
            fn value(&mut self, site:&Site, name:&Name, path:&mut Vec<usize>, value:& $($m)? Value) {
                let at=||site.at(Field::Parameter(name.clone(),path.clone()));
                match value {
                    Value::CurveRef(link)=>self.link(at(),Target::Curve,link),
                    Value::GradientRef(link)=>self.link(at(),Target::Gradient,link),
                    Value::Marks(link)=>self.link(at(),Target::Marks,link),
                    Value::Option(_,fields)=>for (i,(_,v)) in fields.into_iter().enumerate(){
                        path.push(i);
                        self.value(site,name,path,v);
                        path.pop();
                    },
                    Value::Array(values)=>for(i,v) in values.into_iter().enumerate(){
                        path.push(i);
                        self.value(site,name,path,v);
                        path.pop();
                    },
                    Value::None|Value::Integer(_)|Value::Float(_)|Value::Bool(_)|Value::Color(_)
                    |Value::Text(_)|Value::Curve(_)|Value::Gradient(_)|Value::Font(_)|Value::Image(_)=>{}
                }
            }
            fn params(&mut self,site:&Site,params:& $($m)? Params) {
                for (n,v) in params {
                    self.value(site,n,&mut Vec::new(),v);
                }
            }
            fn binding(&mut self,site:&Site,b:& $($m)? Binding) {
                match b {
                    Binding::ClipParam{clip,..}=>self.link(site.at(Field::Binding),Target::Clip,clip),
                    Binding::NodeParam{node,..}=>self.link(site.at(Field::Binding),Target::Node,node),
                }
            }
            fn show(&mut self,owner:Id,clips:& $($m)? [Arc<Clip>],graph:& $($m)? Graph) {
                for c in clips {
                    let Some(c)=self.clip(c) else {continue};
                    let site=Site::member(owner,Member::Clip(c.name.0.clone()));
                    self.link(site.at(Field::Target),Target::Fixture,& $($m)? c.target);
                    match & $($m)? c.content {
                        ClipContent::Effect{effect,layer,params,..}=>{
                            self.link(site.at(Field::Layer),Target::Layer,layer);
                            self.link(site.at(Field::Definition),Target::Effect,effect);
                            self.params(&site,params);
                        }
                        ClipContent::Automation{bindings,..}=>for (i,b) in bindings.into_iter().enumerate() {
                            self.binding(&Site::member(owner,Member::Binding(c.name.0.clone(),i)),& $($m)? b.binding);
                        }
                    }
                }
                for n in & $($m)? graph.nodes {
                    let site=Site::member(owner,Member::Node(members::node(n)));
                    match n {
                        Node::LayerNode{layer,..}=>self.link(site.at(Field::Layer),Target::Layer,layer),
                        Node::OperatorNode{operator,params,..}=>{
                            self.link(site.at(Field::Definition),Target::Operator,operator);
                            self.params(&site,params);
                        }
                        Node::RootNode{..}=>{}
                    }
                }
                for(i,edge) in (& $($m)? graph.edges).into_iter().enumerate(){
                    let site=Site::member(owner,Member::Edge(i));
                    self.link(site.at(Field::From),Target::Node,& $($m)? edge.from);
                    self.link(site.at(Field::To),Target::NodeInput,& $($m)? edge.to);
                }
            }
            fn visit(&mut self,owner:Id,d:& $($m)? Declaration){
                match d {
                    Declaration::Project(p)=>{
                        self.link(Site::object(owner).at(Field::Layout),Target::Layout,& $($m)? p.layout);
                        for(i,r) in (& $($m)? p.routes).into_iter().enumerate(){
                            let site=Site::member(owner,Member::Route(i));
                            self.link(site.at(Field::Target),Target::Fixture,& $($m)? r.target);
                            self.local(site.at(Field::Port),Target::Controller,r.controller.id,& $($m)? r.port);
                            self.link(site.at(Field::Controller),Target::Controller,& $($m)? r.controller);
                        }
                    }
                    Declaration::Layout(l)=>{
                        for(i,name) in (& $($m)? l.root).into_iter().enumerate(){
                            self.local(Site::object(owner).at(Field::Root(i)),Target::Fixture,owner,& $($m)? name.0);
                        }
                        for item in & $($m)? l.items {
                            let site=Site::member(owner,Member::Fixture(members::fixture(item).0.clone()));
                            match item {
                                LayoutItem::Fixture{definition,..}=>self.link(site.at(Field::Definition),Target::FixtureDefinition,definition),
                                LayoutItem::Group{members,..}=>for(i,m) in members.into_iter().enumerate(){
                                    let (crate::data::Member::Name(name)|crate::data::Member::Slice(Slice{fixture:name,..}))=m;
                                    self.local(site.at(Field::Group(i)),Target::Fixture,owner,& $($m)? name.0);
                                }
                            }
                        }
                    }
                    Declaration::Sequence(s)=>self.show(owner,& $($m)? s.clips,& $($m)? s.graph),
                    Declaration::Console(c)=>{
                        self.show(owner,& $($m)? c.clips,& $($m)? c.graph);
                        for(i,a) in (& $($m)? c.always).into_iter().enumerate(){
                            self.link(Site::member(owner,Member::Always(i)).at(Field::Clip),Target::Clip,& $($m)? a.clip);
                        }
                        for(i,e) in (& $($m)? c.events).into_iter().enumerate(){
                            self.link(Site::member(owner,Member::Event(i)).at(Field::Control),Target::Control,& $($m)? e.control);
                            for(j,a) in (& $($m)? e.actions).into_iter().enumerate(){
                                let site=Site::member(owner,Member::Action(i,j));
                                match a {
                                    Action::Mark{into}=>self.link(site.at(Field::Marks),Target::Marks,into),
                                    Action::Set{param,..}=>self.binding(&site,param),
                                    Action::Play{clip,length,..}=>{
                                        self.link(site.at(Field::Clip),Target::Clip,clip);
                                        if let PlayLength::Scaled{by:LengthSource::Axis{control},..}=length {
                                            self.link(site.at(Field::Source),Target::Control,control);
                                        }
                                    }
                                    Action::Start{clip,..}|Action::Stop{clip}|Action::Toggle{clip,..}=>self.link(site.at(Field::Clip),Target::Clip,clip),
                                }
                            }
                        }
                    }
                    Declaration::FixtureDefinition(_)|Declaration::Curve(_)|Declaration::Gradient(_)
                    |Declaration::InputDevice(_)|Declaration::Controller(_)=>{}
                }
            }
        }
    };
}
traversal!(Read);
traversal!(Write mut);
