//! npm 수집: package-lock.json 에 적힌 tarball 을 그대로 내려받는다.
//!
//! lock 파일이 없으면(package.json 만 있거나 이름@버전만 받은 경우) npm 으로 lock 파일만 먼저 만든다. 설치는 하지 않는다.

use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::cache::{Cache, url_key};
use crate::common::{Found, Missing, Platform, copy, make_dir, mib, parallel, recent_versions, unique, write};
use crate::http::{Body, Hash, HttpClient, base64, quote};
use crate::upload::repr;
use crate::{Error, info, proc, re};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Spec {
    pub name: String,
    pub version: String,
}

impl std::fmt::Display for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

/// 'express@4.19.2', '@types/node@20.1.0', 'express' → (이름, 버전 또는 'latest').
pub fn parse_spec(text: &str) -> Result<Spec, Error> {
    let c = re!(r"^(@[^/@\s]+/[^/@\s]+|[^/@\s]+)(?:@(\S+))?$").captures(text.trim()).ok_or_else(|| {
        Error::new(format!("npm 패키지 형식이 올바르지 않습니다 (이름@버전 이어야 함): {}", repr(text)))
    })?;
    Ok(Spec { name: c[1].into(), version: c.get(2).map(|v| v.as_str()).unwrap_or("latest").into() })
}

/// 직접 적은 패키지 중 저장소에 없는 것 → 설명('오류:' 로 시작하는 줄들).
pub fn check_specs(specs: &[Spec], registry: &str, client: &HttpClient) -> Missing {
    let mut missing = Missing::new();
    for spec in specs {
        let Spec { name, version } = spec;
        let accept = [("Accept", "application/vnd.npm.install-v1+json")];
        let url = format!("{registry}{}", quote(name, "@"));
        // 저장소에 닿지 못하면 판단하지 않는다
        let Ok(resp) = client.request("GET", &url, &Body::Empty, &accept) else { return Missing::new() };
        if resp.status == 404 {
            missing.push((spec.to_string(), format!("오류: 이런 npm 패키지는 없습니다: {name}\n오류:   이름의 철자를 확인하세요.")));
        } else if resp.status == 200 && re!(r"^\d+\.\d+\.\d+[\w.+\-]*$").is_match(version) {
            let doc: Value = serde_json::from_slice(&resp.body).unwrap_or_default();
            let versions: Vec<String> =
                doc.get("versions").and_then(Value::as_object).map(|v| v.keys().cloned().collect()).unwrap_or_default();
            if !versions.contains(version) {
                let text = format!(
                    "오류: 버전 {version} 은(는) 없습니다: {name}@{version}\n오류:   {name} 의 최근 버전: {}",
                    recent_versions(versions)
                );
                missing.push((spec.to_string(), text));
            }
        }
    }
    missing
}

/// package.json 의 dependencies. 같은 패키지의 다른 버전은 별칭(npm:이름@버전)으로 넣어 모두 받는다.
fn spec_dependencies(specs: &[Spec]) -> Map<String, Value> {
    let mut deps = Map::new();
    for s in specs {
        if deps.contains_key(&s.name) {
            deps.insert(format!("{}--sneakernet-{}", s.name, deps.len()), json!(format!("npm:{s}")));
        } else {
            deps.insert(s.name.clone(), json!(s.version));
        }
    }
    deps
}

/// npm 설정의 프록시 중 몇 초 안에 TCP 연결이 안 되는 것.
///
/// 닿지 않는 프록시가 설정돼 있으면 npm 은 요청마다 fetch-timeout(기본 5분) 씩 기다리며 재시도해서
/// 수십 분 동안 아무 출력 없이 멈춘 것처럼 보인다. 그래서 npm 을 돌리기 전에 먼저 확인한다.
fn unreachable_proxies(npm: &Path, project: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    for key in ["proxy", "https-proxy"] {
        let Ok(out) = proc::command(npm).args(["config", "get", key]).current_dir(project).output() else { continue };
        let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if ["", "null", "undefined", "false"].contains(&value.as_str()) {
            continue;
        }
        let address = if value.contains("://") { value.clone() } else { format!("http://{value}") };
        let reachable = url::Url::parse(&address).ok().is_some_and(|u| {
            let host = u.host_str().unwrap_or("").trim_matches(['[', ']']).to_string();
            let found = (host.as_str(), u.port().unwrap_or(80)).to_socket_addrs();
            found.is_ok_and(|mut all| all.any(|a| TcpStream::connect_timeout(&a, Duration::from_secs(5)).is_ok()))
        });
        if !reachable {
            bad.push(value);
        }
    }
    bad
}

struct Npm<'a> {
    program: PathBuf,
    registry: &'a str,
    no_proxy: bool,
}

impl Npm<'_> {
    /// package-lock.json 만 만든다. retried 는 프록시 없이 다시 해서 성공했는지.
    fn make_lock(&self, project: &Path, logfile: &Path) -> Result<(PathBuf, bool), Error> {
        let args: Vec<String> =
            ["install", "--package-lock-only", "--ignore-scripts", "--no-audit", "--no-fund", "--registry", self.registry]
                .map(String::from)
                .to_vec();
        let direct = [args.clone(), vec!["--no-proxy".into(), "--no-https-proxy".into()]].concat();
        let run = |args: &[String]| proc::run(&self.program, args, logfile, &Vec::new(), Some(project), None);
        let mut rc = run(if self.no_proxy { &direct } else { &args })?;
        let mut retried = false;
        let network = re!("ETIMEDOUT|ECONNREFUSED|ECONNRESET|EAI_AGAIN|ENOTFOUND");
        if rc != 0 && !self.no_proxy && network.is_match(&proc::log_tail(logfile, 40)) {
            // npm 설정(.npmrc)의 프록시가 지금 네트워크에서 닿지 않는 경우가 있어, 프록시 없이 한 번 더 해 본다.
            rc = run(&direct)?;
            retried = rc == 0;
        }
        let lock = project.join("package-lock.json");
        if rc != 0 || !lock.is_file() {
            return Err(Error::new(format!(
                "npm 이 의존성을 해석하지 못했습니다 (로그: {})\n{}",
                logfile.display(),
                proc::log_tail(logfile, 15)
            )));
        }
        Ok((lock, retried))
    }
}

const RETRIED: &str = "npm 설정의 프록시로는 저장소에 연결되지 않아, 프록시 없이 다시 실행했습니다.";

fn text<'a>(entry: &'a Value, key: &str) -> &'a str {
    entry.get(key).and_then(Value::as_str).unwrap_or("")
}

/// lock 파일에서 내려받을 패키지 (이름, 항목) 목록과, 저장소가 아닌 곳(git, 로컬 경로)을 가리켜 받지 못하는 항목 이름.
fn lock_packages(lock: &Value) -> (Vec<(String, Value)>, Vec<String>) {
    fn add(name: &str, entry: &Value, out: &mut (Vec<(String, Value)>, Vec<String>)) {
        let resolved = text(entry, "resolved");
        if resolved.starts_with("http://") || resolved.starts_with("https://") {
            out.0.push((name.into(), entry.clone()));
        } else if !resolved.is_empty() && entry.get("link").and_then(Value::as_bool) != Some(true) {
            out.1.push(format!("{name} ({})", resolved.chars().take(60).collect::<String>()));
        }
    }
    fn walk(deps: Option<&Value>, out: &mut (Vec<(String, Value)>, Vec<String>)) {
        for (name, entry) in deps.and_then(Value::as_object).into_iter().flatten() {
            add(name, entry, out);
            walk(entry.get("dependencies"), out);
        }
    }
    let mut out = Default::default();
    match lock.get("packages").and_then(Value::as_object) {
        Some(packages) => {
            // lockfileVersion 2, 3
            for (key, entry) in packages.iter().filter(|(k, _)| !k.is_empty()) {
                let name = Some(text(entry, "name")).filter(|n| !n.is_empty());
                add(name.unwrap_or_else(|| key.rsplit("node_modules/").next().unwrap_or(key)), entry, &mut out);
            }
        }
        None => walk(lock.get("dependencies"), &mut out), // lockfileVersion 1
    }
    out
}

/// 패키지의 os / cpu 제한이 선택된 플랫폼 중 하나에 맞는가 (제한이 없으면 공통 패키지).
fn wanted(entry: &Value, platforms: &[Platform]) -> bool {
    let matches = |values: Option<&Value>, tokens: Vec<String>| {
        let values: Vec<String> = match values {
            Some(Value::String(s)) => vec![s.clone()],
            other => crate::common::strings(other),
        };
        let denied = values.iter().filter_map(|v| v.strip_prefix('!')).any(|v| tokens.iter().any(|t| t == v));
        let mut allow = values.iter().filter(|v| !v.starts_with('!')).peekable();
        !denied && (allow.peek().is_none() || allow.any(|v| tokens.contains(v)))
    };
    platforms.iter().any(|p| matches(entry.get("os"), p.list("os_tokens")) && matches(entry.get("cpu"), p.list("arch_tokens")))
}

fn intact(data: &[u8], integrity: &str) -> bool {
    for item in integrity.split_whitespace() {
        let (algorithm, digest) = item.split_once('-').unwrap_or((item, ""));
        if let Some(mut hash) = Hash::new(algorithm) {
            hash.update(data);
            return base64(&hash.finish()) == digest.split('?').next().unwrap_or("");
        }
    }
    true
}

fn read_json(path: &Path) -> Result<Value, Error> {
    let bad = |e: String| Error::new(format!("JSON 파일을 읽을 수 없습니다: {} ({e})", path.display()));
    let data = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
    serde_json::from_slice(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data)).map_err(|e| bad(e.to_string()))
}

fn package_json(name: &str, dependencies: Map<String, Value>) -> String {
    let doc = json!({"name": name, "version": "1.0.0", "private": true, "dependencies": dependencies});
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}

pub struct Job<'a> {
    pub inputs: Vec<PathBuf>,
    pub specs: Vec<Spec>,
    pub out: &'a Path,
    pub work: &'a Path,
    pub registry: &'a str,
    pub platforms: &'a [Platform],
    pub client: &'a HttpClient,
    pub workers: usize,
    pub no_proxy: bool,
    pub cache: &'a Cache,
}

/// out/_npm 에 tarball 을 모은다.
///
/// 이름@버전으로 적은 패키지는 하나씩 따로 해석한다. 한 package.json 에 모으면 같은 패키지의 다른 메이저 버전끼리
/// peer 의존성이 충돌하고(@babel/... 7 과 8 이 각자 다른 @babel/core 를 요구), 하나가 실패하면 전부 실패한다.
pub fn collect(job: &Job, locate: impl Fn() -> Result<PathBuf, Error>) -> Result<Found, Error> {
    let mut found = Found::default();
    let mut locks: Vec<(String, PathBuf)> = Vec::new();
    let mut npm: Option<Npm> = None;
    let start = |probe: &Path, warnings: &mut Vec<String>| -> Result<Npm, Error> {
        let mut npm = Npm { program: locate()?, registry: job.registry, no_proxy: job.no_proxy };
        if !npm.no_proxy {
            let bad = unreachable_proxies(&npm.program, probe).join(", ");
            if !bad.is_empty() {
                warnings.push(format!("npm 설정의 프록시({bad})에 연결되지 않아 프록시 없이 실행했습니다."));
                info!("npm 설정의 프록시({bad})에 연결되지 않아 프록시 없이 실행합니다.");
                npm.no_proxy = true;
            }
        }
        Ok(npm)
    };
    let logs = job.work.join("logs");

    for (i, path) in job.inputs.iter().enumerate() {
        let doc = read_json(path)?;
        let sample = job.out.join("_samples").join(format!("npm-{i:02}"));
        make_dir(&sample)?;
        let label = crate::common::file_name(path);
        let lock = if doc.get("lockfileVersion").is_some() {
            path.clone()
        } else {
            copy(path, &sample.join("package.json"))?;
            let beside = ["package-lock.json", "npm-shrinkwrap.json"].map(|n| path.with_file_name(n));
            match beside.into_iter().find(|p| p.is_file()) {
                Some(lock) => lock,
                None => {
                    let project = job.work.join("npm").join(i.to_string());
                    make_dir(&project)?;
                    copy(path, &project.join("package.json"))?;
                    info!("npm 해석: {label}");
                    if npm.is_none() {
                        npm = Some(start(&project, &mut found.warnings)?);
                    }
                    let made = npm.as_ref().unwrap().make_lock(&project, &logs.join(format!("npm-{i}.log")))?;
                    found.warnings.extend(made.1.then(|| RETRIED.to_string()));
                    made.0
                }
            }
        };
        copy(&lock, &sample.join("package-lock.json"))?;
        locks.push((label, lock));
    }

    let specs = unique(job.specs.iter().cloned());
    if !specs.is_empty() {
        let sample = job.out.join("_samples").join("npm-packages");
        make_dir(&sample)?;
        write(&sample.join("package.json"), package_json("sneakernet-packages", spec_dependencies(&specs)))?;
        if npm.is_none() {
            npm = Some(start(&sample, &mut found.warnings)?);
        }
        let npm = npm.as_ref().unwrap();
        let workers = specs.len().min(4);
        info!("npm 해석: 패키지 {}개 (하나씩 따로, 동시에 {workers}개)", specs.len());
        let done = AtomicUsize::new(0);
        let numbered: Vec<(usize, &Spec)> = specs.iter().enumerate().collect();
        let results = parallel(&numbered, workers, |(i, spec)| -> Result<Result<(PathBuf, bool), String>, Error> {
            let project = job.work.join("npm").join(format!("spec-{i}"));
            make_dir(&project)?;
            let deps = spec_dependencies(std::slice::from_ref(spec));
            write(&project.join("package.json"), package_json(&format!("sneakernet-spec-{i}"), deps))?;
            let logfile = logs.join(format!("npm-spec-{i}.log"));
            let result = npm.make_lock(&project, &logfile).map_err(|_| {
                let tail = proc::log_tail(&logfile, 60);
                let lines: Vec<&str> =
                    tail.lines().filter_map(|l| l.strip_prefix("npm error ")).map(str::trim).filter(|l| !l.is_empty()).collect();
                let why = lines[..lines.len().min(4)].join(" / ");
                format!("{} (로그: {})", if why.is_empty() { "원인을 알 수 없습니다" } else { &why }, logfile.display())
            });
            let n = done.fetch_add(1, Ordering::SeqCst) + 1;
            info!("npm 해석 [{n}/{}] {spec} {}", specs.len(), if result.is_ok() { "완료" } else { "실패" });
            Ok(result)
        });
        for (spec, result) in specs.iter().zip(results) {
            match result? {
                Ok((lock, retried)) => {
                    locks.push((spec.to_string(), lock));
                    if retried && !found.warnings.iter().any(|w| w == RETRIED) {
                        found.warnings.push(RETRIED.into());
                    }
                }
                Err(why) => {
                    found.failed.push((spec.to_string(), format!("오류: npm 이 해석하지 못했습니다: {spec}\n오류:   {why}")));
                }
            }
        }
    }

    let mut jobs: Vec<(String, Value)> = Vec::new();
    let mut urls = std::collections::HashSet::new();
    for (label, lock) in &locks {
        let (packages, skipped) = lock_packages(&read_json(lock)?);
        if !skipped.is_empty() {
            found.warnings.push(format!(
                "{label}: 저장소가 아닌 곳(git, 파일 경로)을 가리키는 npm 패키지 {}개는 받지 않았습니다: {}",
                skipped.len(),
                skipped[..skipped.len().min(5)].join(", ")
            ));
        }
        for (name, entry) in packages {
            if wanted(&entry, job.platforms) && urls.insert(text(&entry, "resolved").to_string()) {
                jobs.push((name, entry));
            }
        }
    }
    if jobs.is_empty() {
        if found.failed.is_empty() {
            found.warnings.push("npm: 내려받을 패키지가 없습니다 (의존성이 없는 package.json 입니다).".into());
        }
        return Ok(found);
    }

    info!("npm 다운로드: 파일 {}개", jobs.len());
    let (done, bytes, step) = (AtomicUsize::new(0), AtomicU64::new(0), (jobs.len() / 10).max(1));
    let shown = Mutex::new(());
    let results = parallel(&jobs, job.workers, |(name, entry)| {
        let result = fetch(job, name, entry);
        bytes.fetch_add(*result.as_ref().unwrap_or(&0), Ordering::SeqCst);
        let _guard = shown.lock().unwrap(); // 진행 줄이 순서대로 찍히게
        let n = done.fetch_add(1, Ordering::SeqCst) + 1;
        if n.is_multiple_of(step) || n == jobs.len() {
            info!("npm 다운로드 [{n}/{}] {:.1} MiB", jobs.len(), mib(bytes.load(Ordering::SeqCst)));
        }
        result
    });
    found.problems = results.into_iter().filter_map(Result::err).collect();
    found.count = jobs.len() - found.problems.len();
    Ok(found)
}

/// tarball 하나. 받은 크기를 돌려준다.
fn fetch(job: &Job, name: &str, entry: &Value) -> Result<u64, String> {
    let (url, integrity) = (text(entry, "resolved"), text(entry, "integrity"));
    let problem = |why: String| format!("npm {name}@{}: {why}", text(entry, "version"));
    let path = url.split(['?', '#']).next().unwrap_or("");
    let target = job.out.join("_npm").join(name).join(path.rsplit('/').next().unwrap_or(""));
    let save = |data: &[u8]| {
        let made = target.parent().map(std::fs::create_dir_all).unwrap_or(Ok(()));
        made.and_then(|_| std::fs::write(&target, data)).map(|_| data.len() as u64).map_err(|e| problem(e.to_string()))
    };
    let key = url_key(url).filter(|_| !integrity.is_empty());
    // tarball 은 integrity 로 같은 것인지 확인한다
    if let Some(data) = key.as_ref().and_then(|k| job.cache.read("npm", k)).filter(|d| intact(d, integrity)) {
        return save(&data);
    }
    let resp = job.client.get(url).map_err(|e| problem(e.message))?;
    if resp.status != 200 {
        return Err(problem(format!("HTTP {} ({url})", resp.status)));
    }
    if !intact(&resp.body, integrity) {
        return Err(problem(format!("체크섬이 맞지 않습니다 ({url})")));
    }
    if let Some(key) = &key {
        job.cache.put("npm", key, &resp.body);
    }
    save(&resp.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Config;

    fn spec(n: &str, v: &str) -> Spec {
        Spec { name: n.into(), version: v.into() }
    }

    #[test]
    fn specs() {
        assert_eq!(parse_spec("express@4.19.2").unwrap(), spec("express", "4.19.2"));
        assert_eq!(parse_spec(" @types/node@20.1.0 ").unwrap(), spec("@types/node", "20.1.0"));
        assert_eq!(parse_spec("@types/node").unwrap(), spec("@types/node", "latest"));
        assert!(parse_spec("a b").is_err());
        assert!(parse_spec("").is_err());
        let deps = spec_dependencies(&[spec("a", "1"), spec("b", "1"), spec("a", "2")]);
        assert_eq!(json!(deps), json!({"a": "1", "b": "1", "a--sneakernet-2": "npm:a@2"}));
    }

    #[test]
    fn lock_files() {
        let v3 = json!({"lockfileVersion": 3, "packages": {"": {"name": "app"},
            "node_modules/a": {"resolved": "https://r/a/-/a-1.tgz"},
            "node_modules/a/node_modules/@s/b": {"resolved": "https://r/b.tgz"},
            "node_modules/alias": {"name": "real", "resolved": "https://r/real.tgz"},
            "node_modules/g": {"resolved": "git+ssh://git@github.com/x/g.git#abc"},
            "node_modules/local": {"resolved": "packages/local", "link": true}}});
        let (found, skipped) = lock_packages(&v3);
        assert_eq!(found.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["a", "@s/b", "real"]);
        assert_eq!(skipped, ["g (git+ssh://git@github.com/x/g.git#abc)"]);
        let v1 = json!({"dependencies": {"a": {"resolved": "https://r/a.tgz", "dependencies": {"b": {"resolved": "https://r/b.tgz"}}}}});
        assert_eq!(lock_packages(&v1).0.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn os_and_cpu() {
        let both = Config::load(None).unwrap().select_platforms(None).unwrap();
        for (entry, ok) in [
            (json!({}), true),
            (json!({"os": ["linux"], "cpu": ["x64"]}), true),
            (json!({"os": ["darwin"]}), false),
            (json!({"os": ["linux"], "cpu": ["arm64"]}), false),
            (json!({"os": ["!win32"]}), true),
            (json!({"os": "win32"}), true),
        ] {
            assert_eq!(wanted(&entry, &both), ok, "{entry}");
        }
        assert!(intact(b"x", ""));
        assert!(!intact(b"x", "sha512-AAAA"));
        assert!(intact(b"x", "sha1-Ed53hwF2ruNb+9TZJ0nx/z2btVM=") == (base64(&{
            let mut h = Hash::new("sha1").unwrap();
            h.update(b"x");
            h.finish()
        }) == "Ed53hwF2ruNb+9TZJ0nx/z2btVM="));
    }
}
