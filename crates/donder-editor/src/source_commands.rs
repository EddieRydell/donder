//! Project source operations shared by local clients and remote tool hosts.
//! Hosts validate the entire candidate before committing it to a working copy.
use camino::Utf8Path;
use donder_project_io::{SharedSources, validate_document_path};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Change {
    Create {
        path: String,
        text: String,
    },
    Replace {
        path: String,
        text: String,
    },
    /// Replace exactly one occurrence of a nonempty string.
    Patch {
        path: String,
        before: String,
        after: String,
    },
}

macro_rules! commands {
    ($( $name:ident ($tool:literal,$description:literal,$read_only:literal) { $($field:ident: $ty:ty),* } ),* $(,)?) => {
        $(
            #[derive(Debug,Deserialize,JsonSchema)]
            #[serde(deny_unknown_fields)]
            pub struct $name { $( $field: $ty ),* }
        )*
        #[derive(Debug)]
        pub enum Command { $( $name($name) ),* }
        impl Command {
            pub fn parse(name:&str,args:&str) -> Result<Self,String>{
                match name {
                    $( $tool => serde_json::from_str(args).map(Self::$name).map_err(|e|e.to_string()), )*
                    _ => Err(format!("Unknown source tool: {name}")),
                }
            }
            pub fn tools() -> Value {
                json!([$( {
                    "name":$tool, "description":$description,
                    "inputSchema":schemars::schema_for!($name),
                    "annotations":{"readOnlyHint":$read_only,"openWorldHint":false,"destructiveHint":!$read_only}
                } ),*])
            }
        }
    }
}

commands! {
    List("list_sources","List Donder documents in the open project and get its revision.",true) {},
    Read("read_source","Read a Donder document starting at a one-based line. Returns up to 200 lines.",true) {path:String,line:Option<usize>},
    Search("search_sources","Find literal text in project sources. Returns up to 100 matching lines.",true) {query:String},
    Edit("edit_sources","Apply a batch of source changes at the specified revision. Patches require exactly one match. The project must pass validation.",false) {revision:String,changes:Vec<Change>},
    Check("check_sources","Check all project documents and report diagnostics.",true) {},
}

/// Content identity for optimistic concurrency, never an authorization token.
pub fn revision(sources: &SharedSources) -> String {
    let mut digest = DefaultHasher::new();
    for (path, text) in sources {
        path.as_str().hash(&mut digest);
        text.hash(&mut digest);
    }
    format!("{:016x}", digest.finish())
}

pub enum Outcome {
    Result(Value),
    Validate(SharedSources),
    Check,
}

impl Command {
    pub fn run(self, sources: &SharedSources) -> Result<Outcome, String> {
        let revision = revision(sources);
        match self {
            Self::List(_) => Ok(Outcome::Result(
                json!({"revision":revision,"paths":sources.keys().map(|p|p.as_str()).collect::<Vec<_>>()}),
            )),
            Self::Read(Read { path, line }) => {
                validate_document_path(&path)?;
                let text = sources
                    .get(Utf8Path::new(&path))
                    .ok_or("Unknown document.")?;
                let line = line.unwrap_or(1);
                let start = line.checked_sub(1).ok_or("Line numbers start at 1.")?;
                let mut lines = text.split_inclusive('\n').skip(start);
                let body = lines.by_ref().take(200).collect::<String>();
                let next = lines.next().map(|_| line + 200);
                Ok(Outcome::Result(
                    json!({"revision":revision,"path":path,"text":body,"next":next}),
                ))
            }
            Self::Search(Search { query }) => {
                if query.is_empty() {
                    return Err("Give a search string.".into());
                }
                let mut matches = Vec::new();
                for (path, text) in sources {
                    for (index, line) in text.lines().enumerate() {
                        if line.contains(&query) {
                            matches.push(json!({"path":path.as_str(),"line":index+1,"text":line.chars().take(500).collect::<String>()}));
                            if matches.len() == 100 {
                                return Ok(Outcome::Result(
                                    json!({"revision":revision,"matches":matches,"limited":true}),
                                ));
                            }
                        }
                    }
                }
                Ok(Outcome::Result(
                    json!({"revision":revision,"matches":matches,"limited":false}),
                ))
            }
            Self::Check(_) => Ok(Outcome::Check),
            Self::Edit(Edit {
                revision: expected,
                changes,
            }) => {
                if expected != revision {
                    return Err("Stale revision. Read the project again.".into());
                }
                if changes.is_empty() {
                    return Err("Give at least one change.".into());
                }
                let mut candidate = sources.clone();
                for change in changes {
                    let path = match &change {
                        Change::Create { path, .. }
                        | Change::Replace { path, .. }
                        | Change::Patch { path, .. } => path.clone(),
                    };
                    validate_document_path(&path)?;
                    if path.split('/').any(|part| {
                        matches!(
                            part.to_ascii_lowercase().as_str(),
                            ".git" | "target" | "node_modules"
                        )
                    }) {
                        return Err(format!("Excluded path: {path}"));
                    }
                    let prior = candidate.get(Utf8Path::new(&path));
                    let updated = match change {
                        Change::Create { text, .. } => {
                            if candidate
                                .keys()
                                .any(|p| p.as_str().eq_ignore_ascii_case(&path))
                            {
                                return Err(format!("Already exists: {path}"));
                            }
                            text
                        }
                        Change::Replace { text, .. } => {
                            prior.ok_or_else(|| format!("Missing: {path}"))?;
                            text
                        }
                        Change::Patch { before, after, .. } => {
                            let old = prior.ok_or_else(|| format!("Missing: {path}"))?;
                            if before.is_empty() || old.match_indices(&before).take(2).count() != 1
                            {
                                return Err(format!("Expected one match in {path}."));
                            }
                            old.replacen(&before, &after, 1)
                        }
                    };
                    candidate.insert(path.into(), Arc::new(updated));
                }
                Ok(Outcome::Validate(candidate))
            }
        }
    }
}
