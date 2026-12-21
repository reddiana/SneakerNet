//! 보강: 어느 도구로 수집했든 Maven/Gradle 양쪽이 해석할 수 있도록 부족한 파일을 원격 저장소에서 채운다.
//!
//! - 모든 GAV 의 POM (parent POM, import 된 BOM 은 재귀적으로)
//! - Gradle 모듈 메타데이터(.module) 와 거기에 적힌 같은 디렉토리의 파일(플랫폼 필터 적용)
//! - 대표 아티팩트(jar 등) - Gradle 로 수집하면 빠질 수 있는 Maven 소비자용 파일
//! - 충돌로 탈락한 버전(POM/jar/.module)
//! - repos.json 의 native_hints 에 해당하는 플랫폼별 classifier 파일

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::cache::{Cache, maven_key};
use crate::common::{
    Gav, Platform, Repo, Ticker, file_matches_platforms, glob_match, parallel, sha1_hex, strings, write_atomic,
};
use crate::http::HttpClient;
use crate::pom::{self, Pom, resolve_props};
use crate::stage::Stage;
use crate::{debug, info};

/// POM <packaging> → 대표 아티팩트 확장자 (None 이면 파일 없음)
fn packaging_ext(packaging: &str) -> Option<&'static str> {
    match packaging {
        "jar" | "bundle" | "maven-plugin" | "ejb" | "eclipse-plugin" | "hk2-jar" | "orbit" => Some("jar"),
        "aar" => Some("aar"),
        "war" => Some("war"),
        "zip" => Some("zip"),
        _ => None,
    }
}

/// Gradle 모듈 메타데이터(.module)에 적힌, 같은 디렉토리에 있는 파일 이름 (소스와 문서는 뺀다).
fn module_files(path: &Path) -> Vec<String> {
    let data: Value = std::fs::read(path).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    let list = |v: &Value, key: &str| v.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for variant in list(&data, "variants") {
        let category = variant.get("attributes").and_then(|a| a.get("org.gradle.category")).and_then(Value::as_str);
        if category == Some("documentation") {
            continue;
        }
        for file in list(&variant, "files") {
            let text = |k: &str| file.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            let Some(name) = text("url").or(text("name")).filter(|n| !n.contains(['/', '\\'])) else { continue };
            if !names.iter().any(|n| n == name) && !name.ends_with("-sources.jar") && !name.ends_with("-javadoc.jar") {
                names.push(name.into());
            }
        }
    }
    names
}

#[derive(Default)]
struct State {
    origins: HashMap<String, String>,
    missing: HashSet<String>,
    file_locks: HashMap<String, Arc<Mutex<()>>>, // 같은 파일(공유 parent POM 등)을 두 스레드가 동시에 받지 않도록
    counts: BTreeMap<&'static str, usize>,
    problems: Vec<String>,
    warnings: Vec<String>,
}

pub struct Outcome {
    pub origins: HashMap<String, String>,
    pub counts: BTreeMap<&'static str, usize>, // 종류별로 더한 수
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

pub struct Enricher<'a> {
    root: &'a Path,
    repos: &'a [Repo],
    client: &'a HttpClient,
    platforms: &'a [Platform],
    hints: Vec<Value>,
    cache: &'a Cache,
    missing_tag: String, // 없는 파일 기록은 저장소 목록마다 따로 둔다 (저장소를 더하면 다시 묻는다)
    state: Mutex<State>,
}

impl<'a> Enricher<'a> {
    pub fn new(
        stage: &'a mut Stage, repos: &'a [Repo], client: &'a HttpClient, platforms: &'a [Platform], hints: Option<&Value>,
        cache: &'a Cache,
    ) -> Enricher<'a> {
        let urls: Vec<&str> = repos.iter().map(|r| r.url.as_str()).collect();
        let state = State { origins: std::mem::take(&mut stage.origins), ..Default::default() };
        Enricher {
            root: &stage.root,
            repos,
            client,
            platforms,
            hints: hints.and_then(Value::as_array).cloned().unwrap_or_default(),
            cache,
            missing_tag: sha1_hex(urls.join("\n").as_bytes())[..12].into(),
            state: Mutex::new(state),
        }
    }

    pub fn finish(self) -> Outcome {
        let s = self.state.into_inner().unwrap();
        Outcome { origins: s.origins, counts: s.counts, problems: s.problems, warnings: s.warnings }
    }

    /// 저장소의 체크섬과 다르면 오류. 체크섬 파일이 없으면 통과.
    fn verify_checksum(&self, url: &str, data: &[u8]) -> Result<(), String> {
        let resp = self.client.get(&format!("{url}.sha1")).map_err(|e| e.message)?;
        if resp.status != 200 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&resp.body).to_lowercase();
        let expected = text.split_whitespace().next().unwrap_or("");
        if expected.len() == 40 && expected != sha1_hex(data) {
            return Err(format!("체크섬 불일치: {url}"));
        }
        Ok(())
    }

    /// stage 에 rel 이 없으면 저장소들에서 받아온다. 이미 있거나 받았으면 true.
    pub fn fetch(&self, rel: &str, kind: &'static str) -> bool {
        let dest = self.root.join(rel);
        if dest.exists() {
            return true;
        }
        let lock = {
            let mut s = self.state.lock().unwrap();
            if s.missing.contains(rel) {
                return false;
            }
            s.file_locks.entry(rel.into()).or_default().clone()
        };
        let _guard = lock.lock().unwrap(); // 먼저 잡은 스레드가 받는 동안 기다렸다가 그 결과를 쓴다
        if dest.exists() {
            return true;
        }
        if self.state.lock().unwrap().missing.contains(rel) {
            return false;
        }
        let (repo, errors) = self.download(rel, &dest);
        let mut s = self.state.lock().unwrap();
        if let Some(repo) = repo {
            s.origins.insert(rel.into(), format!("enrich:{}", repo.id));
            *s.counts.entry(kind).or_default() += 1;
            return true;
        }
        s.missing.insert(rel.into());
        if !errors.is_empty() {
            s.warnings.push(format!("{rel}: {}", errors.join("; ")));
        }
        false
    }

    fn download(&self, rel: &str, dest: &Path) -> (Option<&Repo>, Vec<String>) {
        let urls: Vec<(&Repo, String, Option<String>)> = self
            .repos
            .iter()
            .map(|r| {
                let url = format!("{}{rel}", r.url);
                let key = maven_key(&url);
                (r, url, key)
            })
            .collect();
        let remember = urls.first().is_some_and(|u| u.2.is_some());
        let missing = format!("{}/{rel}", self.missing_tag);
        if remember && self.cache.known_missing(&missing) {
            return (None, Vec::new()); // 얼마 전 모든 저장소에 없던 파일 (classifier, .module 등)
        }
        // 전에 받아 둔 것 (어느 저장소의 것이든 먼저 본다)
        let cached = |key: &Option<String>| key.as_ref().is_some_and(|k| self.cache.copy_to("maven", k, dest));
        if let Some((repo, ..)) = urls.iter().find(|(_, _, key)| cached(key)) {
            return (Some(repo), Vec::new());
        }
        let mut errors = Vec::new();
        for (repo, url, key) in &urls {
            let got = self.client.get(url).map_err(|e| e.message).and_then(|r| match r.status {
                200 => self.verify_checksum(url, &r.body).map(|_| Some(r.body)),
                404 => Ok(None),
                code => Err(format!("HTTP {code} {url}")),
            });
            let data = match got {
                Ok(Some(data)) => data,
                Ok(None) => continue,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            if let Err(e) = write_atomic(dest, |tmp| std::fs::write(tmp, &data)) {
                errors.push(format!("{}: {e}", dest.display()));
                continue;
            }
            if let Some(key) = key {
                self.cache.put("maven", key, &data);
            }
            return (Some(repo), errors);
        }
        if remember && errors.is_empty() {
            self.cache.mark_missing(&missing); // 모든 저장소가 404 일 때만 (접속 실패는 기억하지 않는다)
        }
        (None, errors)
    }

    /// parent 까지 따라가며 모은 속성.
    fn props(&self, gav: &Gav, info: &Pom, depth: usize) -> HashMap<String, String> {
        let mut props = HashMap::new();
        if let Some(parent) = info.parent.as_ref().filter(|_| depth < 10) {
            let rel = parent.file("pom");
            if self.fetch(&rel, "pom")
                && let Some(p) = pom::parse_file(&self.root.join(rel))
            {
                props = self.props(parent, &p, depth + 1);
            }
        }
        props.extend(info.props.clone());
        for prefix in ["project.", "pom.", ""] {
            props.insert(format!("{prefix}version"), info.version.clone());
            props.insert(format!("{prefix}groupId"), info.group.clone());
        }
        props.insert("project.artifactId".into(), gav.artifact.clone());
        if let Some(p) = &info.parent {
            props.insert("project.parent.version".into(), p.version.clone());
            props.insert("project.parent.groupId".into(), p.group.clone());
        }
        props
    }

    /// GAV 하나를 채우고, 새로 찾은 parent / BOM 을 돌려준다.
    fn process(&self, gav: &Gav) -> Vec<Gav> {
        let mut found = Vec::new();
        let rel = gav.file("pom");
        let info = if self.fetch(&rel, "pom") {
            pom::parse_file(&self.root.join(&rel))
        } else {
            self.state.lock().unwrap().problems.push(format!("POM 을 찾을 수 없음: {gav}"));
            None
        };
        if let Some(info) = &info {
            found.extend(info.parent.clone());
            let props = if info.imports.is_empty() { HashMap::new() } else { self.props(gav, info, 0) };
            for import in &info.imports {
                let parts: Vec<String> =
                    import.iter().filter_map(|t| resolve_props(t, &props)).filter(|t| !t.is_empty()).collect();
                match &parts[..] {
                    [g, a, v] => found.push(Gav::new(g, a, v)),
                    _ => debug!("BOM import 버전을 해석하지 못함: {} (in {gav})", import.join(":")),
                }
            }
        }
        let module = gav.file("module");
        let has_module = self.fetch(&module, "module");
        if let Some(ext) = packaging_ext(info.as_ref().map(|i| i.packaging.as_str()).unwrap_or("jar")) {
            self.fetch(&gav.file(ext), "artifact");
        }
        if has_module {
            for name in module_files(&self.root.join(&module)) {
                if file_matches_platforms(&name, self.platforms) {
                    self.fetch(&format!("{}/{name}", gav.dir()), "artifact");
                }
            }
        }
        let coord = format!("{}:{}", gav.group, gav.artifact);
        for hint in &self.hints {
            let text = |k: &str| hint.get(k).and_then(Value::as_str);
            if !text("match").is_some_and(|m| glob_match(m, &coord)) {
                continue;
            }
            for p in self.platforms {
                for classifier in strings(hint.get("classifiers").and_then(|c| c.get(&p.key))) {
                    self.fetch(&gav.classified(text("extension").unwrap_or("jar"), &classifier), "native");
                }
            }
        }
        found
    }

    pub fn run(&self, seeds: BTreeSet<Gav>, workers: usize) {
        let ticker = Ticker::new("보강: GAV", 0); // 처리하다 새로 찾은 parent / BOM 이 붙으면 전체 수가 늘어난다
        let mut seen: BTreeSet<Gav> = BTreeSet::new();
        let mut batch: Vec<Gav> = seeds.into_iter().collect();
        while !batch.is_empty() {
            seen.extend(batch.iter().cloned());
            ticker.add(batch.len());
            let found = parallel(&batch, workers, |gav| {
                let found = self.process(gav);
                ticker.step();
                found
            });
            let next: BTreeSet<Gav> = found.into_iter().flatten().filter(|g| !seen.contains(g)).collect();
            batch = next.into_iter().collect();
        }
        info!("{}", ticker.message());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_in_module_metadata() {
        let tmp = crate::common::TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let path = tmp.0.join("x.module");
        let text = r#"{"variants":[{"files":[{"url":"x-1.jar"},{"url":"../evil/x.jar"}]},
            {"attributes":{"org.gradle.category":"documentation"},"files":[{"url":"x-1-sources.jar"}]}]}"#;
        std::fs::write(&path, text).unwrap();
        assert_eq!(module_files(&path), ["x-1.jar"]);
        assert!(module_files(Path::new("nope")).is_empty());
    }
}
