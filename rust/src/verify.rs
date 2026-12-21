//! verify 명령: 업로드된 Nexus 만 바라보게 한 상태에서 Maven / Gradle 이 샘플 프로젝트를 해석하는지 확인한다
//! (Python 판 snk/verify.py). 모든 저장소를 Nexus 로 바꿔치기하고 빈 캐시에서 실행하므로, Nexus 에 없는 파일이 있으면 실패한다.

use std::path::{Path, PathBuf};

use crate::cli::{Opt, Parsed, UsageError, flag, opt, opt_many};
use crate::http::HttpClient;
use crate::upload::{login_password, normalize_url};
use crate::{Error, envinfo, info, proc, warning};

pub const OPTIONS: &[Opt] = &[
    opt("url", None, "URL", "Nexus 주소, 예: http://nexus:8081"),
    opt("repo", None, "REPO", "Maven / Gradle 이 볼 저장소 이름"),
    opt_many(
        "samples",
        "PATH",
        "샘플 프로젝트 디렉토리/파일 (여러 개 가능). collect 결과의 <out>/_samples 를 그대로 줄 수 있음",
    ),
    opt("user", Some('u'), "USER", "Nexus 계정"),
    opt("password", Some('p'), "PASSWORD", "비밀번호 (환경 변수 NEXUS_PASSWORD 또는 터미널 입력 권장)"),
    opt("tools", None, "TOOLS", "검증할 도구 (기본: maven,gradle)"),
    flag("offline-build", None, "Maven 은 해석 후 -o package -DskipTests 까지 수행"),
    opt("mvn-cmd", None, "MVN_CMD", "mvn 실행 파일 경로"),
    opt("gradle-cmd", None, "GRADLE_CMD", "gradle 실행 파일 경로"),
    opt("work-dir", None, "WORK_DIR", "작업 디렉토리 (지정하면 지우지 않고 로그를 남김)"),
];

// Python 판과 같은 init script 를 실행 파일에 넣고, 실행할 때 작업 디렉토리에 쓴다.
const INIT_SCRIPTS: [(&str, &str); 2] = [
    ("init-resolve.groovy", include_str!("../../snk/init-resolve.groovy")),
    ("init-nexus.groovy", include_str!("../../snk/init-nexus.groovy")),
];
// snk/common.py 의 MAVEN_DEPENDENCY_PLUGIN 과 같아야 한다 (수집과 검증이 같은 플러그인을 써야 한다)
const GO_OFFLINE: &str = "org.apache.maven.plugins:maven-dependency-plugin:3.8.1:go-offline";

pub struct Args {
    url: String,
    repo: String,
    samples: Vec<String>,
    user: Option<String>,
    password: Option<String>,
    tools: Vec<String>,
    offline_build: bool,
    mvn_cmd: Option<String>,
    gradle_cmd: Option<String>,
    work_dir: Option<String>,
}

impl Args {
    pub fn from(p: Parsed) -> Result<Args, UsageError> {
        let missing: Vec<String> =
            ["url", "repo", "samples"].iter().filter(|k| p.get(k).is_none()).map(|k| format!("--{k}")).collect();
        if !missing.is_empty() {
            return Err(UsageError(format!("the following arguments are required: {}", missing.join(", "))));
        }
        let s = |k: &str| p.get(k).map(str::to_string);
        Ok(Args {
            url: s("url").unwrap(),
            repo: s("repo").unwrap(),
            samples: p.all("samples").to_vec(),
            user: s("user").filter(|u| !u.is_empty()),
            password: s("password"),
            tools: p.get("tools").unwrap_or("maven,gradle").split(',').map(|t| t.trim().to_string()).collect(),
            offline_build: p.flag("offline-build"),
            mvn_cmd: s("mvn-cmd"),
            gradle_cmd: s("gradle-cmd"),
            work_dir: s("work-dir").filter(|w| !w.is_empty()),
        })
    }
}

fn io_error(path: &Path) -> impl Fn(std::io::Error) -> Error {
    move |e| Error::new(format!("파일을 다루지 못했습니다: {}: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(io_error(path))
}

fn make_dir(path: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(path).map_err(io_error(path))
}

fn empty_dir(path: &Path) -> Result<(), Error> {
    if path.exists() { std::fs::remove_dir_all(path).map_err(io_error(path)) } else { Ok(()) }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn has_gradle(d: &Path) -> bool {
    d.join("build.gradle").exists() || d.join("build.gradle.kts").exists()
}

fn is_project(d: &Path) -> bool {
    d.join("pom.xml").exists() || has_gradle(d)
}

/// 프로젝트를 복사한다. 빌드 결과와 캐시(.gradle, build, target)는 뺀다.
fn copy_tree(from: &Path, to: &Path) -> Result<(), Error> {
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

/// (이름, 작업용으로 복사한 프로젝트 디렉토리) 목록.
fn find_samples(paths: &[String], work: &Path) -> Result<Vec<(String, PathBuf)>, Error> {
    let root = work.join("samples");
    empty_dir(&root)?;
    let mut found = Vec::new();
    for raw in paths {
        let p = std::path::absolute(raw).unwrap_or_else(|_| PathBuf::from(raw));
        let mut candidates = Vec::new();
        if p.is_file() || (p.is_dir() && is_project(&p)) {
            candidates.push(p.clone());
        } else if p.is_dir() {
            candidates.extend(std::fs::read_dir(&p).map_err(io_error(&p))?.flatten().map(|e| e.path()).filter(|c| is_project(c)));
            candidates.sort_by_key(|c| file_name(c).to_lowercase());
        }
        if candidates.is_empty() {
            return Err(Error::new(format!(
                "샘플을 찾을 수 없습니다 (pom.xml 또는 build.gradle 이 있는 디렉토리/파일이어야 함): {}",
                p.display()
            )));
        }
        for c in candidates {
            let stem = if c.is_file() { c.file_stem().map(|s| s.to_string_lossy().to_string()) } else { None };
            let name = format!("{:02}-{}", found.len(), stem.unwrap_or_else(|| file_name(&c)));
            let dest = root.join(&name);
            if c.is_file() {
                make_dir(&dest)?;
                let n = file_name(&c).to_lowercase();
                let maven = n.ends_with(".xml") || n.ends_with(".pom");
                let build = if maven { "pom.xml" } else if n.ends_with(".kts") { "build.gradle.kts" } else { "build.gradle" };
                std::fs::copy(&c, dest.join(build)).map_err(io_error(&c))?;
                if !maven {
                    write(&dest.join("settings.gradle"), "rootProject.name = 'sample'\n")?;
                }
            } else {
                copy_tree(&c, &dest)?;
            }
            found.push((name, dest));
        }
    }
    Ok(found)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

struct Verifier<'a> {
    work: &'a Path,
    nexus: String,
    user: &'a str,
    password: &'a str,
    offline_build: bool,
}

impl Verifier<'_> {
    fn log_file(&self, tool: &str, name: &str) -> PathBuf {
        self.work.join("logs").join(format!("verify-{tool}-{name}.log"))
    }

    /// 문제가 없으면 None, 있으면 이유.
    fn maven(&self, name: &str, project: &Path, mvn: &Path) -> Result<Option<String>, Error> {
        let dir = self.work.join("verify-maven-settings");
        make_dir(&dir)?;
        let server = if self.user.is_empty() {
            String::new()
        } else {
            format!(
                "<servers><server><id>nexus</id><username>{}</username><password>{}</password></server></servers>",
                escape(self.user),
                escape(self.password)
            )
        };
        let settings = dir.join("settings.xml");
        write(
            &settings,
            &format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<settings>\n  \
                 <mirrors><mirror><id>nexus</id><mirrorOf>*</mirrorOf><url>{}</url></mirror></mirrors>\n  {server}\n</settings>\n",
                escape(&self.nexus)
            ),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600));
        }
        let global = dir.join("global-settings.xml");
        write(&global, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<settings/>\n")?;
        let m2 = self.work.join(format!("verify-m2-{name}"));
        empty_dir(&m2)?;
        let log = self.log_file("maven", name);
        let run = |goals: &[&str]| {
            let mut args: Vec<String> = ["-B", "-ntp", "-f"].map(String::from).to_vec();
            args.push(project.join("pom.xml").display().to_string());
            args.extend(["-s".into(), settings.display().to_string(), "-gs".into(), global.display().to_string()]);
            args.push(format!("-Dmaven.repo.local={}", m2.display()));
            args.extend(goals.iter().map(|g| g.to_string()));
            proc::run_java(mvn, &args, &log, &[])
        };
        let failed = |what: &str| Ok(Some(format!("{what} 실패 (로그: {})\n{}", log.display(), proc::log_tail(&log, 15))));
        if run(&[GO_OFFLINE])?.0 != 0 {
            return failed("의존성/플러그인 해석");
        }
        if self.offline_build && run(&["-o", "package", "-DskipTests"])?.0 != 0 {
            return failed("오프라인 빌드");
        }
        Ok(None)
    }

    fn gradle(&self, name: &str, project: &Path, gradle: &Path) -> Result<Option<String>, Error> {
        let home = self.work.join(format!("verify-gradle-home-{name}"));
        let m2 = self.work.join(format!("verify-gradle-m2-{name}"));
        let out = self.work.join("gradle-out").join(format!("verify-{name}"));
        for d in [&home, &m2, &out] {
            empty_dir(d)?;
        }
        make_dir(&out)?;
        let log = self.log_file("gradle", name);
        let mut args = vec!["-p".to_string(), project.display().to_string()];
        for (file, text) in INIT_SCRIPTS {
            let path = self.work.join(file);
            write(&path, text)?;
            args.extend(["-I".into(), path.display().to_string()]);
        }
        args.extend(["--gradle-user-home".into(), home.display().to_string()]);
        args.extend(["--console=plain", "--no-daemon", "--continue"].map(String::from));
        args.push(format!("-Dbundler.out={}", out.display()));
        args.push(format!("-Dbundler.repo.0={}", self.nexus));
        args.push(format!("-Dmaven.repo.local={}", m2.display()));
        args.push("bundlerResolveAll".into());
        let env = [
            ("BUNDLER_NEXUS_URL", self.nexus.as_str()),
            ("BUNDLER_NEXUS_USER", self.user),
            ("BUNDLER_NEXUS_PASSWORD", self.password),
        ];
        let (rc, text) = proc::run_java(gradle, &args, &log, &env)?;
        if rc != 0 {
            if let Some(java) = java_too_new(&text) {
                warning!("이 Gradle 은 지금 JDK(Java {java})를 지원하지 않습니다. 더 새 Gradle 을 쓰거나 JDK 17 을 지정하세요.");
            }
            return Ok(Some(format!("Gradle 실행 실패 (로그: {})\n{}", log.display(), proc::log_tail(&log, 15))));
        }
        let unresolved = std::fs::read_to_string(out.join("gradle-unresolved.txt")).unwrap_or_default();
        let lines: Vec<&str> = unresolved.lines().take(20).collect();
        Ok(if lines.is_empty() { None } else { Some(format!("해석하지 못한 의존성:\n  {}", lines.join("\n  "))) })
    }
}

/// Gradle 이 지원하는 것보다 새 JDK 로 돌면 build script 를 컴파일하다 이 오류로 죽는다. 그 JDK 의 버전.
fn java_too_new(log: &str) -> Option<u32> {
    let (_, rest) = log.split_once("Unsupported class file major version ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()?.checked_sub(44)
}

/// 작업 디렉토리. 직접 지정하지 않았으면 끝날 때 지운다 (settings.xml 에 비밀번호가 들어 있다).
struct WorkDir {
    path: PathBuf,
    keep: bool,
}

impl WorkDir {
    fn new(given: Option<&str>) -> Result<WorkDir, Error> {
        let path = match given {
            Some(dir) => std::path::absolute(dir).unwrap_or_else(|_| PathBuf::from(dir)),
            None => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                std::env::temp_dir().join(format!("snk-verify-{}-{now:x}", std::process::id()))
            }
        };
        make_dir(&path)?;
        Ok(WorkDir { path, keep: given.is_some() })
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

pub fn run(args: &Args) -> Result<i32, Error> {
    let url = normalize_url(&args.url);
    let nexus = format!("{url}/repository/{}/", args.repo);
    let password = login_password(args.user.as_deref(), args.password.as_deref())?;
    let find = |tool: &str, name: &str, given: &Option<String>| {
        args.tools.iter().any(|t| t == tool).then(|| proc::find_tool(name, given.as_deref())).transpose()
    };
    let mvn = find("maven", "mvn", &args.mvn_cmd)?;
    let gradle = find("gradle", "gradle", &args.gradle_cmd)?;
    for (name, path) in [("mvn", &mvn), ("gradle", &gradle)] {
        if let Some(path) = path {
            envinfo::tool(name, path);
        }
    }
    envinfo::nexus(&HttpClient::new(false, args.user.as_deref(), password.as_deref(), 20, 0), &url);

    let work = WorkDir::new(args.work_dir.as_deref())?;
    let v = Verifier {
        work: &work.path,
        nexus,
        user: args.user.as_deref().unwrap_or(""),
        password: password.as_deref().unwrap_or(""),
        offline_build: args.offline_build,
    };
    let mut results = Vec::new();
    for (name, project) in find_samples(&args.samples, &work.path)? {
        if let Some(mvn) = mvn.as_ref().filter(|_| project.join("pom.xml").exists()) {
            info!("검증 Maven: {name}");
            results.push((name.clone(), "maven", v.maven(&name, &project, mvn)?));
        }
        if let Some(gradle) = gradle.as_ref().filter(|_| has_gradle(&project)) {
            info!("검증 Gradle: {name}");
            results.push((name.clone(), "gradle", v.gradle(&name, &project, gradle)?));
        }
    }
    if results.is_empty() {
        return Err(Error::new("검증할 대상이 없습니다 (선택한 도구에 맞는 샘플이 없음)."));
    }
    println!("\n검증 대상 Nexus: {}", v.nexus);
    for (name, tool, problem) in &results {
        println!("  [{}] {name} ({tool})", if problem.is_none() { "OK" } else { "실패" });
        if let Some(detail) = problem {
            println!("    {}", detail.replace('\n', "\n    "));
        }
    }
    let ok = results.iter().filter(|r| r.2.is_none()).count();
    println!("\n결과: {ok}/{} 성공", results.len());
    Ok(if ok == results.len() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_version_from_log() {
        assert_eq!(java_too_new("x\nUnsupported class file major version 71\n"), Some(27));
        assert_eq!(java_too_new("BUILD FAILED"), None);
    }

    #[test]
    fn same_dependency_plugin_as_collect() {
        let common = include_str!("../../snk/common.py");
        assert!(common.contains(GO_OFFLINE.trim_end_matches(":go-offline")));
    }
}
