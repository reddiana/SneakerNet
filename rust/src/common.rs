//! 수집에서 함께 쓰는 것: 좌표, 설정(repos.json), 플랫폼, 파일 규칙, 진행 표시, 병렬 실행.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use regex_lite::Regex;
use serde_json::Value;
use sha1::Digest;

use crate::upload::repr;
use crate::{Error, info};

/// 플러그인 해석은 수집과 검증이 같은 버전으로 해야 한다 (verify 도 이것을 쓴다).
pub const DEPENDENCY_PLUGIN: &str = "org.apache.maven.plugins:maven-dependency-plugin:3.8.1";

/// 정규식은 처음 쓸 때 한 번만 만든다.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::OnceLock<regex_lite::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex_lite::Regex::new($pattern).unwrap())
    }};
}

pub fn io_error(path: &Path) -> impl Fn(std::io::Error) -> Error {
    move |e| Error::new(format!("파일을 다루지 못했습니다: {}: {e}", path.display()))
}

pub fn write(path: &Path, text: impl AsRef<[u8]>) -> Result<(), Error> {
    std::fs::write(path, text).map_err(io_error(path))
}

pub fn make_dir(path: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(path).map_err(io_error(path))
}

pub fn copy(from: &Path, to: &Path) -> Result<(), Error> {
    std::fs::copy(from, to).map(|_| ()).map_err(io_error(from))
}

pub fn remove_dir(path: &Path) -> Result<(), Error> {
    if path.exists() { std::fs::remove_dir_all(path).map_err(io_error(path)) } else { Ok(()) }
}

/// 글자가 깨진 곳은 바꿔 읽는다. 없으면 빈 문자열.
pub fn read_text(path: &Path) -> String {
    let data = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&data);
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn absolute(path: &str) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// `name` 옆의 이 스레드만 쓰는 임시 파일.
fn part_name(dest: &Path) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    dest.with_file_name(format!(".{}.{}-{}.part", file_name(dest), std::process::id(), N.fetch_add(1, Ordering::Relaxed)))
}

/// 임시 파일에 쓴 뒤 옮긴다 (반쯤 쓴 파일이 남거나 다른 스레드와 겹쳐 쓰지 않게).
pub fn write_atomic(dest: &Path, fill: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = part_name(dest);
    fill(&tmp).and_then(|_| replace_file(&tmp, dest)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// 다 쓴 임시 파일을 dest 로 옮긴다. Windows 에서는 다른 스레드가 같은 dest 를 막 옮기고 있거나 열어 두었으면
/// 액세스 거부(5)로 실패한다. 이미 같은 내용이면 성공으로 치고, 아니면 조금 기다렸다가 다시 시도한다.
pub fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    let same = || {
        let len = |p: &Path| p.metadata().map(|m| m.len()).ok();
        len(tmp).is_some() && len(tmp) == len(dest) && std::fs::read(tmp).ok() == std::fs::read(dest).ok()
    };
    let mut attempt = 0;
    loop {
        attempt += 1;
        match std::fs::rename(tmp, dest) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => {
                if same() {
                    return std::fs::remove_file(tmp);
                }
                if attempt >= 5 {
                    let _ = std::fs::remove_file(tmp);
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }
            other => return other,
        }
    }
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha1_hex(data: &[u8]) -> String {
    hex(&sha1::Sha1::digest(data))
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&sha2::Sha256::digest(data))
}

pub fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0
}

/// 순서를 지키며 겹치는 것을 뺀다 (dict.fromkeys).
pub fn unique<T: Clone + Eq + std::hash::Hash>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|i| seen.insert(i.clone())).collect()
}

/// items 를 동시에 workers 개씩 처리하고 결과를 원래 순서로 돌려준다.
pub fn parallel<T: Sync, R: Send>(items: &[T], workers: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(i) else { break };
                    let result = work(item);
                    results.lock().unwrap()[i] = Some(result);
                }
            });
        }
    });
    results.into_inner().unwrap().into_iter().flatten().collect()
}

/// 프로젝트를 복사한다. 빌드 결과와 캐시(.gradle, build, target)는 뺀다.
pub fn copy_tree(from: &Path, to: &Path) -> Result<(), Error> {
    make_dir(to)?;
    for entry in std::fs::read_dir(from).map_err(io_error(from))? {
        let path = entry.map_err(io_error(from))?.path();
        let name = file_name(&path);
        let same = |skip: &&str| if cfg!(windows) { name.eq_ignore_ascii_case(skip) } else { name == **skip };
        if [".gradle", "build", "target"].iter().any(same) {
            continue;
        }
        if path.is_dir() {
            copy_tree(&path, &to.join(name))?;
        } else {
            std::fs::copy(&path, to.join(name)).map_err(io_error(&path))?;
        }
    }
    Ok(())
}

/// root 아래 모든 파일 (root 기준 '/' 경로, 이름 순서).
pub fn walk(root: &Path) -> Vec<(String, PathBuf)> {
    fn go(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let path = e.path();
            if path.is_dir() {
                go(&path, &r, out);
            } else if path.is_file() {
                out.push((r, path));
            }
        }
    }
    let mut out = Vec::new();
    go(root, "", &mut out);
    out.sort_by_key(|(r, _)| r.to_lowercase());
    out
}

/// Nexus 에 올리면 안 되거나 Nexus 가 스스로 만드는 파일.
pub fn is_junk(name: &str) -> bool {
    const NAMES: [&str; 4] = ["_remote.repositories", "resolver-status.properties", ".DS_Store", "Thumbs.db"];
    const SUFFIXES: [&str; 7] = [".lastUpdated", ".part", ".tmp", ".sha1", ".md5", ".sha256", ".sha512"];
    NAMES.contains(&name) || name.starts_with("maven-metadata") || SUFFIXES.iter().any(|s| name.ends_with(s))
}

// ------------------------------------------------------------------- 좌표

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Gav {
    pub group: String,
    pub artifact: String,
    pub version: String,
}

impl std::fmt::Display for Gav {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.group, self.artifact, self.version)
    }
}

impl Gav {
    pub fn new(group: &str, artifact: &str, version: &str) -> Gav {
        Gav { group: group.into(), artifact: artifact.into(), version: version.into() }
    }

    pub fn parse(text: &str) -> Option<Gav> {
        let parts: Vec<&str> = text.trim().split(':').map(str::trim).collect();
        match parts[..] {
            [g, a, v] if !g.is_empty() && !a.is_empty() && !v.is_empty() => Some(Gav::new(g, a, v)),
            _ => None,
        }
    }

    pub fn dir(&self) -> String {
        format!("{}/{}/{}", self.group.replace('.', "/"), self.artifact, self.version)
    }

    pub fn file(&self, ext: &str) -> String {
        format!("{}/{}-{}.{ext}", self.dir(), self.artifact, self.version)
    }

    pub fn classified(&self, ext: &str, classifier: &str) -> String {
        if classifier.is_empty() {
            return self.file(ext);
        }
        format!("{}/{}-{}-{classifier}.{ext}", self.dir(), self.artifact, self.version)
    }

    pub fn is_snapshot(&self) -> bool {
        self.version.ends_with("-SNAPSHOT")
    }

    /// 빌드 스크립트에 그대로 적어도 되는 글자뿐인가
    pub fn is_safe(&self) -> bool {
        [&self.group, &self.artifact, &self.version]
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)))
    }
}

/// Maven 이 찍는 좌표의 type → (파일 확장자, 기본 classifier)
fn maven_type(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "jar" | "maven-plugin" | "bundle" | "ejb" => ("jar", ""),
        "pom" => ("pom", ""),
        "test-jar" => ("jar", "tests"),
        "ejb-client" => ("jar", "client"),
        "war" => ("war", ""),
        "ear" => ("ear", ""),
        "rar" => ("rar", ""),
        "aar" => ("aar", ""),
        "zip" => ("zip", ""),
        "exe" => ("exe", ""),
        "module" => ("module", ""),
        "java-source" => ("jar", "sources"),
        "javadoc" => ("jar", "javadoc"),
        _ => return None,
    })
}

/// 단일 좌표 → (GAV, 추가로 받을 파일의 저장소 경로).
///
/// Maven 오류나 dependency:list 출력, Gradle 표기를 그대로 붙여 넣을 수 있게 이런 형식을 받는다:
/// `g:a:v`, `g:a:v:classifier[@ext]` (Gradle), `g:a:type:v`, `g:a:type:classifier:v` (끝에 `:scope` 가 붙어도 됨).
pub fn parse_coordinate(text: &str) -> Result<(Gav, Option<String>), Error> {
    let bad = || {
        Error::new(format!(
            "좌표 형식이 올바르지 않습니다 (group:artifact:version 또는 group:artifact:type:classifier:version 이어야 함): {}",
            repr(text)
        ))
    };
    let (body, ext) = match text.trim().split_once('@') {
        Some((_, e)) if e.trim().is_empty() => return Err(bad()),
        Some((b, e)) => (b, e.trim()),
        None => (text.trim(), ""),
    };
    let mut parts: Vec<&str> = body.split(':').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(bad());
    }
    const SCOPES: [&str; 6] = ["compile", "runtime", "test", "provided", "system", "import"];
    if matches!(parts.len(), 5 | 6) && SCOPES.contains(&parts[parts.len() - 1]) {
        parts.pop();
    }
    let (g, a, kind, classifier, v) = match parts[..] {
        [g, a, v] => (g, a, "", "", v),
        [g, a, t, v] if ext.is_empty() && maven_type(t).is_some() => (g, a, t, "", v),
        [g, a, v, c] => (g, a, "", c, v),
        [g, a, t, c, v] if ext.is_empty() => (g, a, t, c, v),
        _ => return Err(bad()),
    };
    let gav = Gav::new(g, a, v);
    let (file_ext, default_classifier) = maven_type(kind).unwrap_or((if kind.is_empty() { "jar" } else { kind }, ""));
    let file_ext = if ext.is_empty() { file_ext } else { ext };
    let classifier = if classifier.is_empty() { default_classifier } else { classifier };
    if classifier.is_empty() && matches!(file_ext, "jar" | "pom") {
        return Ok((gav, None));
    }
    let file = gav.classified(file_ext, classifier);
    Ok((gav, Some(file)))
}

/// 버전 정렬 기준: 숫자는 숫자로, 나머지는 글자로 (숫자가 먼저).
pub fn version_key(version: &str) -> Vec<(u8, u128, String)> {
    version
        .split(['.', '-', '_', '+'])
        .map(|p| match p.parse::<u128>() {
            Ok(n) if p.bytes().all(|b| b.is_ascii_digit()) => (0, n, String::new()),
            _ => (1, 0, p.to_string()),
        })
        .collect()
}

/// 가장 최근 8개 (버전 순서로).
pub fn recent_versions(mut versions: Vec<String>) -> String {
    versions.sort_by_key(|v| version_key(v));
    versions[versions.len().saturating_sub(8)..].join(", ")
}

// ------------------------------------------------------------------- 설정

pub const DEFAULT_CONFIG: &str = include_str!("../../repos.json");

#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub id: String,
    pub url: String,
    pub extra: bool, // 사용자가 더한 저장소. build.gradle 이 저장소를 따로 선언했어도 넣는다 (init-resolve.groovy)
}

#[derive(Clone, Debug)]
pub struct Platform {
    pub key: String,
    data: Value,
}

impl Platform {
    pub fn get(&self, name: &str) -> &str {
        self.data.get(name).and_then(Value::as_str).unwrap_or("")
    }
    pub fn list(&self, name: &str) -> Vec<String> {
        strings(self.data.get(name))
    }
}

pub fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

pub struct Config {
    pub repos: Vec<Repo>,
    pub data: Value,
}

/// 실행 파일 옆에 repos.json 이 있으면 그것을, 없으면 실행 파일에 넣은 것을 쓴다.
pub fn default_config() -> (String, String) {
    let beside = std::env::current_exe().ok().map(|e| e.with_file_name("repos.json")).filter(|p| p.is_file());
    match beside.and_then(|p| Some((p.display().to_string(), std::fs::read_to_string(&p).ok()?))) {
        Some(found) => found,
        None => ("repos.json".into(), DEFAULT_CONFIG.into()),
    }
}

fn with_slash(url: &str) -> String {
    format!("{}/", url.trim_end_matches('/'))
}

impl Config {
    pub fn load(path: Option<&str>) -> Result<Config, Error> {
        let (name, text) = match path.filter(|p| !p.is_empty()) {
            Some(p) => (
                p.to_string(),
                std::fs::read_to_string(p).map_err(|_| Error::new(format!("저장소 설정 파일을 찾을 수 없습니다: {p}")))?,
            ),
            None => default_config(),
        };
        let data: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| Error::new(format!("저장소 설정 파일 JSON 오류 ({name}): {e}")))?;
        let list = data.get("repositories").and_then(Value::as_array).cloned().unwrap_or_default();
        if list.is_empty() {
            return Err(Error::new(format!("설정 파일에 repositories 가 비어 있습니다: {name}")));
        }
        let mut repos = Vec::new();
        for r in list {
            let text = |k: &str| r.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
            let (Some(id), Some(url)) = (text("id"), text("url")) else {
                return Err(Error::new(format!("repositories 항목에는 id 와 url 이 필요합니다: {r}")));
            };
            repos.push(Repo { id: id.into(), url: with_slash(url), extra: false });
        }
        Ok(Config { repos, data })
    }

    pub fn url(&self, key: &str, default: &str) -> String {
        with_slash(self.data.get(key).and_then(Value::as_str).unwrap_or(default))
    }

    pub fn platform_names(&self) -> Vec<String> {
        self.data.get("platforms").and_then(Value::as_object).map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    pub fn platform(&self, name: &str) -> Option<Platform> {
        Some(Platform { key: name.into(), data: self.data.get("platforms")?.get(name)?.clone() })
    }

    pub fn default_platforms(&self) -> Vec<String> {
        match self.data.get("default_platforms") {
            Some(v) => strings(Some(v)),
            None => self.platform_names().into_iter().take(1).collect(),
        }
    }

    pub fn select_platforms(&self, names: Option<&str>) -> Result<Vec<Platform>, Error> {
        let given: Vec<String> =
            names.unwrap_or("").split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect();
        let names = if given.is_empty() { self.default_platforms() } else { given };
        names
            .iter()
            .map(|n| {
                self.platform(n).ok_or_else(|| {
                    Error::new(format!("알 수 없는 플랫폼 {}. 사용 가능: {}", repr(n), self.platform_names().join(", ")))
                })
            })
            .collect()
    }

    /// 추가 저장소를 기본 저장소 뒤에 붙인다. 새로 붙인 것만 돌려준다.
    pub fn add_repositories(&mut self, urls: &[String]) -> Result<Vec<Repo>, Error> {
        let mut added: Vec<Repo> = Vec::new();
        for text in urls.iter().filter(|u| !u.trim().is_empty()) {
            let url = parse_repo_url(text)?;
            if self.repos.iter().chain(&added).any(|r| r.url == url) {
                continue;
            }
            let host = url.split('/').nth(2).unwrap_or("");
            let host: String = host.chars().map(|c| if c.is_ascii_alphanumeric() || ".-".contains(c) { c } else { '-' }).collect();
            added.push(Repo { id: format!("extra{}-{host}", added.len() + 1), url, extra: true });
        }
        self.repos.extend(added.iter().cloned());
        Ok(added)
    }
}

/// 사용자가 추가한 Maven 저장소 주소를 검사해 '/' 로 끝나게 돌려준다.
pub fn parse_repo_url(text: &str) -> Result<String, Error> {
    let url = text.trim();
    if !re!(r#"^(?i:https?)://[^\s"'<>|^&?#@]+$"#).is_match(url) {
        return Err(Error::new(format!(
            "Maven 저장소 주소가 올바르지 않습니다: {url}\n\
             http:// 또는 https:// 로 시작하는 주소를 적으세요 (계정이 필요한 저장소는 지원하지 않습니다)."
        )));
    }
    Ok(with_slash(url))
}

pub fn host_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

const OS_TOKENS: [&str; 11] =
    ["linux", "windows", "win", "win32", "win64", "macos", "osx", "mac", "darwin", "freebsd", "solaris"];
const ARCH_TOKENS: [&str; 15] = [
    "x86_64", "amd64", "x64", "aarch64", "aarch_64", "arm64", "x86", "i386", "i686", "ppc64le", "ppc64", "s390x", "riscv64",
    "armv7", "arm",
];

/// 파일명에 OS/CPU 토큰이 있으면 선택된 플랫폼에 해당할 때만 참. 토큰이 없으면 공통 파일로 본다.
pub fn file_matches_platforms(name: &str, platforms: &[Platform]) -> bool {
    let lower = name.to_lowercase();
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    let tokens: Vec<&str> = stem.split(['-', '.']).collect();
    [(&OS_TOKENS[..], "os_tokens"), (&ARCH_TOKENS[..], "arch_tokens")].iter().all(|(all, key)| {
        let found: Vec<&&str> = tokens.iter().filter(|t| all.contains(t)).collect();
        found.is_empty() || platforms.iter().any(|p| p.list(key).iter().any(|w| found.iter().any(|f| **f == w)))
    })
}

/// `a b "c d"` → 인자 목록 (shlex.split 과 같은 따옴표 규칙).
pub fn split_command(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => word.get_or_insert_default().extend(chars.next()),
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// fnmatch 의 `*` 만
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let body: Vec<String> = pattern.split('*').map(regex_lite::escape).collect();
    Regex::new(&format!("^(?s:{})$", body.join(".*"))).is_ok_and(|r| r.is_match(text))
}

/// 받지 못한 것 → 설명('오류:' 로 시작하는 줄들)
pub type Missing = Vec<(String, String)>;

/// npm / PyPI / apt / Docker 를 모은 결과
#[derive(Default)]
pub struct Found {
    pub count: usize,
    pub warnings: Vec<String>,
    pub problems: Vec<String>,
    pub failed: Missing,
}

// --------------------------------------------------------------- 진행 표시

pub fn elapsed(start: Instant) -> String {
    let secs = start.elapsed().as_secs();
    format!("{}분 {:02}초", secs / 60, secs % 60)
}

/// 오래 걸리는 반복 작업이 멈춘 것처럼 보이지 않도록 10초마다 "label k/N 완료 (경과 시간)" 을 찍는다.
pub struct Ticker {
    label: String,
    start: Instant,
    state: Mutex<(usize, usize, Instant)>, // 끝난 수, 전체, 마지막으로 찍은 때
}

impl Ticker {
    pub fn new(label: &str, total: usize) -> Ticker {
        let now = Instant::now();
        Ticker { label: label.into(), start: now, state: Mutex::new((0, total, now)) }
    }

    pub fn step(&self) {
        let mut s = self.state.lock().unwrap();
        s.0 += 1;
        if s.2.elapsed() >= Duration::from_secs(10) {
            s.2 = Instant::now();
            info!("{} {}/{} 완료 ({})", self.label, s.0, s.1, elapsed(self.start));
        }
    }

    pub fn add(&self, n: usize) {
        self.state.lock().unwrap().1 += n;
    }

    pub fn message(&self) -> String {
        let s = self.state.lock().unwrap();
        format!("{} {}/{} 완료 ({})", self.label, s.0, s.1, elapsed(self.start))
    }
}

/// 끝나면 지우는 임시 폴더.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(parent: &Path, prefix: &str) -> Result<TempDir, Error> {
        static N: AtomicUsize = AtomicUsize::new(0);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{prefix}{}-{n}-{now:x}", std::process::id()));
        make_dir(&path)?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 사용자 폴더 아래 이 프로그램이 쓰는 곳 (%LOCALAPPDATA%\sneakernet\<name>). 환경 변수로 바꿀 수 있다.
pub fn local_dir(variable: &str, name: &str) -> PathBuf {
    let set = |v: &str| std::env::var_os(v).filter(|p| !p.is_empty()).map(PathBuf::from);
    if let Some(dir) = set(variable) {
        return dir;
    }
    let base = set("LOCALAPPDATA").or_else(|| Some(set("USERPROFILE").or_else(|| set("HOME"))?.join("AppData").join("Local")));
    base.unwrap_or_default().join("sneakernet").join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates() {
        let gav = Gav::new("io.netty", "native", "4.1.Final");
        let file = "io/netty/native/4.1.Final/native-4.1.Final-osx-x86_64.jar";
        assert_eq!(parse_coordinate("org.foo:bar:1.2").unwrap(), (Gav::new("org.foo", "bar", "1.2"), None));
        for text in [
            "io.netty:native:jar:osx-x86_64:4.1.Final",
            "io.netty:native:jar:osx-x86_64:4.1.Final:runtime",
            "io.netty:native:4.1.Final:osx-x86_64",
            " io.netty:native:4.1.Final:osx-x86_64@jar ",
        ] {
            assert_eq!(parse_coordinate(text).unwrap(), (gav.clone(), Some(file.into())), "{text}");
        }
        for text in ["org.foo:bar:jar:1.2", "org.foo:bar:jar:1.2:compile"] {
            assert_eq!(parse_coordinate(text).unwrap(), (Gav::new("org.foo", "bar", "1.2"), None));
        }
        assert_eq!(parse_coordinate("org.foo:bar:test-jar:1.2").unwrap().1.unwrap(), "org/foo/bar/1.2/bar-1.2-tests.jar");
        assert_eq!(parse_coordinate("a:protoc:exe:linux:3").unwrap().1.unwrap(), "a/protoc/3/protoc-3-linux.exe");
        for bad in ["a:b", "a::1", "a:b:c:d:e:f:g", "a:b:1@"] {
            assert!(parse_coordinate(bad).is_err(), "{bad}");
        }
        assert!(version_key("1.9") < version_key("1.10"));
    }

    #[test]
    fn platform_filter() {
        let cfg = Config::load(None).unwrap();
        let both = cfg.select_platforms(None).unwrap();
        assert_eq!(both.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["linux-x86_64", "windows-x86_64"]);
        for name in ["lib-1.0.jar", "lib-1.0-natives-linux.jar", "lib-1.0-natives-windows.jar", "t-2.0-linux-x86_64.jar"] {
            assert!(file_matches_platforms(name, &both), "{name}");
        }
        for name in ["l-1.0-natives-macos.jar", "l-1-osx-x86_64.jar", "l-1.0-linux-aarch_64.jar", "l-1.0-linux-arm64.jar", "l-1.0-linux-x86.jar"] {
            assert!(!file_matches_platforms(name, &both), "{name}");
        }
        assert!(cfg.select_platforms(Some("plan9-x86_64")).is_err());
    }

    #[test]
    fn extra_repositories() {
        let mut cfg = Config::load(None).unwrap();
        let urls = [
            " https://packages.confluent.io/maven ",
            "http://host:8081/repo/",
            "",
            "https://repo.maven.apache.org/maven2",
            "http://host:8081/repo",
        ];
        let added = cfg.add_repositories(&urls.map(String::from)).unwrap();
        let shown: Vec<(&str, &str)> = added.iter().map(|r| (r.id.as_str(), r.url.as_str())).collect();
        assert_eq!(shown, [("extra1-packages.confluent.io", "https://packages.confluent.io/maven/"), ("extra2-host-8081", "http://host:8081/repo/")]);
        assert_eq!(cfg.repos[0].id, "central");
        for bad in ["packages.confluent.io/maven", "https://me:pw@host/repo", "https://host/a b", "file:///c:/repo"] {
            assert!(parse_repo_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn small_helpers() {
        assert_eq!(split_command(r#"verify '-Dx=a b' "c\"d" e"#), ["verify", "-Dx=a b", "c\"d", "e"]);
        assert!(glob_match("org.openjfx:javafx-*", "org.openjfx:javafx-base"));
        assert!(!glob_match("io.netty:a", "io.netty:ab"));
        let items: Vec<usize> = (0..100).collect();
        assert_eq!(parallel(&items, 8, |i| i * 2), items.iter().map(|i| i * 2).collect::<Vec<_>>());
    }

    #[test]
    fn many_threads_write_the_same_file() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let dest = tmp.0.join("parent.pom");
        let data = b"<project/>".repeat(2000);
        let items: Vec<usize> = (0..200).collect();
        let errors = parallel(&items, 16, |i| {
            if i % 4 == 0 {
                let _ = std::fs::read(&dest);
            }
            write_atomic(&dest, |t| std::fs::write(t, &data)).err()
        });
        assert!(errors.iter().all(Option::is_none), "{errors:?}");
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert_eq!(std::fs::read_dir(&tmp.0).unwrap().count(), 1);
    }
}
