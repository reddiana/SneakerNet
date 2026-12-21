//! collect 명령: 입력 해석 → 수집 → 정규화 → 교차 해석 → 보강 → 반입용 디렉토리 출력.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::cache::{Cache, MavenProxy, default_dir, maven_key};
use crate::cli::{self, Opt, UsageError, flag, opt, opt_append};
use crate::common::{
    Config, Found, Gav, Missing, Platform, Repo, TempDir, Ticker, absolute, copy, copy_tree, file_name, host_platform, make_dir,
    mib, parallel, parse_coordinate, read_text, remove_dir, unique, walk, write,
};
use crate::docker_pull::{self, ImageRef};
use crate::enrich::{Enricher, Outcome};
use crate::gradle::{self, Gradle};
use crate::http::HttpClient;
use crate::maven::{self, Maven};
use crate::stage::{Stage, scan};
use crate::tools::Toolchain;
use crate::{Error, apt, envinfo, info, npm_fetch, pom, pypi, re, warning};

pub const OPTIONS: &[Opt] = &[
    opt_append("input", Some('i'), "FILE", "pom.xml, build.gradle[.kts], package.json / package-lock.json, requirements.txt (여러 번 지정 가능, 확장자로 구분)"),
    opt_append("coordinate", Some('c'), "G:A:V", "단일 종속성 좌표, 예: org.springframework:spring-core:6.1.0 (여러 번 지정 가능). classifier 가 있는 파일은 Maven 형식 g:a:type:classifier:v 나 Gradle 형식 g:a:v:classifier[@ext]"),
    opt_append("maven-repo", None, "URL", "기본 저장소(repos.json)에 없는 라이브러리를 찾을 Maven 저장소 주소 (여러 번 지정 가능, 로그인 없는 곳만)"),
    opt_append("npm", None, "NAME@VERSION", "npm 패키지, 예: express@4.19.2 (여러 번 지정 가능)"),
    opt_append("pypi", None, "NAME==VERSION", "Python 패키지, 예: requests==2.32.3 (여러 번 지정 가능)"),
    opt("python-versions", None, "X.Y[,X.Y]", "Python 패키지를 쓸 Python 버전, 쉼표 구분 (기본: 설치된 Python 의 버전)"),
    opt_append("apt", None, "NAME[=VERSION]", "Ubuntu 패키지, 예: zip 또는 zip=3.0-12ubuntu0.1 (여러 번 지정 가능). 종속성까지 모두 받는다"),
    opt("ubuntu-release", None, "CODENAME", "Ubuntu 패키지를 쓸 Ubuntu 버전, 예: jammy 또는 22.04 (기본: repos.json 의 apt.default_release)"),
    flag("apt-recommends", None, "Ubuntu 패키지의 Recommends 도 받는다 (apt install 의 기본 동작과 같아짐)"),
    opt_append("image", None, "NAME:TAG", "Docker 이미지, 예: nginx:1.27 또는 ghcr.io/org/app:1.0 (여러 번 지정 가능)"),
    opt("out", Some('o'), "OUT", "결과 디렉토리 (비어 있어야 함)"),
    opt("platforms", None, "PLATFORMS", "대상 플랫폼, 쉼표 구분 (기본: repos.json 의 default_platforms)"),
    opt("repos-config", None, "REPOS_CONFIG", "저장소/플랫폼 설정 파일 (기본: 실행 파일 옆의 repos.json, 없으면 내장 설정)"),
    opt("mvn-cmd", None, "MVN_CMD", "mvn 실행 파일 경로"),
    opt("gradle-cmd", None, "GRADLE_CMD", "gradle 실행 파일 경로"),
    opt("npm-cmd", None, "NPM_CMD", "npm 실행 파일 경로 (package-lock.json 없이 npm 패키지를 받을 때만 필요)"),
    opt("jdk-version", None, "N", "자동으로 받아 쓸 JDK 주 버전, 예: 17 (설치된 JDK 보다 우선)"),
    opt("maven-version", None, "X.Y.Z", "자동으로 받아 쓸 Maven 버전 (설치된 mvn 보다 우선)"),
    opt("gradle-version", None, "X.Y.Z", "자동으로 받아 쓸 Gradle 버전 (설치된 gradle 보다 우선)"),
    opt("node-version", None, "X.Y.Z", "자동으로 받아 쓸 Node.js 버전 (설치된 npm 보다 우선)"),
    flag("no-tool-download", None, "없는 JDK / Maven / Gradle / Node.js / Python 을 자동으로 받지 않음 (설치된 것만 사용)"),
    opt("maven-goals", None, "MAVEN_GOALS", "추가로 실행할 Maven 목표, 예: 'verify -DskipTests' (테스트 provider 등 수집용)"),
    flag("no-cross", None, "반대 도구용 교차 해석을 건너뜀 (빠르지만 덜 완전함)"),
    flag("no-losers", None, "충돌로 탈락한 버전의 POM/jar 를 수집하지 않음"),
    flag("no-proxy", None, "환경 변수의 HTTP 프록시를 무시"),
    opt("workers", None, "WORKERS", "보강 단계 동시 다운로드 수 (기본 8)"),
    opt("cache-dir", None, "CACHE_DIR", "다운로드 캐시 위치 (기본 %LOCALAPPDATA%\\sneakernet\\cache). 전에 받은 파일은 여기서 가져와 다시 받지 않는다"),
    flag("no-cache", None, "다운로드 캐시를 쓰지 않음 (모두 새로 받고 캐시에 넣지도 않음)"),
    opt("work-dir", None, "WORK_DIR", "작업 디렉토리 지정 (지정하면 삭제하지 않고 로그를 남김)"),
    flag("keep-work", None, "작업 디렉토리를 삭제하지 않음"),
    flag("force", None, "출력 디렉토리가 비어 있지 않으면 삭제 후 다시 만듦"),
];

pub struct Args {
    p: cli::Parsed,
    workers: usize,
}

impl Args {
    pub fn from(p: cli::Parsed) -> Result<Args, UsageError> {
        if p.get("out").is_none() {
            return Err(UsageError("the following arguments are required: --out/-o".into()));
        }
        let workers = match p.get("workers") {
            None => 8,
            Some(w) => w.trim().parse().map_err(|_| UsageError(format!("argument --workers: invalid int value: '{w}'")))?,
        };
        Ok(Args { p, workers })
    }

    /// 값이 있고 비어 있지 않을 때만
    fn get(&self, name: &str) -> Option<&str> {
        self.p.get(name).filter(|v| !v.is_empty())
    }

    fn list(&self, name: &str) -> Vec<String> {
        self.p.all(name).iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    }

    fn flag(&self, name: &str) -> bool {
        self.p.flag(name)
    }
}

// ----------------------------------------------------------------------- 입력 처리

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Maven,
    Gradle,
    Npm,
    Pypi,
}

fn classify(path: &Path) -> Result<Kind, Error> {
    let name = file_name(path).to_lowercase();
    let ends = |list: &[&str]| list.iter().any(|s| name.ends_with(s));
    Ok(match () {
        _ if ends(&[".gradle", ".gradle.kts"]) => Kind::Gradle,
        _ if ends(&[".xml", ".pom"]) => Kind::Maven,
        _ if ends(&[".json"]) => Kind::Npm,
        _ if ends(&[".txt"]) => Kind::Pypi,
        _ => {
            return Err(Error::new(format!(
                "입력 파일 형식을 알 수 없습니다 (pom.xml, build.gradle[.kts], package.json / package-lock.json, \
                 requirements.txt 중 하나여야 함): {}",
                path.display()
            )));
        }
    })
}

/// 단독 파일 해석이 실패하거나 불완전해질 수 있는 패턴을 미리 알려준다.
fn input_warnings(path: &Path, kind: Kind, text: &str) -> Vec<String> {
    let name = file_name(path);
    let mut warns = Vec::new();
    if kind == Kind::Maven {
        if re!(r"<relativePath>\s*[^<\s][^<]*</relativePath>").is_match(text) {
            warns.push(format!(
                "{name}: <relativePath> 로 로컬 parent POM 을 참조합니다. 파일 하나만 입력하면 \
                 parent 는 원격 저장소에서만 찾으므로 해석이 실패할 수 있습니다."
            ));
        }
        if text.contains("<modules>") {
            warns.push(format!("{name}: 멀티모듈 pom 입니다. 하위 모듈은 수집되지 않습니다."));
        }
        return warns;
    }
    if re!(r"\blibs\.[A-Za-z]").is_match(text) || text.contains("versionCatalogs") {
        warns.push(format!(
            "{name}: 버전 카탈로그(libs.versions.toml)를 사용합니다. \
             같은 위치의 gradle/libs.versions.toml 이 있으면 함께 복사해서 사용합니다."
        ));
    }
    if re!(r"(?m)^\s*apply\s+from\s*:").is_match(text) || text.contains("rootProject.file(") {
        warns.push(format!("{name}: 다른 파일을 참조하는 스크립트(apply from 등)입니다. 해석이 실패할 수 있습니다."));
    }
    warns
}

fn prepare_gradle(src: &Path, dest: &Path, warnings: &mut Vec<String>) -> Result<(), Error> {
    make_dir(dest)?;
    let kts = if file_name(src).to_lowercase().ends_with(".kts") { ".kts" } else { "" };
    copy(src, &dest.join(format!("build.gradle{kts}")))?;
    let beside = |name: &str| Some(src.with_file_name(name)).filter(|p| p.exists());
    let settings = beside("settings.gradle").or_else(|| beside("settings.gradle.kts"));
    let single = settings.as_ref().filter(|s| !re!(r"\binclude\b").is_match(&read_text(s)));
    match (single, &settings) {
        (Some(s), _) => copy(s, &dest.join(file_name(s)))?,
        (None, other) => {
            if let Some(s) = other {
                let name = file_name(s);
                warnings.push(format!("{name} 에 하위 프로젝트(include)가 있어 사용하지 않고 단일 프로젝트로 해석합니다."));
            }
            let quote = if kts.is_empty() { '\'' } else { '"' };
            write(&dest.join(format!("settings.gradle{kts}")), format!("rootProject.name = {quote}bundler-input{quote}\n"))?;
        }
    }
    if let Some(p) = beside("gradle.properties") {
        copy(&p, &dest.join("gradle.properties"))?;
    }
    let catalogs = std::fs::read_dir(src.with_file_name("gradle")).into_iter().flatten().flatten().map(|e| e.path());
    for toml in catalogs.filter(|p| p.extension().is_some_and(|e| e == "toml")) {
        make_dir(&dest.join("gradle"))?;
        copy(&toml, &dest.join("gradle").join(file_name(&toml)))?;
    }
    Ok(())
}

// ------------------------------------------------------------- 저장소에 있는지 확인

/// 저장소에 직접 묻는 것들 (없는 좌표 찾기, 실패 이유 설명)
struct Lookup<'a> {
    repos: &'a [Repo],
    client: &'a HttpClient,
    cache: &'a Cache,
}

/// text 에서 name 이 다른 이름의 일부가 아닌 채로 나오는가
fn has_word(text: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || "_.-".contains(c);
    text.match_indices(name)
        .any(|(i, _)| !text[..i].chars().next_back().is_some_and(part) && !text[i + name.len()..].chars().next().is_some_and(part))
}

impl Lookup<'_> {
    fn repo_names(&self) -> String {
        self.repos.iter().map(|r| r.id.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// 저장소 어디에도 없는 것이 확실한 파일(저장소 경로) → 설명('오류:' 를 뺀 줄).
    fn missing_files(&self, rels: &[&String]) -> Vec<(String, String)> {
        let absent = |rel: &&String| -> Result<bool, Error> {
            for r in self.repos {
                if self.client.head(&format!("{}{rel}", r.url))? != 404 {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let Ok(flags) = parallel(rels, 8, absent).into_iter().collect::<Result<Vec<_>, _>>() else { return Vec::new() };
        let gone = rels.iter().zip(flags).filter(|(_, gone)| *gone).map(|(rel, _)| rel);
        gone.map(|rel| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            (rel.to_string(), format!("저장소에 {name} 파일이 없습니다 (classifier 나 type 철자를 확인하세요)"))
        })
        .collect()
    }

    /// 한 곳에라도 있으면 더 묻지 않는다. packaging 을 주면 POM 을 받아 읽어 <packaging> 을 채운다.
    fn absent(&self, gav: &Gav, packaging: Option<&Mutex<HashMap<Gav, String>>>) -> Result<bool, Error> {
        for r in self.repos {
            let url = format!("{}{}", r.url, gav.file("pom"));
            let Some(packaging) = packaging else {
                let cached = maven_key(&url).is_some_and(|k| self.cache.has("maven", &k));
                if cached || self.client.head(&url)? != 404 {
                    return Ok(false);
                }
                continue;
            };
            let (code, body) = self.cache.maven_get(self.client, &url)?;
            if code == 200
                && let Some(p) = pom::parse(&body, &url)
            {
                packaging.lock().unwrap().insert(gav.clone(), p.packaging);
            }
            if code != 404 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 저장소에 없는 것이 확실한(모든 저장소가 404) 좌표 → 설명('오류:' 로 시작하는 줄들).
    ///
    /// packaging 이 필요한 까닭: parent / BOM 처럼 jar 가 없는(pom) 좌표는 Maven 에서 <type>pom</type>,
    /// Gradle 에서 platform() 으로 해석해야 한다.
    fn missing(&self, coords: &[Gav], source: &str, packaging: Option<&Mutex<HashMap<Gav, String>>>) -> Vec<(Gav, String)> {
        let ticker = (coords.len() > 20).then(|| Ticker::new("저장소에 있는지 확인: 좌표", coords.len()));
        if ticker.is_some() {
            info!("저장소에 있는지 확인: 좌표 {}개", coords.len());
        }
        let flags = parallel(coords, 8, |gav| {
            let absent = self.absent(gav, packaging);
            if let Some(t) = &ticker {
                t.step();
            }
            absent
        });
        // 저장소에 닿지 못하면 판단하지 않는다
        let Ok(flags) = flags.into_iter().collect::<Result<Vec<_>, _>>() else { return Vec::new() };
        let gone = coords.iter().zip(flags).filter(|(_, gone)| *gone);
        gone.map(|(gav, _)| (gav.clone(), self.describe(gav, source))).collect()
    }

    fn describe(&self, gav: &Gav, source: &str) -> String {
        // 빌드 파일에서 이 좌표가 적힌 곳을 알려 준다 (artifact 이름이 있는 줄, 가능하면 버전도 가까이 있는 줄)
        let lines: Vec<&str> = source.lines().collect();
        let hits: Vec<usize> = (0..lines.len()).filter(|&i| has_word(lines[i], &gav.artifact)).collect();
        let near = hits.iter().find(|&&i| lines[i..lines.len().min(i + 3)].join("\n").contains(&gav.version));
        let place = near.or(hits.first()).map(|i| format!(" ({}번째 줄)", i + 1)).unwrap_or_default();
        let mut versions = Vec::new();
        for r in self.repos {
            let url = format!("{}{}/{}/maven-metadata.xml", r.url, gav.group.replace('.', "/"), gav.artifact);
            if let Ok(resp) = self.client.get(&url)
                && resp.status == 200
            {
                let text = String::from_utf8_lossy(&resp.body).to_string();
                versions.extend(re!(r"<version>\s*([^<\s]+)\s*</version>").captures_iter(&text).map(|c| c[1].to_string()));
            }
        }
        let versions = unique(versions);
        if versions.is_empty() {
            return format!("오류: 이런 라이브러리는 없습니다: {gav}{place}\n오류:   group 과 artifact 의 철자를 확인하세요.");
        }
        let recent = &versions[versions.len().saturating_sub(8)..]; // 메타데이터에 적힌 순서(출시 순)
        let mut text = format!(
            "오류: 버전 {} 은(는) 없습니다: {gav}{place}\n오류:   {}:{} 의 최근 버전: {}",
            gav.version,
            gav.group,
            gav.artifact,
            recent.join(", ")
        );
        // 1.8.3.redhat-7 처럼 빌드 번호만 다른 판이 있으면 그것도 보여 준다 (최근 버전 목록에는 잘 안 나온다)
        if let Some(base) = re!(r"^\d+(?:\.\d+)+").find(&gav.version).map(|m| m.as_str()) {
            let like = |v: &&String| v.strip_prefix(base).is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_digit()));
            let same: Vec<&str> = versions.iter().filter(|v| !recent.contains(v)).filter(like).map(String::as_str).collect();
            if !same.is_empty() {
                text += &format!("\n오류:   {base} 의 다른 판: {}", same[same.len().saturating_sub(8)..].join(", "));
            }
        }
        text
    }

    /// 좌표 해석이 실패한 이유에 나온 "찾지 못한" 좌표 중 저장소에 정말 없는 것을 설명하는 줄들.
    ///
    /// Maven 은 오류에 저장소 하나(central 등)만 적어 다른 저장소는 안 본 것처럼 보이므로, 모든 저장소에 직접 물어본다.
    fn missing_dependencies(&self, gav: &Gav, whys: &[String]) -> Vec<String> {
        let suspects: Vec<Gav> = not_found_gavs(&whys.join("\n")).into_iter().filter(|g| g != gav).collect();
        let missing = self.missing(&suspects, "", None);
        if missing.is_empty() {
            return Vec::new();
        }
        let names = self.repo_names();
        let mut lines =
            vec![format!("오류:   {gav} 이(가) 요구하는 것이 설정된 저장소 어디에도 없습니다 (찾아본 저장소: {names}):")];
        for (_, text) in missing {
            lines.extend(text.lines().map(|l| format!("오류:     {}", l.trim_start_matches("오류:").trim())));
        }
        lines
    }

    /// 빌드 파일 해석 실패가 저장소에 없는 좌표 때문이면 그 사실을 앞세운 오류로 바꾼다.
    fn explain_failure(&self, error: Error, path: &Path, logfile: &Path) -> Error {
        let source = read_text(path);
        let mut suspects = not_found_gavs(&format!("{}\n{}", error.message, read_text(logfile)));
        // Maven 은 첫 번째 실패만 알려 주므로, 파일에 버전까지 적힌 좌표도 함께 확인해 한 번에 모두 보여 준다.
        suspects.extend(pom_literal_gavs(&source));
        let missing = self.missing(&unique(suspects), &source, None);
        if missing.is_empty() {
            return error;
        }
        let mut lines: Vec<String> = missing.into_iter().map(|(_, text)| text).collect();
        let unplaced = lines.iter().any(|m| !m.lines().next().unwrap_or("").contains("번째 줄)"));
        lines.push(format!("오류: 찾아본 저장소: {}", self.repo_names()));
        if unplaced {
            lines.push("오류: 줄 번호가 없는 좌표는 이 파일에 직접 적힌 것이 아니라 다른 라이브러리가 요구하는 것입니다.".into());
        }
        Error::new(format!(
            "{} 이(가) 요구하는 좌표가 저장소에 없습니다: {}\n{}\n오류: 전체 로그: {}",
            file_name(path),
            path.display(),
            lines.join("\n"),
            logfile.display()
        ))
    }
}

/// Maven/Gradle 출력에서 찾지 못했다는 좌표를 뽑는다 (group:artifact[:type[:classifier]]:version).
/// 프로젝트 자신의 좌표나 플러그인 goal 은 잡지 않도록 문장별로 맞춘다.
fn not_found_gavs(text: &str) -> Vec<Gav> {
    let rules = [
        re!(r"Could not find artifact ([\w.\-]+(?::[\w.\-]+){2,4})"),
        re!(r"([\w.\-]+(?::[\w.\-]+){2,4}) \(absent\)"),
        re!(r"([\w.\-]+(?::[\w.\-]+){2,4}) was not found in "),
        re!(r"Plugin ([\w.\-]+(?::[\w.\-]+){2}) or one of its dependencies could not be resolved"),
        re!(r"Could not find ([\w.\-]+:[\w.\-]+:[\w.\-]+)"),
    ];
    let found = rules.iter().flat_map(|rx| rx.captures_iter(text)).map(|c| {
        let parts: Vec<&str> = c.get(1).unwrap().as_str().trim_end_matches('.').split(':').collect();
        Gav::new(parts[0], parts[1], parts[parts.len() - 1])
    });
    unique(found)
}

/// pom.xml 본문에 groupId/artifactId/version 이 나란히 적힌 좌표 (버전의 ${속성} 은 같은 파일의 값으로 바꾼다).
fn pom_literal_gavs(source: &str) -> Vec<Gav> {
    let read = |root: roxmltree::Node| {
        let props: HashMap<String, String> = pom::properties(root).into_iter().collect();
        // 프로젝트 자신의 좌표는 빼고 parent / dependency / plugin / extension 만 본다
        let wanted = ["parent", "dependency", "plugin", "extension"];
        let found = root.descendants().filter(|e| e.is_element() && wanted.contains(&e.tag_name().name())).filter_map(|e| {
            let (mut g, a) = (pom::text(e, "groupId"), pom::text(e, "artifactId"));
            if g.is_empty() && e.tag_name().name() == "plugin" {
                g = "org.apache.maven.plugins".into();
            }
            let v = pom::resolve_props(&pom::text(e, "version"), &props)?;
            let odd = v.ends_with("-SNAPSHOT") || v.contains(['[', '(', ',']);
            (!g.is_empty() && !a.is_empty() && !v.is_empty() && !odd && !g.contains("${") && !a.contains("${"))
                .then(|| Gav::new(&g, &a, &v))
        });
        unique(found)
    };
    if !source.trim_start().starts_with('<') {
        return Vec::new(); // build.gradle
    }
    pom::with_xml(source.as_bytes(), read).unwrap_or_default()
}

// ------------------------------------------------------------------------- Maven / Gradle

struct Java<'a> {
    args: &'a Args,
    cfg: &'a Config,
    platforms: &'a [Platform],
    inputs: Vec<(PathBuf, Kind)>,
    coords: Vec<Gav>,
    pom_only: BTreeSet<Gav>, // jar 가 없는 좌표 (parent / BOM)
    out: &'a Path,
    work: &'a Path,
    lookup: &'a Lookup<'a>,
    chain: &'a Toolchain,
    cache: Arc<Cache>,
}

/// Maven / Gradle 입력과 단일 좌표를 해석해 stage 에 모으고 보강한다.
///
/// 캐시가 켜져 있으면 mvn / gradle 은 저장소 대신 캐시 프록시를 본다. 직접 확인과 보강은 원래 주소로 한다.
fn collect_java(
    job: Java, warnings: &mut Vec<String>, failed: &mut Missing, coord_files: &[(String, String)],
) -> Result<(PathBuf, Outcome), Error> {
    let args = job.args;
    let no_proxy = args.flag("no-proxy");
    let proxy = match job.cache.root {
        Some(_) => Some(MavenProxy::start(job.cache.clone(), HttpClient::new(no_proxy, None, None, 60, 3))?),
        None => None,
    };
    let tool_repos = proxy.as_ref().map(|p| p.repos(&job.cfg.repos)).unwrap_or(job.cfg.repos.clone());
    let unmap = |text: &str| proxy.as_ref().map(|p| p.unmap(text)).unwrap_or(text.to_string());
    let logs = job.work.join("logs");
    let host = host_platform();
    let mut stage = Stage { root: job.work.join("stage"), ..Default::default() };
    make_dir(&stage.root)?;
    let cross = !args.flag("no-cross");
    let both = cross || !job.coords.is_empty(); // 교차 해석과 좌표 해석에는 두 도구가 다 필요하다
    job.chain.use_java()?;
    let has = |kind: Kind| job.inputs.iter().any(|(_, k)| *k == kind);
    let need = |kind: Kind| has(kind) || (both && job.chain.download); // 자동 받기가 켜져 있으면 받아서라도 갖춘다
    let mvn = job.chain.program("mvn", args.get("mvn-cmd"), need(Kind::Maven))?;
    let grd = job.chain.program("gradle", args.get("gradle-cmd"), need(Kind::Gradle))?;
    if !job.coords.is_empty() && mvn.is_none() && grd.is_none() {
        return Err(Error::new("--coordinate 는 mvn 또는 gradle 이 필요합니다."));
    }
    let mvn = mvn.as_ref().map(|program| Maven { program, work: job.work, logs: &logs, repos: &tool_repos, host: &host });
    let fallback = || job.chain.gradle_java();
    let grd = grd.as_ref().map(|program| Gradle {
        program,
        work: job.work,
        logs: &logs,
        repos: &tool_repos,
        host: &host,
        proxy: proxy.as_ref().map(|p| p.base.as_str()),
        fallback: &fallback,
    });
    let import = |stage: &mut Stage| -> Result<(), Error> {
        info!("받은 파일을 반입 폴더 구조로 모으는 중");
        stage.import_maven(&job.work.join("m2"))?;
        stage.import_gradle(&job.work.join("gradle-home"))
    };

    let mut maven_losers = BTreeSet::new();
    let (mut gradle_requested, mut gradle_selected) = (BTreeSet::new(), BTreeSet::new());
    let mut roots_for_gradle = BTreeSet::new(); // Maven 입력 → Gradle 소비자를 위해 Gradle 로 교차 해석
    let mut roots_for_maven = BTreeSet::new(); // Gradle 입력 → Maven 소비자를 위해 Maven 으로 교차 해석

    // ---- 1) 입력 파일별 1차 해석 (입력한 도구로, 플랫폼마다 한 번씩)
    for (i, (path, kind)) in job.inputs.iter().enumerate() {
        warnings.extend(input_warnings(path, *kind, &read_text(path)));
        let project = job.work.join("projects").join(i.to_string());
        let folder = path.parent().map(file_name).unwrap_or_default();
        let sample = |tool: &str| {
            let folder = if folder.is_empty() { tool } else { &folder };
            copy_tree(&project, &job.out.join("_samples").join(format!("{i:02}-{folder}-{tool}")))
        };
        let explain = |e: Error, log: PathBuf| job.lookup.explain_failure(Error::new(unmap(&e.message)), path, &log);
        if *kind == Kind::Maven {
            make_dir(&project)?;
            let pom = project.join("pom.xml");
            copy(path, &pom)?;
            sample("maven")?;
            let mvn = mvn.as_ref().expect("Maven 입력에는 mvn 이 있다");
            for p in job.platforms {
                let (direct, losers) =
                    mvn.project(&pom, p, args.get("maven-goals")).map_err(|e| explain(e, mvn.project_log(p)))?;
                roots_for_gradle.extend(direct.into_iter().chain(losers.iter().cloned()));
                maven_losers.extend(losers);
            }
        } else {
            prepare_gradle(path, &project, warnings)?;
            sample("gradle")?;
            let grd = grd.as_ref().expect("Gradle 입력에는 gradle 이 있다");
            for p in job.platforms {
                let r = grd.project(&project, p).map_err(|e| explain(e, grd.log(&format!("project-{}", p.key))))?;
                gradle_requested.extend(r.requested);
                gradle_selected.extend(r.selected);
                roots_for_maven.extend(r.direct);
            }
        }
    }
    import(&mut stage)?;

    // ---- 2) 단일 좌표: 두 도구가 각자 해석
    if !job.coords.is_empty() {
        let sample = job.out.join("_samples").join("coordinates");
        make_dir(&sample)?;
        write(&sample.join("pom.xml"), maven::synthetic_pom(&job.coords))?;
        write(&sample.join("build.gradle"), gradle::sample_build(&job.coords))?;
        write(&sample.join("settings.gradle"), "rootProject.name = 'coordinates'\n")?;
        if mvn.is_none() || grd.is_none() {
            warnings.push("mvn 또는 gradle 이 없어 좌표를 한 가지 도구로만 해석했습니다. 반대 도구용 메타데이터는 보강 단계에서만 채워집니다.".into());
        }
        // 좌표 하나가 실패해도 나머지는 받는다. 실패한 좌표는 도구와 이유를 붙여 끝에 모아 보여 준다.
        let coords: BTreeSet<Gav> = job.coords.iter().cloned().collect();
        let mut reasons: BTreeMap<Gav, Vec<String>> = BTreeMap::new();
        for p in job.platforms {
            let tag = format!("coords-{}", p.key);
            let mut note = |tool: &str, log: PathBuf, whys: BTreeMap<Gav, String>| {
                for (gav, why) in whys {
                    let text = format!("{tool} [{}]: {} (로그: {})", p.key, unmap(&why), log.display());
                    reasons.entry(gav).or_default().push(text);
                }
            };
            if let Some(mvn) = &mvn {
                note("Maven", mvn.coordinates_log(&tag), mvn.coordinates(&coords, Some(p), &tag, &job.pom_only, true)?);
            }
            if let Some(grd) = &grd {
                note("Gradle", grd.log(&tag), grd.coordinates(&coords, Some(p), &tag, &job.pom_only, true)?);
            }
        }
        for (gav, whys) in reasons {
            let mut lines = vec![format!("오류: 해석하지 못했습니다: {gav}")];
            lines.extend(job.lookup.missing_dependencies(&gav, &whys));
            lines.extend(unique(whys).iter().map(|w| format!("오류:   {w}")));
            failed.push((gav.to_string(), lines.join("\n")));
        }
        import(&mut stage)?;
    }

    // ---- 3) 교차 해석: 입력하지 않은 쪽 도구로 직접 의존성과 탈락 버전을 해석
    let gradle_losers: BTreeSet<Gav> = gradle_requested.difference(&gradle_selected).cloned().collect();
    if cross {
        roots_for_maven.extend(gradle_losers.iter().cloned());
        let jar = |f: &String| [".jar", ".aar", ".war"].iter().any(|s| f.ends_with(s));
        let have = scan(&stage.root);
        let no_jar = |roots: &BTreeSet<Gav>| -> BTreeSet<Gav> {
            roots.iter().filter(|g| have.get(g).is_some_and(|files| !files.iter().any(jar))).cloned().collect()
        };
        match &grd {
            _ if roots_for_gradle.is_empty() => {}
            Some(g) => drop(g.coordinates(&roots_for_gradle, None, "cross", &no_jar(&roots_for_gradle), false)?),
            None => warnings.push("gradle 이 없어 Gradle 소비자용 교차 해석을 건너뛰었습니다.".into()),
        }
        match &mvn {
            _ if roots_for_maven.is_empty() => {}
            Some(m) => drop(m.coordinates(&roots_for_maven, None, "cross", &no_jar(&roots_for_maven), false)?),
            None => warnings.push("mvn 이 없어 Maven 소비자용 교차 해석을 건너뛰었습니다.".into()),
        }
        import(&mut stage)?;
    }

    // ---- 4) 보강: POM/parent/BOM, .module, 대표 아티팩트, 네이티브, 탈락 버전
    let mut seeds: BTreeSet<Gav> = scan(&stage.root).into_keys().collect();
    if !args.flag("no-losers") {
        seeds.extend(maven_losers.into_iter().chain(gradle_losers));
    }
    seeds.retain(|g| !g.is_snapshot());
    let client = HttpClient::new(no_proxy, None, None, 60, 3);
    info!("보강 시작: GAV {}개", seeds.len());
    if !stage.snapshots.is_empty() {
        let shown: Vec<&str> = stage.snapshots.iter().take(5).map(String::as_str).collect();
        warnings.push(format!(
            "SNAPSHOT 버전 {}개는 반입 대상에서 제외했습니다: {}",
            stage.snapshots.len(),
            shown.join(", ")
        ));
    }
    let root = stage.root.clone();
    let hints = job.cfg.data.get("native_hints");
    let enricher = Enricher::new(&mut stage, &job.cfg.repos, &client, job.platforms, hints, &job.cache);
    enricher.run(seeds, args.workers);
    for (rel, text) in coord_files {
        // 좌표에 적은 classifier / type 파일
        if !enricher.fetch(rel, "classifier") {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            failed.push((text.clone(), format!("오류: {text} - {name} 를 받지 못했습니다")));
        }
    }
    Ok((root, enricher.finish()))
}

// ------------------------------------------------------------------------- 본 처리

/// 추가한 저장소에 접속되는지 먼저 본다. 주소를 잘못 적으면 그 저장소의 것만 '없는 라이브러리'로 나오기 때문이다.
///
/// 저장소 첫 주소는 404 / 403 을 주는 곳이 많아 응답 코드는 보지 않고, 접속 자체가 안 될 때만 멈춘다.
fn check_extra_repositories(added: &[Repo], client: &HttpClient) -> Result<(), Error> {
    for r in added {
        client.head(&r.url).map_err(|e| {
            Error::new(format!("추가한 Maven 저장소에 접속할 수 없습니다: {}\n오류: {}", r.url, e.message))
        })?;
    }
    Ok(())
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.into() }
}

/// 보고서와 _artifacts.csv 에 들어갈 것
#[derive(Default)]
struct Report {
    lines: Vec<String>,
    rows: Vec<(String, u64, String)>, // 경로, 크기, 출처
    warnings: Vec<String>,
    problems: Vec<String>,
    failed: Missing,
}

impl Report {
    /// npm / PyPI / apt / Docker 가 out/<folder> 에 모은 것을 더한다.
    fn section(&mut self, out: &Path, folder: &str, label: String, found: Found) {
        let files = walk(&out.join(folder));
        let sizes = files.iter().map(|(rel, p)| (rel, p.metadata().map(|m| m.len()).unwrap_or(0)));
        let rows: Vec<_> = sizes.map(|(rel, size)| (format!("{folder}/{rel}"), size, folder[1..].to_string())).collect();
        self.lines.push(format!("{label}, {:.1} MiB", mib(rows.iter().map(|r| r.1).sum())));
        self.rows.extend(rows);
        self.warnings.extend(found.warnings);
        self.problems.extend(found.problems);
        self.failed.extend(found.failed);
    }
}

/// 직접 적은 것 (좌표에는 classifier / type 파일이 붙어 있을 수 있다)
struct Specs {
    coords: Vec<(String, Gav, Option<String>)>, // 적은 글, 좌표, 추가로 받을 파일
    npm: Vec<npm_fetch::Spec>,
    pypi: Vec<String>,
    images: Vec<ImageRef>,
    apt: Vec<String>,
}

impl Specs {
    fn is_empty(&self) -> bool {
        self.coords.is_empty() && self.npm.is_empty() && self.pypi.is_empty() && self.images.is_empty() && self.apt.is_empty()
    }
}

pub fn run(args: &Args) -> Result<i32, Error> {
    let mut cfg = Config::load(args.get("repos-config"))?;
    let added = cfg.add_repositories(&args.list("maven-repo"))?;
    let platforms = cfg.select_platforms(args.get("platforms"))?;
    let no_proxy = args.flag("no-proxy");
    let new_client = || HttpClient::new(no_proxy, None, None, 60, 3);

    let inputs: Vec<PathBuf> = args.p.all("input").iter().map(|p| absolute(p)).collect();
    let mut specs = Specs {
        coords: Vec::new(),
        npm: args.p.all("npm").iter().map(|s| npm_fetch::parse_spec(s)).collect::<Result<_, _>>()?,
        pypi: args.list("pypi"),
        images: args.p.all("image").iter().map(|s| ImageRef::parse(s)).collect::<Result<_, _>>()?,
        apt: unique(args.list("apt")),
    };
    for text in args.list("coordinate") {
        let (gav, file) = parse_coordinate(&text)?;
        specs.coords.push((text, gav, file));
    }
    for s in &specs.apt {
        apt::parse_spec(s)?; // 형식 오류는 아무것도 받기 전에
    }
    if inputs.is_empty() && specs.is_empty() {
        return Err(Error::new(
            "받을 것이 없습니다. --input (pom.xml / build.gradle / package.json / requirements.txt), \
             --coordinate (group:artifact:version), --npm (이름@버전), --pypi (이름==버전), \
             --apt (Ubuntu 패키지), --image (이름:태그) 중 하나가 필요합니다.",
        ));
    }
    if let Some(p) = inputs.iter().find(|p| !p.is_file()) {
        return Err(Error::new(format!("입력 파일이 없습니다: {}", p.display())));
    }
    let inputs = inputs.into_iter().map(|p| classify(&p).map(|k| (p, k))).collect::<Result<Vec<_>, _>>()?;
    let of = |kind: Kind| -> Vec<PathBuf> { inputs.iter().filter(|(_, k)| *k == kind).map(|(p, _)| p.clone()).collect() };
    let java_inputs: Vec<(PathBuf, Kind)> =
        inputs.iter().filter(|(_, k)| matches!(k, Kind::Maven | Kind::Gradle)).cloned().collect();
    let npm_registry = cfg.url("npm_registry", "https://registry.npmjs.org/");
    let pypi_index = cfg.url("pypi_index", "https://pypi.org/simple/");
    let mut python_versions = pypi::parse_versions(args.get("python-versions").unwrap_or(""))?;
    let versions =
        [("jdk", "jdk-version"), ("maven", "maven-version"), ("gradle", "gradle-version"), ("node", "node-version")];
    let chain = Toolchain::new(&cfg, &versions.map(|(n, o)| (n, args.get(o))), !args.flag("no-tool-download"), no_proxy)?;

    // 직접 적은 것이 저장소에 있는지 먼저 확인한다. 없는 것은 빼고 나머지를 받는다 (모두 없으면 받지 않고 끝낸다).
    let checker = HttpClient::new(no_proxy, None, None, 20, 1);
    let cache_dir = args.get("cache-dir").map(absolute).unwrap_or_else(default_dir);
    let cache = Arc::new(Cache::new((!args.flag("no-cache")).then_some(cache_dir)));
    if !specs.coords.is_empty() || !java_inputs.is_empty() {
        check_extra_repositories(&added, &checker)?;
    }
    let mut report = Report::default();
    let mut plan = None;
    if !specs.apt.is_empty() {
        // 색인을 받아 종속성까지 정해 둔다 (저장소에 없는 것은 아래에서 함께 뺀다)
        let settings = apt::Settings::new(&cfg);
        let release = apt::release_codename(args.get("ubuntu-release"), &settings.default_release)?;
        let recommends = args.flag("apt-recommends");
        plan = Some(apt::plan(&specs.apt, &release, &platforms, &settings, &new_client(), recommends, &cache)?);
    }
    let lookup = Lookup { repos: &cfg.repos, client: &checker, cache: &cache };
    let packaging = Mutex::new(HashMap::new());
    let absent = drop_missing(&mut specs, &lookup, &packaging, &npm_registry, &pypi_index, no_proxy, plan.as_ref(), &mut report);
    if !absent.is_empty() {
        if inputs.is_empty() && specs.is_empty() {
            return Err(Error::new(format!("적은 것이 모두 저장소에 없어 다운로드를 시작하지 않았습니다.\n{}", absent.join("\n"))));
        }
        warning!("저장소에 없는 {}개는 빼고 받습니다 (끝에 다시 보여 줍니다).", report.failed.len());
    }

    let out = absolute(args.get("out").unwrap_or("."));
    if std::fs::read_dir(&out).is_ok_and(|mut d| d.next().is_some()) {
        if !args.flag("force") {
            return Err(Error::new(format!(
                "출력 디렉토리가 비어 있지 않습니다: {}  (--force 로 삭제 후 다시 만들 수 있습니다)",
                out.display()
            )));
        }
        remove_dir(&out)?;
    }
    make_dir(&out)?;
    let given_work = args.get("work-dir").map(absolute);
    let work = match &given_work {
        Some(work) => {
            remove_dir(work)?;
            make_dir(work)?;
            work.clone()
        }
        None => {
            // 실패하면 로그를 볼 수 있게 남겨 두고, 끝까지 가면 아래에서 지운다
            let tmp = std::mem::ManuallyDrop::new(TempDir::new(&std::env::temp_dir(), "snk-")?);
            tmp.0.clone()
        }
    };

    let names: Vec<&str> = platforms.iter().map(|p| p.key.as_str()).collect();
    report.lines.push(format!("플랫폼: {}", names.join(", ")));
    report.lines.extend(added.iter().map(|r| format!("추가한 Maven 저장소: {} = {}", r.id, r.url)));

    // ---- Maven / Gradle
    if !java_inputs.is_empty() || !specs.coords.is_empty() {
        let packaging = packaging.into_inner().unwrap();
        let mut files: Vec<(String, String)> = Vec::new();
        for (text, _, file) in &specs.coords {
            if let Some(rel) = file.as_ref().filter(|f| !files.iter().any(|(r, _)| r == *f)) {
                files.push((rel.clone(), text.clone()));
            }
        }
        let job = Java {
            args,
            cfg: &cfg,
            platforms: &platforms,
            inputs: java_inputs,
            coords: unique(specs.coords.iter().map(|c| c.1.clone())),
            pom_only: packaging.into_iter().filter(|(_, p)| p == "pom").map(|(g, _)| g).collect(),
            out: &out,
            work: &work,
            lookup: &lookup,
            chain: &chain,
            cache: cache.clone(),
        };
        let (stage, outcome) = collect_java(job, &mut report.warnings, &mut report.failed, &files)?;
        for (rel, path) in walk(&stage) {
            let target = out.join(&rel);
            make_dir(target.parent().unwrap_or(&out))?;
            copy(&path, &target)?;
            let origin = outcome.origins.get(&rel).cloned().unwrap_or("resolver".into());
            report.rows.push((rel, path.metadata().map(|m| m.len()).unwrap_or(0), origin));
        }
        report.lines.push(format!(
            "아티팩트(GAV) {}개, 파일 {}개, {:.1} MiB",
            scan(&stage).len(),
            report.rows.len(),
            mib(report.rows.iter().map(|r| r.1).sum())
        ));
        let counts: Vec<String> = outcome.counts.iter().map(|(k, v)| format!("{k} {v}")).collect();
        let counts = if counts.is_empty() { "없음".into() } else { counts.join(", ") };
        report.lines.push(format!("보강으로 추가: {counts}"));
        report.warnings.extend(outcome.warnings.into_iter().take(50));
        report.problems.extend(outcome.problems);
    }

    // ---- npm / PyPI / Ubuntu / Docker: 각자 _npm, _pypi, _apt, _docker 에 모은다 ('_' 로 시작해 Maven 업로드 대상과 섞이지 않는다)
    let client = new_client();
    if !of(Kind::Npm).is_empty() || !specs.npm.is_empty() {
        let job = npm_fetch::Job {
            inputs: of(Kind::Npm),
            specs: specs.npm,
            out: &out,
            work: &work,
            registry: &npm_registry,
            platforms: &platforms,
            client: &client,
            workers: args.workers,
            no_proxy,
            cache: &cache,
        };
        let locate = || chain.program("npm", args.get("npm-cmd"), true).map(|p| p.expect("needed 이면 있다"));
        let found = npm_fetch::collect(&job, locate)?;
        report.section(&out, "_npm", format!("npm 패키지 {}개", found.count), found);
    }
    if !of(Kind::Pypi).is_empty() || !specs.pypi.is_empty() {
        if python_versions.is_empty() {
            python_versions = vec![chain.default_python_version()];
        }
        let job = pypi::Job {
            inputs: of(Kind::Pypi),
            specs: specs.pypi,
            out: &out,
            work: &work,
            index: &pypi_index,
            platforms: &platforms,
            versions: &python_versions,
            no_proxy,
        };
        let found = pypi::collect(&job, &chain.python()?)?;
        let label = format!("PyPI 파일 {}개 (Python {})", found.count, python_versions.join(", "));
        report.section(&out, "_pypi", label, found);
    }
    if let Some(plan) = plan.filter(|_| !specs.apt.is_empty()) {
        let mut found = apt::collect(&plan, &out, &client, args.workers, &cache)?;
        let label = format!("Ubuntu 패키지 {}개 (Ubuntu {}, {})", found.count, plan.release, plan.arches.join(", "));
        found.failed = plan.failed;
        found.warnings = plan.warnings;
        report.section(&out, "_apt", label, found);
    }
    if !specs.images.is_empty() {
        let found = docker_pull::collect(&specs.images, &out, &work, &platforms, no_proxy, args.workers, &cache)?;
        let wanted = docker_pull::wanted_platforms(&platforms).join(", ");
        report.section(&out, "_docker", format!("Docker 이미지 {}개 ({wanted})", found.count), found);
    }

    // ---- 출력
    let Report { mut lines, rows, warnings, problems, failed } = report;
    let csv: String = std::iter::once("path,size,origin\r\n".to_string())
        .chain(rows.iter().map(|(rel, size, origin)| format!("{},{size},{}\r\n", csv_field(rel), csv_field(origin))))
        .collect();
    write(&out.join("_artifacts.csv"), csv)?;
    lines.extend(chain.used().iter().map(|t| format!("자동으로 받아 둔 도구 사용: {t}")));
    lines.extend(cache.summary());
    lines.extend(warnings.iter().map(|w| format!("[경고] {w}")));
    lines.extend(problems.iter().map(|p| format!("[문제] {p}")));
    let mut kept = Missing::new();
    for (what, text) in failed {
        // 같은 것이 두 번 실패로 들어오면 나중 설명을 쓴다
        match kept.iter_mut().find(|(w, _)| *w == what) {
            Some(old) => old.1 = text,
            None => kept.push((what, text)),
        }
    }
    let failed = kept;
    if !failed.is_empty() {
        lines.push(format!("[실패] 받지 못한 것 {}개 (나머지는 받았습니다):", failed.len()));
        lines.extend(failed.iter().flat_map(|(_, text)| text.lines().map(str::to_string)));
    }
    // 파일에는 실행 환경도 남긴다 (화면에는 앞부분에, 실패하면 끝에도 찍힌다)
    let text = lines.join("\n");
    write(&out.join("_report.txt"), format!("{text}\n\n[실행 환경]\n{}\n", envinfo::lines().join("\n")))?;

    println!("{text}\n\n출력 디렉토리: {}", out.display());
    if given_work.is_some() || args.flag("keep-work") {
        println!("작업 디렉토리(로그 포함): {}", work.display());
    } else {
        let _ = std::fs::remove_dir_all(&work);
    }
    if !failed.is_empty() {
        println!(
            "\n오류: 받지 못한 것이 {}개 있습니다. 위의 [실패] 아래 '오류:' 줄을 확인하세요. \
             나머지는 출력 디렉토리에 받았습니다. (종료 코드 2)",
            failed.len()
        );
        return Ok(2);
    }
    if !problems.is_empty() {
        println!("\n문제 {}건이 있습니다. 위 [문제] 항목을 확인하세요. (종료 코드 2)", problems.len());
        return Ok(2);
    }
    Ok(0)
}

/// 저장소에 없는 것을 specs 에서 빼서 report.failed 로 옮기고, 보여 줄 줄들을 돌려준다.
#[allow(clippy::too_many_arguments)]
fn drop_missing(
    specs: &mut Specs, lookup: &Lookup, packaging: &Mutex<HashMap<Gav, String>>, npm_registry: &str, pypi_index: &str,
    no_proxy: bool, plan: Option<&apt::Plan>, report: &mut Report,
) -> Vec<String> {
    let gavs = unique(specs.coords.iter().map(|c| c.1.clone()));
    let no_coords = lookup.missing(&gavs, "", Some(packaging));
    specs.coords.retain(|(_, gav, _)| !no_coords.iter().any(|(g, _)| g == gav));
    // classifier / type 을 적은 좌표는 그 파일도 저장소에 있어야 한다
    let rels = unique(specs.coords.iter().filter_map(|c| c.2.as_ref()));
    let mut java: Missing = Vec::new();
    for (rel, why) in lookup.missing_files(&rels) {
        for (text, ..) in specs.coords.extract_if(.., |c| c.2.as_ref() == Some(&rel)) {
            java.push((text.clone(), format!("오류: {text} - {why}")));
        }
    }
    java.extend(no_coords.into_iter().map(|(g, text)| (g.to_string(), text)));

    let npm = npm_fetch::check_specs(&specs.npm, npm_registry, lookup.client);
    let pypi = pypi::check_specs(&specs.pypi, pypi_index, lookup.client);
    let docker = docker_pull::check_refs(&specs.images, no_proxy);
    let apt = plan.map(|p| p.missing.clone()).unwrap_or_default();
    let has = |missing: &Missing, what: &str| missing.iter().any(|(w, _)| w == what);
    specs.npm.retain(|s| !has(&npm, &s.to_string()));
    specs.pypi.retain(|s| !has(&pypi, s));
    specs.images.retain(|s| !has(&docker, &s.to_string()));
    specs.apt.retain(|s| !has(&apt, s));

    let mut shown = Vec::new();
    let mut places = Vec::new();
    for (missing, place) in [
        (java, format!("오류: 찾아본 저장소: {}", lookup.repo_names())),
        (npm, format!("오류: 찾아본 npm 저장소: {npm_registry}")),
        (pypi, format!("오류: 찾아본 PyPI 색인: {pypi_index}")),
        (docker, String::new()),
        (apt, String::new()),
    ] {
        if !missing.is_empty() && !place.is_empty() {
            places.push(place);
        }
        shown.extend(missing.iter().map(|(_, text)| text.clone()));
        report.failed.extend(missing);
    }
    shown.extend(places);
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_in_tool_output() {
        let text = "Could not find artifact com.x:lib:jar:1.0 in central (https://repo)\n\
                    a.b:c:pom:linux:2.0 (absent): \ng:h:3 was not found in https://x during\n\
                    Plugin org.p:q:4 or one of its dependencies could not be resolved\n\
                    > Could not find i.j:k:5.\n  Could not find i.j:k:5.\nFailed on project app: com.app:app:jar:1";
        let found: Vec<String> = not_found_gavs(text).iter().map(Gav::to_string).collect();
        assert_eq!(found, ["com.x:lib:1.0", "a.b:c:2.0", "g:h:3", "org.p:q:4", "i.j:k:5"]);
    }

    #[test]
    fn coordinates_written_in_a_pom() {
        let pom = r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><groupId>me</groupId><artifactId>app</artifactId>
            <version>1</version><properties><v>2.0</v></properties><dependencies>
            <dependency><groupId>g</groupId><artifactId>a</artifactId><version>${v}</version></dependency>
            <dependency><groupId>g</groupId><artifactId>managed</artifactId></dependency>
            <dependency><groupId>g</groupId><artifactId>range</artifactId><version>[1,2)</version></dependency>
            <dependency><groupId>g</groupId><artifactId>s</artifactId><version>1-SNAPSHOT</version></dependency>
            </dependencies><build><plugins><plugin><artifactId>maven-jar-plugin</artifactId><version>3</version></plugin>
            </plugins></build></project>"#;
        let found: Vec<String> = pom_literal_gavs(pom).iter().map(Gav::to_string).collect();
        assert_eq!(found, ["g:a:2.0", "org.apache.maven.plugins:maven-jar-plugin:3"]);
        assert!(pom_literal_gavs("dependencies { }").is_empty());
        assert!(has_word("<artifactId>lib-a</artifactId>", "lib-a"));
        assert!(!has_word("implementation 'g:lib-a-core:1'", "lib-a"));
    }

    #[test]
    fn warnings_about_inputs() {
        let w = |name: &str, kind, text: &str| input_warnings(Path::new(name), kind, text).len();
        assert_eq!(w("pom.xml", Kind::Maven, "<relativePath>../pom.xml</relativePath><modules>"), 2);
        assert_eq!(w("pom.xml", Kind::Maven, "<relativePath/><relativePath></relativePath>"), 0);
        assert_eq!(w("build.gradle", Kind::Gradle, "implementation libs.guava\napply from: 'x.gradle'"), 2);
        assert!(classify(Path::new("build.GRADLE.kts")).is_ok_and(|k| k == Kind::Gradle));
        assert!(classify(Path::new("Cargo.toml")).is_err());
    }
}
