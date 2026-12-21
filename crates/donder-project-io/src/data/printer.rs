use super::{Document, Kind, Span, Value};
use std::fmt::Write;

pub(crate) fn print(doc: &Document) -> String {
    print_indexed(doc, |_, _| {})
}

pub(crate) fn print_indexed(
    doc: &Document,
    mut record: impl FnMut(usize, Vec<(String, Span)>),
) -> String {
    let mut p = Printer::default();
    for import in &doc.imports {
        write!(p.out, "import {} from ", import.alias).unwrap();
        for (i, path) in import.paths.iter().enumerate() {
            if i != 0 {
                p.out.push_str(", ")
            }
            write!(p.out, "<{path}>").unwrap();
        }
        p.out.push_str(";\n");
    }
    for (i, decl) in doc.declarations.iter().enumerate() {
        if !p.out.is_empty() {
            p.out.push('\n')
        }
        let Kind::Record(ty, fields) = &decl.value.kind else {
            unreachable!("a declaration is a record")
        };
        write!(p.out, "{ty} {} {{", decl.name).unwrap();
        p.fields(fields, 0);
        p.out.push_str("}\n");
        record(i, std::mem::take(&mut p.assets));
    }
    p.out
}

const WIDTH: usize = 100;
#[derive(Default)]
struct Printer {
    out: String,
    line: usize,
    assets: Vec<(String, Span)>,
}

impl Printer {
    fn rewind(&mut self, mark: usize) {
        self.out.truncate(mark);
        while self
            .assets
            .last()
            .is_some_and(|(_, span)| span.start >= mark)
        {
            self.assets.pop();
        }
    }
    fn newline(&mut self, indent: usize) {
        self.out.push('\n');
        self.line = self.out.len();
        self.out.extend(std::iter::repeat_n(' ', indent));
    }
    fn fields(&mut self, fields: &[(String, Value)], indent: usize) {
        for (name, v) in fields {
            self.newline(indent + 2);
            self.out.push_str(name);
            self.out.push_str(": ");
            self.value(&v.kind, indent + 2);
            self.out.push(',');
        }
        self.newline(indent);
    }
    fn items(&mut self, items: &[Value], indent: usize, dense: bool) {
        for (i, item) in items.iter().enumerate() {
            if dense && i > 0 {
                let mark = self.out.len();
                self.out.push(' ');
                if self.flat(&item.kind) {
                    self.out.push(',');
                    continue;
                }
                self.rewind(mark);
            }
            self.newline(indent + 2);
            self.value(&item.kind, indent + 2);
            self.out.push(',');
        }
        self.newline(indent);
    }

    // A flat trial writes into the final buffer. Stop at the first
    // overflow, then expand only that container and try each child.
    fn value(&mut self, v: &Kind, indent: usize) {
        let mark = self.out.len();
        if self.flat(v) {
            return;
        }
        match v {
            Kind::List(items) | Kind::Tuple(items) if !items.is_empty() => {
                self.rewind(mark);
                let list = matches!(v, Kind::List(_));
                self.out.push(if list { '[' } else { '(' });
                self.items(items, indent, list && items.iter().all(|v| dense(&v.kind)));
                self.out.push(if list { ']' } else { ')' });
            }
            Kind::Record(_, fields) | Kind::Map(fields) if !fields.is_empty() => {
                self.rewind(mark);
                if let Kind::Record(name, _) = v {
                    self.out.push_str(name);
                    self.out.push(' ')
                }
                self.out.push('{');
                self.fields(fields, indent);
                self.out.push('}');
            }
            _ => {}
        }
    }
    fn flat(&mut self, value: &Kind) -> bool {
        match value {
            Kind::List(items) | Kind::Tuple(items) => {
                let list = matches!(value, Kind::List(_));
                self.out.push(if list { '[' } else { '(' });
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ")
                    }
                    if !self.flat(&item.kind) {
                        return false;
                    }
                }
                self.out.push(if list { ']' } else { ')' });
            }
            Kind::Record(_, fields) | Kind::Map(fields) => {
                if let Kind::Record(name, _) = value {
                    self.out.push_str(name);
                    if fields.is_empty() {
                        return self.out.len() - self.line < WIDTH;
                    }
                    self.out.push(' ');
                }
                self.out.push('{');
                for (i, (name, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',')
                    }
                    self.out.push(' ');
                    self.out.push_str(name);
                    self.out.push_str(": ");
                    if !self.flat(&v.kind) {
                        return false;
                    }
                }
                if !fields.is_empty() {
                    self.out.push(' ')
                }
                self.out.push('}');
            }
            Kind::Integer(x) => write!(self.out, "{x}").unwrap(),
            Kind::Float(x) => {
                write!(self.out, "{x}").unwrap();
                if x.fract() == 0. {
                    self.out.push_str(".0")
                }
            }
            Kind::Duration(n) => self.units(*n, 9, 's'),
            Kind::Distance(n) => {
                if *n < 0 {
                    self.out.push('-')
                }
                self.units(n.unsigned_abs(), 6, 'm')
            }
            Kind::Color([r, g, b]) => write!(self.out, "#{r:02x}{g:02x}{b:02x}").unwrap(),
            Kind::Bool(v) => self.out.push_str(if *v { "true" } else { "false" }),
            Kind::Path(path) => {
                let start = self.out.len();
                write!(self.out, "<{path}>").unwrap();
                self.assets.push((
                    path.clone(),
                    Span {
                        start,
                        end: self.out.len(),
                    },
                ));
            }
            Kind::None => self.out.push_str("none"),
            Kind::Ref(parts) => {
                for (i, name) in parts.iter().enumerate() {
                    if i > 0 {
                        self.out.push('.')
                    }
                    self.out.push_str(name);
                }
            }
            Kind::Text(s) => {
                self.out.push('"');
                for c in s.chars() {
                    match c {
                        '\n' => self.out.push_str("\\n"),
                        '\t' => self.out.push_str("\\t"),
                        '"' => self.out.push_str("\\\""),
                        '\\' => self.out.push_str("\\\\"),
                        _ => self.out.push(c),
                    }
                }
                self.out.push('"');
            }
        }
        // Every value in expanded form is followed by a comma.
        self.out.len() - self.line < WIDTH
    }
    fn units(&mut self, n: u64, places: u32, unit: char) {
        let scale = 10u64.pow(places);
        write!(self.out, "{}", n / scale).unwrap();
        let remainder = n % scale;
        if remainder != 0 {
            write!(self.out, ".{remainder:0width$}", width = places as usize).unwrap();
            while self.out.ends_with('0') {
                self.out.pop();
            }
        }
        self.out.push(unit)
    }
}

fn dense(v: &Kind) -> bool {
    match v {
        Kind::Integer(_)
        | Kind::Float(_)
        | Kind::Duration(_)
        | Kind::Distance(_)
        | Kind::Color(_)
        | Kind::Bool(_) => true,
        Kind::Tuple(items) => items.iter().all(|v| dense(&v.kind)),
        _ => false,
    }
}
