//! ePub 2 and 3 metadata.

use crate::text::{clean, push_unique};
use crate::xml::{self, attr, local, Event};
use crate::zip::Archive;
use crate::Meta;
use std::path::Path;

pub fn read(path: &Path) -> Result<Meta, String> {
    let zip = Archive::open(path)?;
    let opf = match zip.read("META-INF/container.xml") {
        Ok(c) => rootfile(&xml::decode(&c)),
        Err(_) => None,
    };
    let opf = opf
        .or_else(|| zip.find(|n| n.to_ascii_lowercase().ends_with(".opf")).map(str::to_owned))
        .ok_or("no package document")?;
    let data = zip.read(&opf).or_else(|e| zip.read(&percent_decode(&opf)).map_err(|_| e))?;
    Ok(parse_opf(&xml::decode(&data)))
}

fn rootfile(container: &str) -> Option<String> {
    let mut first = None;
    for ev in xml::Reader::new(container) {
        let Event::Start { name, attrs, .. } = ev else { continue };
        if local(&name) != "rootfile" {
            continue;
        }
        let Some(p) = attr(&attrs, "full-path") else { continue };
        let p = p.trim_start_matches('/').to_owned();
        if attr(&attrs, "media-type") == Some("application/oebps-package+xml") {
            return Some(p);
        }
        first.get_or_insert(p);
    }
    first
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                o.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        attr(&self.attrs, name)
    }
}

/// The leaf elements of <metadata> with their text.
fn metadata_elements(opf: &str) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    let mut inside = false;
    let mut open: Option<(Element, u32)> = None;
    for ev in xml::Reader::new(opf) {
        match ev {
            Event::Start { name, attrs, empty } => {
                let l = local(&name).to_ascii_lowercase();
                if let Some((_, depth)) = &mut open {
                    // Markup inside a value: keep its text.
                    if !empty {
                        *depth += 1;
                    }
                } else if l == "metadata" {
                    inside = true;
                } else if inside && !matches!(l.as_str(), "dc-metadata" | "x-metadata") {
                    let e = Element { name: l, attrs, text: String::new() };
                    if empty {
                        out.push(e);
                    } else {
                        open = Some((e, 0));
                    }
                }
            }
            Event::Text(t) => {
                if let Some((e, _)) = &mut open {
                    e.text.push_str(&t);
                }
            }
            Event::End(name) => match open.take() {
                Some((e, 0)) => out.push(e),
                Some((e, d)) => open = Some((e, d - 1)),
                None if local(&name).eq_ignore_ascii_case("metadata") => break,
                None => {}
            },
        }
    }
    out
}

fn parse_opf(opf: &str) -> Meta {
    let els = metadata_elements(opf);
    // EPUB 3: <meta refines="#id" property="prop">value</meta>
    let refined = |e: &Element, prop: &str| -> Option<String> {
        let id = e.attr("id")?;
        els.iter()
            .find(|m| {
                m.name == "meta"
                    && m.attr("property") == Some(prop)
                    && m.attr("refines").and_then(|r| r.strip_prefix('#')) == Some(id)
            })
            .and_then(|m| clean(&m.text))
    };
    let named = |n: &'static str| els.iter().filter(move |e| e.name == n);

    let title = named("title")
        .find(|e| refined(e, "title-type").as_deref() == Some("main"))
        .and_then(|e| clean(&e.text))
        .or_else(|| named("title").find_map(|e| clean(&e.text)));

    // Prefer real authors over illustrators, translators and the like.
    let (mut authors, mut everyone) = (Vec::new(), Vec::new());
    for e in named("creator") {
        let role = e
            .attrs
            .iter()
            .find(|(k, _)| local(k) == "role")
            .map(|(_, v)| v.clone())
            .or_else(|| refined(e, "role"));
        push_unique(&mut everyone, &e.text);
        if role.is_none_or(|r| r.trim().is_empty() || r.trim().eq_ignore_ascii_case("aut")) {
            push_unique(&mut authors, &e.text);
        }
    }
    if authors.is_empty() {
        authors = everyone;
    }

    let publisher = named("publisher").find_map(|e| clean(&e.text));
    let mut categories = Vec::new();
    for e in named("subject") {
        push_unique(&mut categories, &e.text);
    }
    Meta { title, authors, publisher, categories, note: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epub2() {
        let m = parse_opf(
            r#"<package><metadata xmlns:opf="x"><dc-metadata>
            <dc:title>A &amp; B</dc:title>
            <dc:creator opf:role="ill">Artist</dc:creator>
            <dc:creator opf:role="aut">Jane  Doe</dc:creator>
            <dc:publisher>Pub</dc:publisher>
            <dc:subject>X</dc:subject><dc:subject>Y</dc:subject><dc:subject>X</dc:subject>
            <dc:description/></dc-metadata></metadata>
            <manifest><title>no</title></manifest></package>"#,
        );
        assert_eq!(m.title.as_deref(), Some("A & B"));
        assert_eq!(m.authors, ["Jane Doe"]);
        assert_eq!(m.publisher.as_deref(), Some("Pub"));
        assert_eq!(m.categories, ["X", "Y"]);
    }

    #[test]
    fn epub3_refinements() {
        let m = parse_opf(
            r##"<metadata><dc:title id="s">Sub</dc:title><dc:title id="t">Main</dc:title>
            <meta refines="#t" property="title-type">main</meta>
            <dc:creator id="c">Tr</dc:creator><meta refines="#c" property="role">trl</meta>
            <dc:creator>Au</dc:creator></metadata>"##,
        );
        assert_eq!(m.title.as_deref(), Some("Main"));
        assert_eq!(m.authors, ["Au"]);
    }

    #[test]
    fn container() {
        assert_eq!(
            rootfile("<container><rootfiles><rootfile full-path='x.pdf' media-type='application/pdf'/><rootfile full-path='O/c.opf' media-type='application/oebps-package+xml'/></rootfiles></container>"),
            Some("O/c.opf".into())
        );
        assert_eq!(percent_decode("a%20b%"), "a b%");
    }
}
