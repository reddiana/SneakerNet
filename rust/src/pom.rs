//! POM 읽기.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use roxmltree::{Document, Node, ParsingOptions};

use crate::common::Gav;
use crate::entities::ENTITIES;
use crate::{re, warning};

#[derive(Debug)]
pub struct Pom {
    pub group: String,
    pub version: String,
    pub packaging: String,
    pub parent: Option<Gav>,
    pub props: BTreeMap<String, String>,
    pub imports: Vec<[String; 3]>,
}

/// XML 선언이 UTF-8 이 아니라고 하거나 UTF-8 로 읽히지 않으면 Latin-1 로 읽는다.
fn decode(data: &[u8]) -> String {
    let head = String::from_utf8_lossy(&data[..data.len().min(200)]).to_lowercase();
    let latin = head.contains("encoding=\"iso-8859-") || head.contains("encoding='iso-8859-") || head.contains("encoding=\"windows-125");
    match std::str::from_utf8(data) {
        Ok(text) if !latin => text.trim_start_matches('\u{feff}').to_string(),
        _ => data.iter().map(|&b| b as char).collect(),
    }
}

/// 오래된 POM 은 &oslash; 같은 HTML 엔티티를 쓴다 (Maven 은 관대하게 읽는다). 숫자 참조로 바꾸고, 모르는 것은 뺀다.
fn replace_entities(text: &str) -> String {
    re!("&([A-Za-z][A-Za-z0-9]*);")
        .replace_all(text, |c: &regex_lite::Captures| {
            let name = &c[1];
            if ["amp", "lt", "gt", "quot", "apos"].contains(&name) {
                return c[0].to_string();
            }
            ENTITIES.iter().find(|(n, _)| *n == name).map(|(_, code)| format!("&#{code};")).unwrap_or_default()
        })
        .to_string()
}

/// XML 을 읽어 work 에 뿌리 요소를 넘긴다.
pub fn with_xml<T>(data: &[u8], work: impl FnOnce(Node) -> T) -> Result<T, String> {
    let options = || ParsingOptions { allow_dtd: true, ..Default::default() };
    let text = decode(data);
    if let Ok(doc) = Document::parse_with_options(&text, options()) {
        return Ok(work(doc.root_element()));
    }
    let text = replace_entities(&text);
    Document::parse_with_options(&text, options()).map(|doc| work(doc.root_element())).map_err(|e| e.to_string())
}

pub fn child<'a, 'b>(el: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    el.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

pub fn text(el: Node, name: &str) -> String {
    child(el, name).and_then(|c| c.text()).unwrap_or("").trim().to_string()
}

/// `<properties>` 의 이름 → 값
pub fn properties(root: Node) -> BTreeMap<String, String> {
    let all = child(root, "properties").map(|p| p.children().filter(Node::is_element).collect::<Vec<_>>()).unwrap_or_default();
    all.into_iter().map(|c| (c.tag_name().name().to_string(), c.text().unwrap_or("").trim().to_string())).collect()
}

pub fn parse(data: &[u8], name: &str) -> Option<Pom> {
    let read = |root: Node| {
        let parent = child(root, "parent")
            .map(|p| Gav { group: text(p, "groupId"), artifact: text(p, "artifactId"), version: text(p, "version") })
            .filter(|g| !g.group.is_empty() && !g.artifact.is_empty() && !g.version.is_empty());
        let own = |tag: &str, inherited: Option<&String>| {
            Some(text(root, tag)).filter(|t| !t.is_empty()).or(inherited.cloned()).unwrap_or_default()
        };
        let imports = child(root, "dependencyManagement")
            .and_then(|dm| child(dm, "dependencies"))
            .map(|deps| {
                deps.children()
                    .filter(|d| d.is_element() && text(*d, "scope") == "import" && text(*d, "type") == "pom")
                    .map(|d| [text(d, "groupId"), text(d, "artifactId"), text(d, "version")])
                    .collect()
            })
            .unwrap_or_default();
        Pom {
            group: own("groupId", parent.as_ref().map(|p| &p.group)),
            version: own("version", parent.as_ref().map(|p| &p.version)),
            packaging: own("packaging", Some(&"jar".to_string())),
            props: properties(root),
            imports,
            parent,
        }
    };
    with_xml(data, read).inspect_err(|e| warning!("POM 파싱 실패 {name}: {e}")).ok()
}

pub fn parse_file(path: &Path) -> Option<Pom> {
    let shown = path.display().to_string();
    match std::fs::read(path) {
        Ok(data) => parse(&data, &shown),
        Err(e) => {
            warning!("POM 파싱 실패 {shown}: {e}");
            None
        }
    }
}

/// `${이름}` 을 값으로 바꾼다. 끝까지 풀리지 않으면 None.
pub fn resolve_props(text: &str, props: &HashMap<String, String>) -> Option<String> {
    let mut text = text.to_string();
    for _ in 0..6 {
        let new = re!(r"\$\{([^}]+)\}")
            .replace_all(&text, |c: &regex_lite::Captures| props.get(&c[1]).cloned().unwrap_or(c[0].to_string()))
            .to_string();
        if new == text {
            break;
        }
        text = new;
    }
    (!text.contains("${")).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_packaging_and_imports() {
        let pom = br#"<project xmlns="http://maven.apache.org/POM/4.0.0"><parent><groupId>g</groupId><artifactId>p</artifactId>
            <version>1.0</version></parent><artifactId>a</artifactId><packaging>bundle</packaging>
            <properties><bom.version>9.9</bom.version></properties>
            <dependencyManagement><dependencies><dependency><groupId>g</groupId><artifactId>bom</artifactId>
            <version>${bom.version}</version><type>pom</type><scope>import</scope></dependency></dependencies>
            </dependencyManagement></project>"#;
        let p = parse(pom, "").unwrap();
        assert_eq!(p.parent, Some(Gav::new("g", "p", "1.0")));
        assert_eq!((p.group.as_str(), p.version.as_str(), p.packaging.as_str()), ("g", "1.0", "bundle"));
        assert_eq!(p.imports, [["g", "bom", "${bom.version}"].map(String::from)]);
        let props: HashMap<String, String> = p.props.into_iter().collect();
        assert_eq!(resolve_props("${bom.version}", &props), Some("9.9".into()));
        assert_eq!(resolve_props("${nope}", &props), None);
        assert_eq!(parse(b"<project><artifactId>y</artifactId></project>", "").unwrap().packaging, "jar");
    }

    #[test]
    fn old_files() {
        let pom = "<project><groupId>g</groupId><name>Laugst&oslash;l &amp; co &nosuch;</name></project>";
        assert_eq!(parse(pom.as_bytes(), "").unwrap().group, "g");
        let latin = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><project><groupId>g\xe9</groupId></project>";
        assert_eq!(parse(latin, "").unwrap().group, "g\u{e9}");
        assert!(parse(b"<project>", "").is_none());
    }
}
