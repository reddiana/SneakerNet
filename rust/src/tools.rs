//! 수집에 필요한 JDK / Maven / Gradle / Node.js / Python 을 찾고, 없으면 공식 배포처에서 받는다 (ADR 0001, Windows x64 전용).
//!
//! 쓰는 도구는 명시한 실행 파일(--mvn-cmd 등) → 지정한 버전(--maven-version 등) → 설치된 도구 → 기본 버전 순서로 정한다.
//! 받은 zip 은 배포처가 알려 주는 체크섬과 맞을 때만 %LOCALAPPDATA%\sneakernet\tools 에 푼다 (설치, 관리자 권한 없음).
//! Python 은 PyPI 패키지를 받는 pip 때문에만 필요하다.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::common::{Config, TempDir, host_platform, local_dir, unique};
use crate::http::{self, HttpClient};
use crate::upload::repr;
use crate::{Error, envinfo, info, proc, re};

const MIN_JAVA: u32 = 17; // Gradle 9 가 요구한다

struct Tool {
    name: &'static str,
    title: &'static str,
    version: &'static str,
    url: &'static str,
    program: &'static str, // 푼 폴더에서 반드시 있어야 하는 실행 파일
}

// 버전과 주소는 repos.json 의 "tools" 로 바꿀 수 있다 (사내 미러, 기본 버전).
const TOOLS: [Tool; 5] = [
    Tool { name: "jdk", title: "JDK (Eclipse Temurin)", version: "17", url: "https://api.adoptium.net/v3", program: "bin/java.exe" },
    Tool {
        name: "maven",
        title: "Maven",
        version: "3.9.16",
        url: "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven",
        program: "bin/mvn.cmd",
    },
    Tool {
        name: "gradle",
        title: "Gradle",
        version: "9.8.0",
        url: "https://services.gradle.org/distributions",
        program: "bin/gradle.bat",
    },
    Tool { name: "node", title: "Node.js", version: "26.14.0", url: "https://nodejs.org/dist", program: "npm.cmd" },
    Tool { name: "python", title: "Python", version: "3.13.17", url: "https://www.python.org/ftp/python", program: "python.exe" },
];

fn tool(name: &str) -> &'static Tool {
    TOOLS.iter().find(|t| t.name == name).expect("도구 이름")
}

fn java_exe(home: &Path) -> PathBuf {
    home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" })
}

/// (주 버전, java.home). 실행할 수 없으면 None.
fn java_info(java: &Path) -> Option<(u32, PathBuf)> {
    let done = proc::command(java).args(["-XshowSettings:properties", "-version"]).output().ok()?;
    let text = String::from_utf8_lossy(&done.stderr).to_string() + &String::from_utf8_lossy(&done.stdout);
    let version = re!(r"(?m)^\s*java\.specification\.version = (?:1\.)?(\d+)").captures(&text)?[1].parse().ok()?;
    let home = re!(r"(?m)^\s*java\.home = (.+?)\s*$").captures(&text)?[1].to_string();
    done.status.success().then_some((version, home.into()))
}

/// 설치된 JDK 중 버전이 맞는 것의 폴더 (JAVA_HOME 먼저, 그다음 PATH).
fn installed_java() -> Option<PathBuf> {
    let home = std::env::var("JAVA_HOME").ok().filter(|h| !h.is_empty()).map(|h| java_exe(Path::new(h.trim_matches('"'))));
    for java in home.into_iter().chain(proc::which("java")) {
        match java_info(&java) {
            None => envinfo::note(format!("설치된 Java 는 실행할 수 없어 쓰지 않습니다: {}", java.display())),
            Some((v, home)) if v < MIN_JAVA => {
                envinfo::note(format!("설치된 Java {v} 은(는) {MIN_JAVA} 미만이라 쓰지 않습니다: {}", home.display()));
            }
            Some((v, home)) if !["javac.exe", "javac"].iter().any(|n| home.join("bin").join(n).is_file()) => {
                envinfo::note(format!("설치된 Java {v} 은(는) javac 가 없는 JRE 라 쓰지 않습니다: {}", home.display()));
            }
            Some((_, home)) => return Some(home),
        }
    }
    None
}

/// 설치된 Python 중 pip 이 있는 것과 그 버전(X.Y). Microsoft Store 안내용 python.exe 는 실행이 실패해 걸러진다.
fn installed_python() -> Option<(PathBuf, String)> {
    const PROBE: &str = "import sys, pip; print('%d.%d' % sys.version_info[:2]); sys.exit(sys.version_info < (3, 9))";
    ["python", "python3", "py"].iter().filter_map(|n| proc::which(n)).find_map(|path| {
        let done = proc::command(&path).args(["-c", PROBE]).output().ok()?;
        let version = String::from_utf8_lossy(&done.stdout).trim().to_string();
        (done.status.success() && !version.is_empty()).then_some((path, version))
    })
}

fn put_path(dir: &Path) {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let all = std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&old))).unwrap_or(old);
    set_env("PATH", all.as_ref());
}

/// 이 프로세스의 환경 변수를 바꾼다 (하위 프로세스가 물려받는다).
fn set_env(name: &str, value: &std::ffi::OsStr) {
    // SAFETY: Windows 의 SetEnvironmentVariable 은 다른 스레드가 환경 변수를 읽고 있어도 안전하다 (std 문서).
    unsafe { std::env::set_var(name, value) }
}

pub struct Toolchain {
    config: HashMap<&'static str, (String, String)>, // 이름 → (기본 버전, 주소)
    versions: HashMap<&'static str, String>,         // 사용자가 지정한 버전
    pub download: bool,
    no_proxy: bool,
    root: PathBuf,
    used: RefCell<Vec<String>>, // 보고서에 남길, 자동으로 받아 쓴 도구
    java_ready: Cell<bool>,
    python: RefCell<Option<(PathBuf, String)>>,
}

impl Toolchain {
    pub fn new(
        cfg: &Config, versions: &[(&'static str, Option<&str>)], download: bool, no_proxy: bool,
    ) -> Result<Toolchain, Error> {
        let given = |name: &str, key: &str| {
            cfg.data.get("tools").and_then(|t| t.get(name)?.get(key)?.as_str()).map(str::to_string)
        };
        let config: HashMap<_, _> = TOOLS
            .iter()
            .map(|t| {
                let version = given(t.name, "version").unwrap_or(t.version.into());
                (t.name, (version, given(t.name, "url").unwrap_or(t.url.into())))
            })
            .collect();
        let versions: HashMap<_, _> = versions
            .iter()
            .filter_map(|(n, v)| Some((*n, v.map(str::trim).filter(|v| !v.is_empty())?.to_string())))
            .collect();
        for (name, version) in &versions {
            let ok = if *name == "jdk" {
                re!(r"^\d{1,3}$").is_match(version)
            } else {
                re!(r"^\d+(\.\d+){1,3}(-[A-Za-z0-9]+(\.[A-Za-z0-9]+)*)?$").is_match(version)
            };
            if !ok {
                let example = if *name == "jdk" { "17" } else { &config[name].0 };
                return Err(Error::new(format!(
                    "{} 버전 형식이 올바르지 않습니다: {} (예: {example})",
                    tool(name).title,
                    repr(version)
                )));
            }
        }
        Ok(Toolchain {
            config,
            versions,
            download: download && host_platform() == "windows-x86_64",
            no_proxy,
            root: local_dir("SNEAKERNET_TOOLS_DIR", "tools"),
            used: RefCell::default(),
            java_ready: Cell::new(false),
            python: RefCell::default(),
        })
    }

    pub fn used(&self) -> Vec<String> {
        unique(self.used.borrow().iter().cloned())
    }

    // ------------------------------------------------------------ 고르기

    /// mvn / gradle / npm 실행 파일. needed 가 아니면 이미 있는 것만 찾고 받지 않는다. 고른 것의 버전을 로그에 남긴다.
    pub fn program(&self, name: &str, given: Option<&str>, needed: bool) -> Result<Option<PathBuf>, Error> {
        let (path, how) = self.choose(name, given.filter(|g| !g.is_empty()), needed)?;
        if let Some(path) = &path {
            envinfo::tool(name, path, how);
            if name == "npm" {
                envinfo::node_for(path);
            }
        }
        Ok(path)
    }

    fn choose(&self, name: &str, given: Option<&str>, needed: bool) -> Result<(Option<PathBuf>, &'static str), Error> {
        let kind = match name {
            "mvn" => "maven",
            "npm" => "node",
            other => other,
        };
        if let Some(given) = given {
            let found = if needed { Some(proc::find_tool(name, Some(given))?) } else { proc::which(given) };
            return Ok((found, "지정한 실행 파일"));
        }
        if self.download
            && needed
            && let Some(version) = self.versions.get(kind)
        {
            return Ok((Some(self.managed(kind, version)?), "지정한 버전을 받은 것"));
        }
        if let Some(found) = proc::which(name) {
            return Ok((Some(found), "PATH 에 있는 것"));
        }
        if !needed {
            return Ok((None, ""));
        }
        if self.download {
            return Ok((Some(self.managed(kind, &self.config[kind].0)?), "자동으로 받은 기본 버전"));
        }
        proc::find_tool(name, None).map(|p| (Some(p), "")) // 없다는 오류를 낸다
    }

    /// mvn / gradle 이 쓸 JDK 를 정해 이 프로세스의 JAVA_HOME 과 PATH 에 넣는다.
    pub fn use_java(&self) -> Result<(), Error> {
        if self.java_ready.get() || !self.download {
            return Ok(());
        }
        let home = match self.versions.get("jdk") {
            Some(version) => self.ensure("jdk", version)?,
            None => match installed_java() {
                Some(home) => home,
                None => self.ensure("jdk", &self.config["jdk"].0)?,
            },
        };
        set_env("JAVA_HOME", home.as_os_str());
        put_path(&home.join("bin"));
        envinfo::tool("java", &java_exe(&home), "mvn / gradle 이 쓰는 JDK");
        self.java_ready.set(true);
        Ok(())
    }

    /// Gradle 이 지금 JDK 를 지원하지 않을 때 쓸 JDK (기본 버전, 없으면 받는다). 받을 수 없으면 None.
    pub fn gradle_java(&self) -> Result<Option<PathBuf>, Error> {
        if !self.download {
            return Ok(None);
        }
        let home = self.ensure("jdk", &self.config["jdk"].0)?;
        envinfo::tool("java", &java_exe(&home), "gradle 이 쓰는 JDK");
        Ok(Some(home))
    }

    /// PyPI 패키지의 대상 Python 버전을 적지 않았을 때: 설치된 Python 의 버전, 없으면 기본 버전.
    pub fn default_python_version(&self) -> String {
        if self.python.borrow().is_none() {
            *self.python.borrow_mut() = installed_python();
        }
        match &*self.python.borrow() {
            Some((_, version)) => version.clone(),
            None => self.config["python"].0.split('.').take(2).collect::<Vec<_>>().join("."),
        }
    }

    /// pip 을 돌릴 Python
    pub fn python(&self) -> Result<PathBuf, Error> {
        self.default_python_version();
        let installed = self.python.borrow().as_ref().map(|p| p.0.clone());
        let (path, how) = match installed {
            Some(path) => (path, "PATH 에 있는 것"),
            None if self.download => (self.managed("python", &self.config["python"].0)?, "자동으로 받은 기본 버전"),
            None => return Err(Error::new("PyPI 패키지를 받으려면 pip 이 있는 Python (3.9 이상)이 PATH 에 있어야 합니다.")),
        };
        envinfo::tool("python", &path, how);
        Ok(path)
    }

    fn managed(&self, name: &str, version: &str) -> Result<PathBuf, Error> {
        let home = self.ensure(name, version)?;
        if name == "node" {
            put_path(&home); // npm.cmd 와 npm 의 스크립트가 같은 폴더의 node.exe 를 쓰게 한다
        }
        Ok(home.join(tool(name).program.replace('/', std::path::MAIN_SEPARATOR_STR)))
    }

    // ------------------------------------------------------------ 받기

    /// 받아 둔 도구의 폴더. 없으면 받아서 체크섬을 확인하고 푼다.
    fn ensure(&self, name: &str, version: &str) -> Result<PathBuf, Error> {
        let t = tool(name);
        let target = self.root.join(format!("{name}-{version}"));
        if !target.join(t.program).is_file() {
            self.install(t, version, &target).map_err(|why| {
                Error::new(format!(
                    "{} {version} 을(를) 자동으로 받지 못했습니다: {why}\n\
                     인터넷 연결, 프록시, 버전 번호를 확인하세요. 회사에서 배포처를 막았다면 직접 설치한 뒤 다시 실행하세요.",
                    t.title
                ))
            })?;
        }
        self.used.borrow_mut().push(format!("{} {version}: {}", t.title, target.display()));
        Ok(target)
    }

    fn text(&self, url: &str) -> Result<String, String> {
        let resp = HttpClient::new(self.no_proxy, None, None, 60, 2).get(url).map_err(|e| e.message)?;
        if resp.status != 200 {
            return Err(format!("HTTP {}: {url}", resp.status));
        }
        Ok(String::from_utf8_lossy(&resp.body).to_string())
    }

    fn json(&self, url: &str) -> Result<Value, String> {
        serde_json::from_str(&self.text(url)?).map_err(|e| format!("{url}: {e}"))
    }

    /// (zip 주소, 체크섬 알고리즘, 체크섬)
    fn source(&self, name: &str, version: &str) -> Result<(String, &'static str, String), String> {
        let base = self.config[name].1.trim_end_matches('/');
        let first = |text: String| text.split_whitespace().next().unwrap_or("").to_string();
        match name {
            "jdk" => {
                let query = "architecture=x64&image_type=jdk&os=windows&vendor=eclipse";
                let assets = self.json(&format!("{base}/assets/latest/{version}/hotspot?{query}"))?;
                let asset = assets.get(0).ok_or(format!("Temurin 에 JDK {version} 이 없습니다."))?;
                let part = |k: &str| asset.pointer(&format!("/binary/package/{k}")).and_then(Value::as_str);
                let (Some(link), Some(sum)) = (part("link"), part("checksum")) else {
                    return Err("Temurin 의 응답에 link / checksum 이 없습니다.".into());
                };
                Ok((link.into(), "sha256", sum.into()))
            }
            "maven" => {
                let url = format!("{base}/{version}/apache-maven-{version}-bin.zip");
                let sum = first(self.text(&format!("{url}.sha512"))?);
                Ok((url, "sha512", sum))
            }
            "gradle" => {
                let url = format!("{base}/gradle-{version}-bin.zip");
                let sum = first(self.text(&format!("{url}.sha256"))?);
                Ok((url, "sha256", sum))
            }
            "python" => {
                // python.org 의 색인: 새 버전이 나오면 이전 것은 "next" 로 이어지는 다음 파일로 옮겨진다
                let file = format!("/python-{version}-amd64.zip");
                let mut index = "index-windows.json".to_string();
                for _ in 0..10 {
                    let page = self.json(&format!("{base}/{index}"))?;
                    for v in page.get("versions").and_then(Value::as_array).into_iter().flatten() {
                        let url = v.get("url").and_then(Value::as_str).unwrap_or("");
                        if url.ends_with(&file)
                            && let Some(sum) = v.pointer("/hash/sha256").and_then(Value::as_str)
                        {
                            return Ok((url.into(), "sha256", sum.into()));
                        }
                    }
                    match page.get("next").and_then(Value::as_str) {
                        Some(next) => index = next.rsplit('/').next().unwrap_or(next).to_string(),
                        None => break,
                    }
                }
                Err(format!("python.org 색인에 {} 이 없습니다.", &file[1..]))
            }
            _ => {
                let file = format!("node-v{version}-win-x64.zip");
                let sums = self.text(&format!("{base}/v{version}/SHASUMS256.txt"))?;
                let line = sums.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|p| p.len() == 2 && p[1] == file);
                let sum = line.ok_or(format!("SHASUMS256.txt 에 {file} 이 없습니다."))?[0].to_string();
                Ok((format!("{base}/v{version}/{file}"), "sha256", sum))
            }
        }
    }

    fn install(&self, t: &Tool, version: &str, target: &Path) -> Result<(), String> {
        let label = format!("{} {version}", t.title);
        info!("{label} 이(가) 필요해서 받습니다 (처음 한 번).");
        let (url, algorithm, expected) = self.source(t.name, version)?;
        // 확인과 압축 풀기가 끝난 것만 target 이 된다. 중간에 멈추면 임시 폴더만 남는다.
        let tmp = TempDir::new(&self.root, ".dl-").map_err(|e| e.message)?;
        let archive = tmp.0.join("tool.zip");
        let actual = self.fetch(&url, &archive, algorithm, &label)?;
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(format!("체크섬이 맞지 않습니다 ({algorithm}): {url}"));
        }
        let unpacked = tmp.0.join("x");
        info!("{label}: 압축을 푸는 중");
        crate::zip::extract(&archive, &unpacked)?;
        let err = |e: std::io::Error| e.to_string();
        // 대개 폴더 하나 안에 들어 있고, Python 은 바로 들어 있다
        let inside = std::fs::read_dir(&unpacked).map_err(err)?.flatten().map(|e| e.path());
        let tops: Vec<PathBuf> =
            inside.chain([unpacked.clone()]).filter(|p| p.is_dir() && p.join(t.program).is_file()).collect();
        let [top] = &tops[..] else { return Err(format!("받은 zip 에 {} 이 없습니다: {url}", t.program)) };
        if target.exists() {
            std::fs::remove_dir_all(target).map_err(err)?;
        }
        let mut attempt = 0;
        // 백신이 방금 푼 파일을 잡고 있으면 이름 바꾸기가 잠시 실패한다
        while let Err(e) = std::fs::rename(top, target) {
            attempt += 1;
            if attempt == 5 {
                return Err(e.to_string());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        info!("{label}: 준비됨 ({})", target.display());
        Ok(())
    }

    fn fetch(&self, url: &str, dest: &Path, algorithm: &str, label: &str) -> Result<String, String> {
        let agent = http::agent(self.no_proxy, 60, 5);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut shown = 0;
            let progress = |done: u64, total: u64| {
                let step = if total > 0 { done * 10 / total } else { done / (20 << 20) };
                if step > shown {
                    shown = step;
                    let of = if total > 0 { format!(" / {}", total >> 20) } else { String::new() };
                    info!("{label}: {}{of} MiB 받음", done >> 20);
                }
            };
            let resp = http::open(&agent, url);
            let gone = resp.as_ref().is_ok_and(|r| r.status() == 404);
            let result = resp.and_then(|r| match r.status() {
                200 => http::save(r, dest, algorithm, progress),
                code => Err(format!("HTTP {code}")),
            });
            match result {
                Err(e) if attempt == 3 || gone => return Err(format!("{e}: {url}")),
                Err(_) => std::thread::sleep(Duration::from_secs(2)),
                ok => return ok,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_format() {
        let cfg = Config::load(None).unwrap();
        for (name, version, ok) in
            [("jdk", "17", true), ("jdk", "17.0.1", false), ("maven", "3.9.16", true), ("gradle", "8.14-rc-1", false), ("node", "../x", false)]
        {
            assert_eq!(Toolchain::new(&cfg, &[(name, Some(version))], true, false).is_ok(), ok, "{name} {version}");
        }
    }
}
