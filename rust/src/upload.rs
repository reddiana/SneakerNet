//! upload 명령: 반입 디렉토리를 Nexus Repository 3 의 hosted 저장소에 올린다 (Python 판 snk/upload.py).
//!
//! Maven 레이아웃 파일은 maven2 저장소에 HTTP PUT, _npm 은 npm publish 와 같은 방식(npm.rs),
//! _pypi 와 _apt 는 components API, _docker 는 레지스트리 API(docker.rs)로 올린다.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::cli::{self, Opt, UsageError, flag, opt};
use crate::http::{Body, HttpClient, quote};
use crate::{Error, docker, envinfo, error, npm, warning};

pub const OPTIONS: &[Opt] = &[
    opt("dir", Some('d'), "DIR", "collect 결과 디렉토리"),
    opt("url", None, "URL", "Nexus 주소, 예: http://nexus:8081"),
    opt("repo", None, "REPO", "maven2 hosted 저장소 이름 (Maven / Gradle 라이브러리가 있을 때)"),
    opt("npm-repo", None, "NPM_REPO", "npm hosted 저장소 이름 (npm 패키지가 있을 때)"),
    opt("pypi-repo", None, "PYPI_REPO", "pypi hosted 저장소 이름 (Python 패키지가 있을 때)"),
    opt("apt-repo", None, "APT_REPO", "apt hosted 저장소 이름 (Ubuntu 패키지가 있을 때)"),
    opt("docker-url", None, "DOCKER_URL", "docker hosted 저장소의 레지스트리 주소, 예: http://nexus:8082 (Docker 이미지가 있을 때)"),
    opt("kinds", None, "KINDS", "올릴 종류만, 쉼표 구분: maven,npm,pypi,apt,docker (기본: 폴더에 있는 것 전부)"),
    opt("user", Some('u'), "USER", "업로드 계정"),
    opt("password", Some('p'), "PASSWORD", "비밀번호 (환경 변수 NEXUS_PASSWORD 또는 터미널 입력 권장)"),
    opt("workers", None, "WORKERS", "동시 업로드 수 (기본 4)"),
    flag("check-exists", None, "올리기 전에 HEAD 로 존재 여부를 확인해 건너뜀"),
    flag("dry-run", None, "시험 실행: 대상 파일을 세고 접속, 로그인, 저장소를 확인한 뒤 업로드하지 않음"),
    flag("no-proxy", None, "환경 변수의 HTTP 프록시를 무시"),
    opt("report", None, "REPORT", "결과 보고서 경로 (기본: upload-report.json)"),
];

pub struct Args {
    dir: String,
    url: String,
    repo: Option<String>,
    npm_repo: Option<String>,
    pypi_repo: Option<String>,
    apt_repo: Option<String>,
    docker_url: Option<String>,
    kinds: Option<String>,
    user: Option<String>,
    password: Option<String>,
    workers: usize,
    check_exists: bool,
    dry_run: bool,
    no_proxy: bool,
    report: String,
}

impl Args {
    pub fn from(p: cli::Parsed) -> Result<Args, UsageError> {
        let missing: Vec<&str> = ["dir", "url"].into_iter().filter(|k| p.get(k).is_none()).collect();
        if !missing.is_empty() {
            let names: Vec<String> = missing
                .iter()
                .map(|k| if *k == "dir" { "--dir/-d".to_string() } else { format!("--{k}") })
                .collect();
            return Err(UsageError(format!("the following arguments are required: {}", names.join(", "))));
        }
        let workers = match p.get("workers") {
            None => 4,
            Some(w) => w
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| UsageError(format!("argument --workers: invalid int value: '{w}'")))?,
        };
        let s = |k: &str| p.get(k).map(str::to_string);
        Ok(Args {
            dir: s("dir").unwrap(),
            url: s("url").unwrap(),
            repo: s("repo"),
            npm_repo: s("npm-repo"),
            pypi_repo: s("pypi-repo"),
            apt_repo: s("apt-repo"),
            docker_url: s("docker-url"),
            kinds: s("kinds"),
            user: s("user"),
            password: s("password"),
            workers,
            check_exists: p.flag("check-exists"),
            dry_run: p.flag("dry-run"),
            no_proxy: p.flag("no-proxy"),
            report: s("report").unwrap_or_else(|| "upload-report.json".into()),
        })
    }
}

/// Python 의 `is_junk`: Nexus 에 올리면 안 되거나 Nexus 가 스스로 만드는 파일.
fn is_junk(name: &str) -> bool {
    const NAMES: [&str; 4] = ["_remote.repositories", "resolver-status.properties", ".DS_Store", "Thumbs.db"];
    const SUFFIXES: [&str; 7] = [".lastUpdated", ".part", ".tmp", ".sha1", ".md5", ".sha256", ".sha512"];
    NAMES.contains(&name) || name.starts_with("maven-metadata") || SUFFIXES.iter().any(|s| name.ends_with(s))
}

/// Python 의 repr(str): 'abc' (작은따옴표가 들어 있고 큰따옴표가 없으면 "...").
pub fn repr(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        return format!("\"{}\"", s.replace('\\', "\\\\"));
    }
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}


/// root 아래 모든 파일 (root 기준 '/' 경로, 대소문자 무시 순서).
fn walk(root: &Path) -> Vec<(String, PathBuf)> {
    fn go(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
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

fn list_files(root: &Path) -> Vec<(String, PathBuf)> {
    walk(root)
        .into_iter()
        .filter(|(rel, _)| {
            let parts: Vec<&str> = rel.split('/').collect();
            let name = parts[parts.len() - 1];
            !is_junk(name) && !name.starts_with('.') && !parts[0].starts_with('_') && parts.len() >= 4
        })
        .collect()
}

/// jar 등 실제 아티팩트 → pom → .module → 서명(.asc) 순으로 올린다.
fn priority(rel: &str) -> u8 {
    let name = rel.to_lowercase();
    if name.ends_with(".pom") {
        1
    } else if name.ends_with(".module") {
        2
    } else if name.ends_with(".asc") {
        3
    } else {
        0
    }
}

fn names_in(dir: &Path, recursive: bool, keep: impl Fn(&str) -> bool) -> Vec<(String, PathBuf)> {
    let files = if recursive {
        walk(dir)
    } else {
        let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().is_file())
                    .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|(r, _)| r.to_lowercase());
        v
    };
    files.into_iter().filter(|(rel, _)| keep(rel.rsplit('/').next().unwrap_or(rel))).collect()
}

fn mib(files: &[(String, PathBuf)]) -> String {
    let total: u64 = files.iter().map(|(_, p)| p).filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
    format!("{:.1}", total as f64 / 1024.0 / 1024.0)
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
}

pub fn first_line_200(body: &[u8]) -> String {
    String::from_utf8_lossy(body).trim().replace('\n', " ").chars().take(200).collect()
}

pub fn is_skip_message(msg: &str) -> bool {
    let m = msg.to_lowercase();
    ["does not allow updating", "cannot be updated", "already exists", "pre-existing version", "cannot publish over"]
        .iter()
        .any(|p| m.contains(p))
}

// ------------------------------------------------------------------- 저장소 점검

fn repo_problem(repos: &[Value], repo: &str, fmt: &str) -> String {
    let field = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    let Some(m) = repos.iter().find(|r| field(r, "name").as_deref() == Some(repo)) else {
        let same: Vec<String> = repos
            .iter()
            .filter(|r| field(r, "format").as_deref() == Some(fmt) && field(r, "type").as_deref() == Some("hosted"))
            .map(|r| field(r, "name").unwrap_or_else(|| "?".into()))
            .collect();
        let same = if same.is_empty() { "없음".to_string() } else { same.join(", ") };
        return format!("Nexus 에 저장소 {} 가 없습니다. {fmt} hosted 저장소: {same}", repr(repo));
    };
    let (f, t) = (field(m, "format"), field(m, "type"));
    if f.as_deref() != Some(fmt) || t.as_deref() != Some("hosted") {
        return format!(
            "저장소 {} 는 {fmt} hosted 가 아닙니다 (format={}, type={}).",
            repr(repo),
            f.unwrap_or_else(|| "None".into()),
            t.unwrap_or_else(|| "None".into())
        );
    }
    String::new()
}

#[derive(PartialEq, Clone, Copy)]
pub enum State {
    Ok,
    Unknown,
    Failed,
}

pub type Check = (State, String);

fn parse_repos(body: &[u8]) -> Option<Vec<Value>> {
    let v: Value = serde_json::from_slice(body).ok()?;
    Some(v.as_array()?.iter().filter(|r| r.is_object()).cloned().collect())
}

/// 시험 실행: 아무것도 올리지 않고 접속, 로그인, 저장소를 확인한다.
fn check_nexus(client: &HttpClient, url: &str, wanted: &BTreeMap<String, &str>, order: &[String], user: Option<&str>) -> Vec<Check> {
    let bad_login = (
        State::Failed,
        match user {
            Some(u) => format!("로그인: 계정 {} 또는 비밀번호가 맞지 않습니다 (HTTP 401).", repr(u)),
            None => "로그인: Nexus 가 로그인을 요구합니다 (HTTP 401). 계정과 비밀번호를 넣으세요.".into(),
        },
    );
    let connect_fail = |e: Error| {
        vec![(State::Failed, format!("Nexus 접속: 연결하지 못했습니다. 주소, 네트워크, 프록시를 확인하세요. ({})", e.message))]
    };
    let status = match client.get(&format!("{url}/service/rest/v1/status")) {
        Ok(r) => r.status,
        Err(e) => return connect_fail(e),
    };
    if status == 401 {
        return vec![(State::Ok, format!("Nexus 접속: {url}")), bad_login];
    }
    if status != 200 {
        return vec![(State::Failed, format!("Nexus 접속: HTTP {status} 응답입니다. Nexus 3 주소가 맞는지 확인하세요: {url}"))];
    }
    let mut checks = vec![(State::Ok, format!("Nexus 접속: {url}"))];
    let resp = match client.get(&format!("{url}/service/rest/v1/repositories")) {
        Ok(r) => r,
        Err(e) => return connect_fail(e),
    };
    if resp.status == 401 {
        checks.push(bad_login);
        return checks;
    }
    // Nexus 는 틀린 계정을 보내면 누구나 볼 수 있는 요청에도 401 을 돌려주므로, 401 이 아니면 로그인은 된 것이다.
    checks.push(match user {
        Some(u) => (State::Ok, format!("로그인: 계정 {}", repr(u))),
        None => (State::Unknown, "로그인: 계정 없이 접속했습니다. 업로드에 로그인이 필요한지는 알 수 없습니다.".into()),
    });
    let mut repos = None;
    if resp.status == 200 {
        match parse_repos(&resp.body) {
            Some(r) => repos = Some(r),
            None => {
                checks.push((State::Failed, format!("저장소 목록: Nexus 의 응답이 아닙니다. 주소를 확인하세요: {url}")));
                return checks;
            }
        }
    }
    for repo in order {
        let fmt = wanted[repo];
        let Some(repos) = &repos else {
            checks.push((State::Unknown, format!("저장소 {}: 저장소 목록을 조회하지 못했습니다 (HTTP {}).", repr(repo), resp.status)));
            continue;
        };
        let problem = repo_problem(repos, repo, fmt);
        if problem.is_empty() {
            checks.push((State::Ok, format!("저장소 {}: {fmt} hosted", repr(repo))));
        } else {
            // 이 계정에 보이지 않는 저장소는 목록에 없다
            checks.push((State::Failed, format!("저장소: {problem} (이 계정에 볼 권한이 없어도 목록에 나오지 않습니다)")));
        }
    }
    checks
}

fn report_checks(checks: &[Check]) -> i32 {
    println!("\n시험 실행 점검 결과:");
    for (state, text) in checks {
        match state {
            State::Failed => println!("오류: {text}"),
            State::Ok => println!("  [확인] {text}"),
            State::Unknown => println!("  [확인 못함] {text}"),
        }
    }
    let failed = checks.iter().filter(|(s, _)| *s == State::Failed).count();
    if failed > 0 {
        println!("오류: 시험 실행에서 {failed}건이 실패했습니다. 아무것도 올리지 않았습니다.");
        return 1;
    }
    println!("시험 실행 통과: 아무것도 올리지 않았습니다. 업로드 권한이 있는지는 실제로 올려 봐야 알 수 있습니다.");
    0
}

/// Nexus apt hosted 저장소의 distribution (예: jammy). 알 수 없으면 None.
fn apt_distribution(client: &HttpClient, url: &str, repo: &str) -> Option<String> {
    let r = client.get(&format!("{url}/service/rest/v1/repositories/apt/hosted/{}", quote(repo, ""))).ok()?;
    if r.status != 200 {
        return None;
    }
    let v: Value = serde_json::from_slice(&r.body).ok()?;
    v.get("apt")?.get("distribution")?.as_str().filter(|d| !d.is_empty()).map(str::to_string)
}

/// 폴더의 .deb 가 저장소의 Ubuntu 버전(distribution)용인지.
fn apt_release_check(client: &HttpClient, url: &str, repo: &str, release: &str) -> Check {
    let Some(dist) = apt_distribution(client, url, repo) else {
        return (
            State::Unknown,
            format!("저장소 {} 의 Distribution 을 읽지 못했습니다. Nexus 에서 {} 인지 확인하세요.", repr(repo), repr(release)),
        );
    };
    if !release.is_empty() && dist != release {
        return (
            State::Failed,
            format!(
                "저장소 {r} 의 Distribution 은 {d} 인데, 받은 Ubuntu 패키지는 {rel} 용입니다. \
                 Distribution 이 {rel} 인 apt hosted 저장소에 올리세요 (Ubuntu 버전마다 저장소가 하나씩 필요합니다).",
                r = repr(repo),
                d = repr(&dist),
                rel = repr(release)
            ),
        );
    }
    (State::Ok, format!("저장소 {} 의 Distribution: {dist}", repr(repo)))
}

/// 저장소가 있고 형식이 맞는 hosted 인지 확인한다.
fn preflight(client: &HttpClient, url: &str, wanted: &BTreeMap<String, &str>, order: &[String]) -> Result<(), Error> {
    let status = client.get(&format!("{url}/service/rest/v1/status"))?.status;
    if status != 200 {
        warning!("Nexus 상태 확인 실패 (HTTP {status}). 주소가 올바른지 확인하세요: {url}");
    }
    let resp = client.get(&format!("{url}/service/rest/v1/repositories"))?;
    match resp.status {
        200 => {
            let repos = parse_repos(&resp.body).ok_or_else(|| Error::new(format!("저장소 목록: Nexus 의 응답이 아닙니다. 주소를 확인하세요: {url}")))?;
            for repo in order {
                let problem = repo_problem(&repos, repo, wanted[repo]);
                if !problem.is_empty() {
                    return Err(Error::new(problem));
                }
            }
        }
        401 | 403 => warning!("저장소 목록 조회 권한이 없어 사전 점검을 건너뜁니다 (HTTP {}).", resp.status),
        s => warning!("저장소 목록 조회 실패 (HTTP {s}) - 사전 점검을 건너뜁니다."),
    }
    Ok(())
}

// ------------------------------------------------------------------- 올리기

type Outcome = (&'static str, String); // ("uploaded" | "skipped" | "failed", 설명)

fn put_file(client: &HttpClient, base: &str, rel: &str, path: &Path, check_exists: bool) -> Result<Outcome, Error> {
    let url = format!("{base}{}", quote(rel, "/"));
    if check_exists && client.head(&url)? == 200 {
        return Ok(("skipped", "이미 존재".into()));
    }
    let body = Body::file(path);
    let r = client.request("PUT", &url, &body, &[("Content-Type", "application/octet-stream")])?;
    if matches!(r.status, 200 | 201 | 204) {
        return Ok(("uploaded", String::new()));
    }
    let msg = first_line_200(&r.body);
    if r.status == 400 && is_skip_message(&msg) {
        return Ok(("skipped", "재배포 금지 저장소에 이미 존재".into()));
    }
    if r.status == 401 || r.status == 403 {
        return Err(Error::fatal(format!(
            "HTTP {}: 인증/권한 오류입니다. 계정과 저장소의 업로드 권한(nx-repository-view-maven2-*-add/edit)을 확인하세요.",
            r.status
        )));
    }
    if r.status == 404 {
        return Err(Error::fatal(format!("HTTP 404: 저장소 경로를 찾을 수 없습니다 ({url}).")));
    }
    Ok(("failed", format!("HTTP {} {msg}", r.status)))
}

fn boundary() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("----sneakernet{:032x}", nanos ^ ((std::process::id() as u128) << 64))
}

/// Python 배포 파일과 .deb 를 components API 로 올린다 (Nexus 가 파일 안의 이름과 버전을 읽는다).
fn post_component(client: &HttpClient, url: &str, repo: &str, fmt: &str, path: &Path) -> Result<Outcome, Error> {
    let b = boundary();
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let head = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"{fmt}.asset\"; filename=\"{name}\"\r\n\
         Content-Type: application/octet-stream\r\n\r\n"
    );
    let tail = format!("\r\n--{b}--\r\n");
    let body = Body::File { head: head.into_bytes(), path: path.to_path_buf(), tail: tail.into_bytes(), range: None };
    let ctype = format!("multipart/form-data; boundary={b}");
    let r = client.request(
        "POST",
        &format!("{url}/service/rest/v1/components?repository={}", quote(repo, "")),
        &body,
        &[("Content-Type", &ctype)],
    )?;
    if matches!(r.status, 200 | 201 | 204) {
        return Ok(("uploaded", String::new()));
    }
    let msg = first_line_200(&r.body);
    if r.status == 400 && is_skip_message(&msg) {
        return Ok(("skipped", "재배포 금지 저장소에 이미 존재".into()));
    }
    if r.status == 401 || r.status == 403 {
        return Err(Error::fatal(format!("HTTP {}: 인증/권한 오류입니다. 계정과 저장소 {} 의 업로드 권한을 확인하세요.", r.status, repr(repo))));
    }
    if r.status == 404 {
        return Err(Error::fatal(format!("HTTP 404: 저장소 {} 를 찾을 수 없습니다.", repr(repo))));
    }
    Ok(("failed", format!("HTTP {} {msg}", r.status)))
}

const KINDS: [(&str, &str); 5] = [
    ("maven", "Maven / Gradle 라이브러리"),
    ("npm", "npm 패키지"),
    ("pypi", "Python 패키지"),
    ("apt", "Ubuntu 패키지"),
    ("docker", "Docker 이미지"),
];

enum Work {
    Maven(String, PathBuf),
    Pypi(String, PathBuf),
    Apt(String, PathBuf),
    Npm(String, Vec<npm::Package>),
}

struct Results {
    uploaded: Vec<Value>,
    skipped: Vec<Value>,
    failed: Vec<Value>,
    done: usize,
}

pub fn normalize_url(text: &str) -> String {
    let url = text.trim_end_matches('/');
    if url.contains("://") { url.to_string() } else { format!("http://{url}") }
}

fn display_path(p: &str) -> String {
    if cfg!(windows) { p.replace('/', "\\") } else { p.to_string() }
}

/// --password → 환경 변수 NEXUS_PASSWORD → 터미널 입력. 계정이 있는데 셋 다 안 되면 오류.
pub fn login_password(user: Option<&str>, given: Option<&str>) -> Result<Option<String>, Error> {
    let password = given.map(str::to_string).or_else(|| std::env::var("NEXUS_PASSWORD").ok());
    let Some(user) = user.filter(|u| !u.is_empty() && password.is_none()) else { return Ok(password) };
    if !std::io::stdin().is_terminal() {
        return Err(Error::new("비밀번호가 필요합니다 (--password, 환경 변수 NEXUS_PASSWORD, 또는 터미널 입력)."));
    }
    crate::http::read_password(&format!("{user} 비밀번호: ")).map(Some).map_err(|e| Error::new(e.to_string()))
}

pub fn run(args: &Args) -> Result<i32, Error> {
    let root = std::path::absolute(&args.dir).unwrap_or_else(|_| PathBuf::from(&args.dir));
    if !root.is_dir() {
        return Err(Error::new(format!("디렉토리가 없습니다: {}", root.display())));
    }
    let password = login_password(args.user.as_deref(), args.password.as_deref())?;
    let url = normalize_url(&args.url);
    let user = args.user.as_deref();
    let client = HttpClient::new(args.no_proxy, user, password.as_deref(), 60, 3);

    let mut files = Vec::new();
    for (rel, path) in list_files(&root) {
        if rel.contains("-SNAPSHOT/") {
            warning!("SNAPSHOT 은 올리지 않습니다: {rel}");
            continue;
        }
        files.push((rel, path));
    }
    let lower_ends = |sfx: &'static [&'static str]| move |n: &str| sfx.iter().any(|s| n.to_lowercase().ends_with(s));
    let prefixed = |dir: &str, v: Vec<(String, PathBuf)>| -> Vec<(String, PathBuf)> {
        v.into_iter().map(|(r, p)| (format!("{dir}/{r}"), p)).collect()
    };
    let mut npm_files = prefixed("_npm", names_in(&root.join("_npm"), true, lower_ends(&[".tgz"])));
    let mut pypi_files = prefixed(
        "_pypi",
        names_in(&root.join("_pypi"), false, |n| [".whl", ".tar.gz", ".zip"].iter().any(|s| n.ends_with(s))),
    );
    let mut apt_files = prefixed("_apt", names_in(&root.join("_apt"), false, lower_ends(&[".deb"])));
    let mut images = match read_json(&root.join("_docker").join("images.json")) {
        Some(Value::Array(v)) => v,
        _ => Vec::new(),
    };
    let apt_repo = args.apt_repo.clone().unwrap_or_default();

    if let Some(kinds) = &args.kinds {
        // GUI 는 종류별 탭에서 그 종류만 올린다
        let wanted: BTreeSet<String> = kinds.split(',').map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty()).collect();
        let unknown: Vec<&String> = wanted.iter().filter(|k| !KINDS.iter().any(|(n, _)| n == k)).collect();
        if !unknown.is_empty() {
            let all: Vec<&str> = KINDS.iter().map(|(n, _)| *n).collect();
            return Err(Error::new(format!(
                "알 수 없는 종류: {} (가능: {})",
                unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
                all.join(", ")
            )));
        }
        let keep = |k: &str| wanted.contains(k);
        if !keep("maven") {
            files.clear();
        }
        if !keep("npm") {
            npm_files.clear();
        }
        if !keep("pypi") {
            pypi_files.clear();
        }
        if !keep("apt") {
            apt_files.clear();
        }
        if !keep("docker") {
            images.clear();
        }
        if files.is_empty() && npm_files.is_empty() && pypi_files.is_empty() && apt_files.is_empty() && images.is_empty() {
            let what: Vec<&str> = KINDS.iter().filter(|(n, _)| keep(n)).map(|(_, t)| *t).collect();
            return Err(Error::new(format!(
                "이 폴더에는 올릴 {} 이(가) 없습니다: {}\n오류: Step 1 에서 이 종류를 받은 폴더인지 확인하세요.",
                what.join(" / "),
                root.display()
            )));
        }
    }
    if files.is_empty() && npm_files.is_empty() && pypi_files.is_empty() && apt_files.is_empty() && images.is_empty() {
        return Err(Error::new(format!("업로드할 파일이 없습니다: {}", root.display())));
    }

    // 폴더에 들어 있는 종류마다 올릴 곳이 정해져 있어야 한다
    let given = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.is_empty());
    let missing: Vec<&str> = [
        (!files.is_empty(), given(&args.repo), "Maven / Gradle 라이브러리 → --repo (GUI: Maven repository)"),
        (!npm_files.is_empty(), given(&args.npm_repo), "npm 패키지 → --npm-repo (GUI: npm repository)"),
        (!pypi_files.is_empty(), given(&args.pypi_repo), "Python 패키지 → --pypi-repo (GUI: PyPI repository)"),
        (!apt_files.is_empty(), given(&args.apt_repo), "Ubuntu 패키지 → --apt-repo (GUI: APT repository)"),
        (!images.is_empty(), given(&args.docker_url), "Docker 이미지 → --docker-url (GUI: Docker registry address)"),
    ]
    .into_iter()
    .filter(|(have, target, _)| *have && !*target)
    .map(|(_, _, text)| text)
    .collect();
    if !missing.is_empty() {
        let lines: Vec<String> = missing.iter().map(|m| format!("오류:   {m}")).collect();
        return Err(Error::new(format!("이 폴더에 들어 있는 것 중 올릴 곳이 지정되지 않은 것이 있습니다.\n{}", lines.join("\n"))));
    }
    let docker_url = normalize_url(args.docker_url.as_deref().unwrap_or(""));

    let repo = args.repo.clone().unwrap_or_default();
    let npm_repo = args.npm_repo.clone().unwrap_or_default();
    let pypi_repo = args.pypi_repo.clone().unwrap_or_default();
    let base = format!("{url}/repository/{repo}/");
    if !files.is_empty() {
        println!("업로드 대상: {}개 파일 ({} MiB) → {base}", files.len(), mib(&files));
    }
    if !npm_files.is_empty() {
        println!("업로드 대상: npm 패키지 {}개 ({} MiB) → {url}/repository/{npm_repo}/", npm_files.len(), mib(&npm_files));
    }
    if !pypi_files.is_empty() {
        println!(
            "업로드 대상: Python 패키지 파일 {}개 ({} MiB) → {url}/repository/{pypi_repo}/",
            pypi_files.len(),
            mib(&pypi_files)
        );
    }
    let release = read_json(&root.join("_apt").join("sneakernet-apt.json"))
        .and_then(|v| v.get("release").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    if !apt_files.is_empty() {
        println!(
            "업로드 대상: Ubuntu 패키지 {}개 ({} MiB, Ubuntu {}) → {url}/repository/{apt_repo}/",
            apt_files.len(),
            mib(&apt_files),
            if release.is_empty() { "?" } else { &release }
        );
    }
    if !images.is_empty() {
        println!("업로드 대상: Docker 이미지 {}개 → {docker_url}", images.len());
    }
    // {저장소: 형식}, 순서는 Python 판의 dict 와 같게 (같은 저장소면 처음 것의 자리, 나중 것의 형식)
    let mut wanted: BTreeMap<String, &str> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for (have, r, fmt) in [
        (!files.is_empty(), &repo, "maven2"),
        (!npm_files.is_empty(), &npm_repo, "npm"),
        (!pypi_files.is_empty(), &pypi_repo, "pypi"), (!apt_files.is_empty(), &apt_repo, "apt")] {
        if have {
            if !order.contains(r) {
                order.push(r.clone());
            }
            wanted.insert(r.clone(), fmt);
        }
    }
    let quick = HttpClient::new(args.no_proxy, user, password.as_deref(), 20, 0);
    if !order.is_empty() || !args.dry_run {
        envinfo::nexus(&quick, &url);
    }
    if args.dry_run {
        let mut checks = if order.is_empty() { Vec::new() } else { check_nexus(&quick, &url, &wanted, &order, user) };
        if !apt_files.is_empty() && !checks.iter().any(|(s, _)| *s == State::Failed) {
            checks.push(apt_release_check(&quick, &url, &apt_repo, &release));
        }
        if !images.is_empty() {
            let registry = docker::Registry::new(args.no_proxy, user, password.as_deref(), 20, 0);
            checks.extend(docker::check(&registry, &docker_url, user));
        }
        return Ok(report_checks(&checks));
    }

    if !order.is_empty() {
        preflight(&client, &url, &wanted, &order)?;
    }
    if !apt_files.is_empty() {
        let (state, text) = apt_release_check(&client, &url, &apt_repo, &release);
        match state {
            State::Failed => return Err(Error::new(text)),
            State::Unknown => warning!("{text}"),
            State::Ok => {}
        }
    }

    let has_apt = !apt_files.is_empty();
    let total = files.len() + pypi_files.len() + apt_files.len() + npm_files.len();
    let results = Mutex::new(Results { uploaded: Vec::new(), skipped: Vec::new(), failed: Vec::new(), done: 0 });
    let record = |rel: &str, state: &str, detail: String| {
        let mut r = results.lock().unwrap();
        if state == "failed" {
            error!("실패: {rel} ({detail})");
        }
        let entry = json!({"path": rel, "detail": detail});
        match state {
            "uploaded" => r.uploaded.push(entry),
            "skipped" => r.skipped.push(entry),
            _ => r.failed.push(entry),
        }
        r.done += 1;
        if r.done.is_multiple_of(200) {
            println!("  진행 {}/{total}", r.done);
        }
    };

    // npm 은 패키지마다 한 작업으로 묶는다 (한 패키지의 버전들을 낮은 것부터 차례로 올려야 latest 가 맞다)
    let mut npm_groups: BTreeMap<String, Vec<npm::Package>> = BTreeMap::new();
    for (rel, path) in &npm_files {
        match npm::manifest(rel, path) {
            Ok(p) => npm_groups.entry(p.name().to_string()).or_default().push(p),
            Err(e) => {
                error!("실패: {rel} ({})", e.message);
                results.lock().unwrap().failed.push(json!({"path": rel, "detail": e.message}));
            }
        }
    }

    let mut phases: BTreeMap<u8, Vec<Work>> = BTreeMap::new();
    for (rel, path) in files {
        phases.entry(priority(&rel)).or_default().push(Work::Maven(rel, path));
    }
    for (rel, path) in pypi_files {
        phases.entry(9).or_default().push(Work::Pypi(rel, path));
    }
    for (rel, path) in apt_files {
        phases.entry(9).or_default().push(Work::Apt(rel, path));
    }
    for (name, items) in npm_groups {
        phases.entry(9).or_default().push(Work::Npm(name, items));
    }
    let stop = AtomicBool::new(false);
    let fatal: Mutex<Option<Error>> = Mutex::new(None);
    for (_, items) in phases {
        let queue = Mutex::new(items.into_iter().collect::<VecDeque<_>>());
        std::thread::scope(|s| {
            for _ in 0..args.workers {
                s.spawn(|| {
                    loop {
                        let Some(work) = queue.lock().unwrap().pop_front() else { break };
                        if stop.load(Ordering::SeqCst) {
                            continue;
                        }
                        let (rel, outcome) = match work {
                            Work::Maven(rel, path) => {
                                let o = put_file(&client, &base, &rel, &path, args.check_exists);
                                (rel, o)
                            }
                            Work::Pypi(rel, path) => {
                                let o = post_component(&client, &url, &pypi_repo, "pypi", &path);
                                (rel, o)
                            }
                            Work::Apt(rel, path) => {
                                let o = post_component(&client, &url, &apt_repo, "apt", &path);
                                (rel, o)
                            }
                            Work::Npm(name, items) => {
                                let rels: Vec<String> = items.iter().map(|p| p.rel.clone()).collect();
                                match npm::publish(&client, &url, &npm_repo, &name, items) {
                                    Ok(outcome) => {
                                        for (r, state, detail) in outcome {
                                            record(&r, state, detail);
                                        }
                                    }
                                    Err(e) if e.fatal => {
                                        stop.store(true, Ordering::SeqCst);
                                        fatal.lock().unwrap().get_or_insert(e);
                                    }
                                    Err(e) => {
                                        for r in rels {
                                            record(&r, "failed", e.message.clone());
                                        }
                                    }
                                }
                                continue;
                            }
                        };
                        match outcome {
                            Ok((state, detail)) => record(&rel, state, detail),
                            Err(e) if e.fatal => {
                                stop.store(true, Ordering::SeqCst);
                                fatal.lock().unwrap().get_or_insert(e);
                            }
                            Err(e) => record(&rel, "failed", e.message),
                        }
                    }
                });
            }
        });
        if fatal.lock().unwrap().is_some() {
            break;
        }
    }
    let mut fatal = fatal.into_inner().unwrap();
    let mut r = results.into_inner().unwrap();

    let mut pulls = Vec::new();
    if !images.is_empty() && fatal.is_none() {
        let registry = docker::Registry::new(args.no_proxy, user, password.as_deref(), 120, 3);
        let mut out = Vec::new();
        match docker::push(&root, &images, &docker_url, &registry, &mut out) {
            Ok(p) => pulls = p,
            Err(e) => fatal = Some(Error::fatal(format!("Docker 이미지 업로드 실패: {}", e.message))),
        }
        for (state, path, detail) in out {
            let entry = json!({"path": path, "detail": detail});
            match state {
                "uploaded" => r.uploaded.push(entry),
                "skipped" => r.skipped.push(entry),
                _ => r.failed.push(entry),
            }
        }
    }

    let report = json!({"uploaded": r.uploaded, "skipped": r.skipped, "failed": r.failed});
    let text = serde_json::to_string_pretty(&report).unwrap();
    std::fs::write(&args.report, text).map_err(|e| Error::new(format!("보고서를 쓰지 못했습니다: {}: {e}", args.report)))?;
    println!(
        "완료: 업로드 {}, 건너뜀 {}, 실패 {} (상세: {})",
        r.uploaded.len(),
        r.skipped.len(),
        r.failed.len(),
        display_path(&args.report)
    );
    for name in &pulls {
        println!("  docker pull {name}");
    }
    if has_apt && fatal.is_none() {
        let rel = if release.is_empty() { "<Ubuntu 코드명>" } else { &release };
        println!(
            "\nUbuntu PC 에서 이 저장소를 쓰려면 (처음 한 번, 자세한 것은 README 의 \"Ubuntu (apt)\"):\n\
             \x20 1) Nexus 저장소의 서명 공개키를 /usr/share/keyrings/nexus-apt.gpg 로 둔다 (gpg --dearmor)\n\
             \x20 2) echo \"deb [signed-by=/usr/share/keyrings/nexus-apt.gpg] {url}/repository/{apt_repo}/ {rel} main\" | sudo tee /etc/apt/sources.list.d/nexus.list\n\
             \x20 3) sudo apt update  그리고  sudo apt install <패키지>"
        );
    }
    if let Some(e) = fatal {
        return Err(e);
    }
    Ok(if r.failed.is_empty() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_and_priority() {
        assert!(is_junk("maven-metadata-central.xml"));
        assert!(is_junk("a.jar.sha1"));
        assert!(!is_junk("a.jar"));
        assert_eq!(priority("a/B.POM"), 1);
        assert_eq!(priority("a/b.jar.asc"), 3);
    }

    #[test]
    fn repr_like_python() {
        assert_eq!(repr("abc"), "'abc'");
        assert_eq!(repr("it's"), "\"it's\"");
    }
}
