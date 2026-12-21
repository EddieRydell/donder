//! XML transport shared by both readers. Preserve child order and text,
//! decode standard references and use local names for DataContract prefixes.
use crate::Error;
use quick_xml::{Reader, XmlVersion, events::Event};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Default, Clone)]
pub(crate) struct Node {
    pub name: String,
    pub text: String,
    pub attrs: BTreeMap<String, String>,
    pub children: Vec<Node>,
}

impl Node {
    pub(crate) fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }
    pub(crate) fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.name == name)
    }
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        self.child(name).map(|v| v.text.trim())
    }
    pub(crate) fn descendants(&self) -> impl Iterator<Item = &Self> {
        let mut nodes = self.children.iter().rev().collect::<Vec<_>>();
        std::iter::from_fn(move || {
            let node = nodes.pop()?;
            nodes.extend(node.children.iter().rev());
            Some(node)
        })
    }
}
pub(crate) fn read(path: &Path) -> Result<Node, Error> {
    let bytes = fs_err::read(path)?;
    let source = if let Some(raw) = bytes
        .strip_prefix(&[0xff, 0xfe])
        .or_else(|| bytes.strip_prefix(&[0xfe, 0xff]))
    {
        let (pairs, tail) = raw.as_chunks::<2>();
        if !tail.is_empty() {
            return Err(Error(format!("Truncated UTF-16 in {}", path.display())));
        }
        let decode = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        String::from_utf16(&pairs.iter().copied().map(decode).collect::<Vec<_>>()).map_err(err)?
    } else {
        String::from_utf8(bytes).map_err(err)?
    };
    parse(&source).map_err(|e| Error(format!("{}: {e}", path.display())))
}
fn err(e: impl std::fmt::Display) -> Error {
    Error(e.to_string())
}

pub(crate) fn parse(source: &str) -> Result<Node, Error> {
    let mut reader = Reader::from_str(source.trim_start_matches('\u{feff}'));
    reader.config_mut().expand_empty_elements = true;
    let mut stack = vec![Node::default()];
    loop {
        let current = stack.last_mut().expect("document root");
        match reader.read_event().map_err(err)? {
            Event::Start(tag) => {
                if stack.len() > 512 {
                    return Err(err("XML nesting exceeds 512 levels"));
                }
                let name = tag.local_name().as_ref().to_owned();
                let mut node = Node {
                    name,
                    ..Default::default()
                };
                for attr in tag.attributes() {
                    let a = attr.map_err(err)?;
                    if a.key.as_ref() == "xmlns" || a.key.as_ref().starts_with("xmlns:") {
                        continue;
                    }
                    let key = a.key.local_name().as_ref().to_owned();
                    let value = a
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map_err(err)?
                        .into_owned();
                    if node.attrs.insert(key, value).is_some() {
                        return Err(err("Ambiguous XML attribute"));
                    }
                }
                stack.push(node);
            }
            Event::Text(t) => current.text.push_str(&t.xml10_content()),
            Event::CData(t) => current.text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                if let Some(c) = r.resolve_char_ref().map_err(err)? {
                    current.text.push(c);
                } else {
                    let name = r.xml10_content();
                    current.text.push_str(
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .ok_or_else(|| err(format!("Unknown XML reference &{name};")))?,
                    );
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(err("Unexpected XML closing tag"));
                }
                let node = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(node);
            }
            Event::DocType(_) => {
                return Err(err(
                    "Document type declarations are not allowed in profile data",
                ));
            }
            Event::Empty(_) => return Err(err("Expected expanded XML element")),
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) => {}
            Event::Eof => break,
        }
    }
    if stack.len() != 1 || stack[0].children.len() != 1 || !stack[0].text.trim().is_empty() {
        return Err(err("Expected a single, complete XML document"));
    }
    Ok(stack.pop().unwrap().children.pop().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_names_preserve_order_and_reject_malformed_input() {
        let n = parse(
            "<a xmlns:b='test' b:t='&gt;other:1'><b:x>abc &amp; &#x39;!</b:x><y><z/></y></a>",
        )
        .unwrap();
        assert_eq!(n.attr("t"), Some(">other:1"));
        assert_eq!(n.value("x"), Some("abc & 9!"));
        assert!(n.descendants().map(|x| x.name.as_str()).eq(["x", "y", "z"]));
        for invalid in ["<a>", "<a/><b/>", "<a>&unknown;</a>", "<!DOCTYPE a><a/>"] {
            assert!(parse(invalid).is_err());
        }
    }
}
