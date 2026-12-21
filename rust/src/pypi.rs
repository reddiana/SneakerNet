//! PyPI 수집: pip download 로 대상 플랫폼 / Python 버전용 wheel 을 의존성까지 내려받는다.
//!
//! 플랫폼을 지정하면 pip 은 wheel 만 받는다. 소스 배포본만 있는 패키지는 받지 못하고 오류로 알린다.
//! pip 은 인터넷 PC 의 외부 도구다 (mvn, npm 과 같다). 없으면 Python 을 받아서 쓴다 (tools.rs).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::common::{Found, Missing, Platform, copy, file_name, make_dir, read_text, recent_versions, unique, write};
use crate::http::HttpClient;
use crate::upload::repr;
use crate::{Error, envinfo, info, proc, re};

/// 대상 플랫폼의 환경 마커로 pip 을 실행하는 스크립트
const PIP_TARGET: &str = include_str!("pip_target.py");

pub fn parse_versions(text: &str) -> Result<Vec<String>, Error> {
    let versions: Vec<String> = text.split(',').map(str::trim).filter(|v| !v.is_empty()).map(str::to_string).collect();
    match versions.iter().find(|v| !re!(r"^\d+\.\d+$").is_match(v)) {
        Some(v) => Err(Error::new(format!("Python 버전 형식이 올바르지 않습니다 (예: 3.12 또는 3.11,3.12): {}", repr(v)))),
        None => Ok(versions),
    }
}

fn normalize(name: &str) -> String {
    re!(r"[-_.]+").replace_all(name, "-").to_lowercase()
}

fn trim(version: &str) -> String {
    let mut v = version.to_lowercase();
    while let Some(short) = v.strip_suffix(".0") {
        v = short.to_string();
    }
    v
}

/// simple 색인 페이지의 파일 이름에서 버전 목록을 뽑는다.
fn index_versions(html: &str) -> Vec<String> {
    let found = re!(r">\s*([^<>\s]+)\.(whl|tar\.gz|zip)\s*<").captures_iter(html).map(|c| {
        let (stem, wheel) = (c.get(1).unwrap().as_str(), &c[2] == "whl");
        let version = if wheel { stem.split('-').nth(1) } else { None };
        version.or(stem.rsplit('-').next()).unwrap_or(stem).to_string()
    });
    unique(found)
}

/// 직접 적은 패키지(이름 또는 이름==버전) 중 색인에 없는 것 → 설명('오류:' 로 시작하는 줄들).
pub fn check_specs(specs: &[String], index: &str, client: &HttpClient) -> Missing {
    let mut missing = Missing::new();
    for spec in specs {
        let rx = re!(r"^([A-Za-z0-9][A-Za-z0-9._\-]*)(?:\[[^\]]*\])?\s*(?:==\s*([^\s;,*]+))?$");
        let Some(c) = rx.captures(spec) else { continue }; // 범위 지정 등은 pip 에 맡긴다
        let name = &c[1];
        // 색인에 닿지 못하면 판단하지 않는다
        let Ok(resp) = client.get(&format!("{index}{}/", normalize(name))) else { return Missing::new() };
        if resp.status == 404 {
            let text = format!("오류: 이런 Python 패키지는 없습니다: {name}\n오류:   이름의 철자를 확인하세요.");
            missing.push((spec.clone(), text));
        } else if let Some(version) = c.get(2).map(|v| v.as_str()).filter(|_| resp.status == 200) {
            let versions = index_versions(&String::from_utf8_lossy(&resp.body));
            if !versions.is_empty() && !versions.iter().any(|v| trim(v) == trim(version)) {
                let text = format!(
                    "오류: 버전 {version} 은(는) 없습니다: {name}=={version}\n오류:   {name} 의 최근 버전: {}",
                    recent_versions(versions)
                );
                missing.push((spec.clone(), text));
            }
        }
    }
    missing
}

/// 대상 플랫폼에서 pip 이 보게 될 환경 마커 값 (PEP 508).
fn marker_env(platform: &Platform, version: &str) -> Value {
    let tokens = platform.list("os_tokens");
    let has = |t: &str| tokens.iter().any(|x| x == t);
    let arm = platform.key.contains("aarch64");
    let (system, sys_platform, os_name, machine) = if has("windows") {
        ("Windows", "win32", "nt", if arm { "ARM64" } else { "AMD64" })
    } else if has("darwin") {
        ("Darwin", "darwin", "posix", if arm { "arm64" } else { "x86_64" })
    } else {
        ("Linux", "linux", "posix", if arm { "aarch64" } else { "x86_64" })
    };
    let full = format!("{version}.0");
    json!({"implementation_name": "cpython", "implementation_version": full, "platform_python_implementation": "CPython",
           "python_version": version, "python_full_version": full, "platform_system": system, "sys_platform": sys_platform,
           "os_name": os_name, "platform_machine": machine})
}

pub struct Job<'a> {
    pub inputs: Vec<PathBuf>,
    pub specs: Vec<String>,
    pub out: &'a Path,
    pub work: &'a Path,
    pub index: &'a str,
    pub platforms: &'a [Platform],
    pub versions: &'a [String],
    pub no_proxy: bool,
}

/// out/_pypi 에 wheel 을 모은다.
pub fn collect(job: &Job, python: &Path) -> Result<Found, Error> {
    if let Ok(out) = proc::command(python).args(["-m", "pip", "--version"]).output() {
        envinfo::note(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let mut found = Found::default();
    let dest = job.out.join("_pypi");
    make_dir(&dest)?;
    let mut wanted: Vec<String> = Vec::new();
    for (i, path) in job.inputs.iter().enumerate() {
        let sample = job.out.join("_samples").join(format!("pypi-{i:02}"));
        make_dir(&sample)?;
        copy(path, &sample.join(file_name(path)))?;
        wanted.extend(["-r".into(), path.display().to_string()]);
    }
    wanted.extend(job.specs.iter().cloned());
    let (targets, skipped): (Vec<&Platform>, Vec<&Platform>) =
        job.platforms.iter().partition(|p| !p.list("pip_platforms").is_empty());
    for p in skipped {
        found.warnings.push(format!("PyPI: 플랫폼 {} 은(는) repos.json 에 pip_platforms 가 없어 건너뛰었습니다.", p.key));
    }
    if targets.is_empty() {
        return Err(Error::new("PyPI: 선택한 플랫폼 중 pip 으로 받을 수 있는 것이 없습니다."));
    }

    let scripts = job.work.join("pip"); // Python 은 스크립트가 있는 폴더에서도 모듈을 찾으므로 빈 폴더에 둔다
    make_dir(&scripts)?;
    let script = scripts.join("pip_target.py");
    write(&script, PIP_TARGET)?;
    let index = url::Url::parse(job.index).ok();
    for p in targets {
        for version in job.versions {
            let mut args: Vec<String> = vec![script.display().to_string(), "download".into()];
            args.extend(["--dest".into(), dest.display().to_string(), "--only-binary=:all:".into()]);
            args.extend(["--implementation", "cp", "--python-version", version, "--index-url", job.index].map(String::from));
            args.extend(["--disable-pip-version-check", "--no-input", "--progress-bar", "off"].map(String::from));
            args.extend(p.list("pip_platforms").into_iter().flat_map(|tag| ["--platform".into(), tag]));
            if let Some(u) = index.as_ref().filter(|u| u.scheme() == "http") {
                args.extend(["--trusted-host".into(), u.host_str().unwrap_or("").into()]);
            }
            args.extend(wanted.iter().cloned());
            let mut env = vec![
                ("SNK_MARKER_ENV".to_string(), marker_env(p, version).to_string()),
                ("PYTHONUTF8".into(), "1".into()),
            ];
            if job.no_proxy {
                env.extend(["NO_PROXY", "no_proxy"].map(|k| (k.to_string(), "*".to_string())));
            }
            let logfile = job.work.join("logs").join(format!("pip-{}-py{version}.log", p.key));
            info!("pip download: {}, Python {version}", p.key);
            if proc::run(python, &args, &logfile, &env, Some(&scripts), None)? != 0 {
                return Err(explain(&logfile, &p.key, version));
            }
        }
    }
    found.count = std::fs::read_dir(&dest).map(|d| d.flatten().filter(|e| e.path().is_file()).count()).unwrap_or(0);
    Ok(found)
}

fn explain(logfile: &Path, platform: &str, version: &str) -> Error {
    let log = read_text(logfile);
    let names = unique(re!(r"No matching distribution found for (\S+)").captures_iter(&log).map(|c| c[1].to_string()));
    if names.is_empty() {
        return Error::new(format!(
            "pip download 가 실패했습니다 (대상: {platform}, Python {version}, 로그: {})\n{}",
            logfile.display(),
            proc::log_tail(logfile, 15)
        ));
    }
    let lines: String = names
        .iter()
        .map(|n| format!("오류: 받을 수 없습니다: {n}  (대상: {platform}, Python {version})\n"))
        .collect();
    Error::new(format!(
        "PyPI 에서 받지 못한 패키지가 있습니다.\n{lines}\
         오류:   이름이나 버전이 틀렸거나, 이 운영체제 / Python 버전용 wheel 이 없는 패키지입니다.\n\
         오류:   (소스 배포본만 있는 패키지는 받지 않습니다. Python versions 가 폐쇄망의 Python 과 같은지도 확인하세요.)\n\
         오류: 전체 로그: {}",
        logfile.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Config;

    #[test]
    fn versions_in_the_index() {
        let html = "<a href=x>demo-1.0-py3-none-any.whl</a><a>demo-1.0.tar.gz</a> <a> demo_x-2.0.1.zip </a>";
        assert_eq!(index_versions(html), ["1.0", "2.0.1"]);
        assert_eq!(normalize("Foo__Bar.baz"), "foo-bar-baz");
        assert_eq!(trim("1.0.0"), trim("1"));
        assert_eq!(parse_versions("3.11, 3.12").unwrap(), ["3.11", "3.12"]);
        assert!(parse_versions("3").is_err());
    }

    #[test]
    fn markers_of_the_target() {
        let both = Config::load(None).unwrap().select_platforms(None).unwrap();
        let (linux, windows) = (marker_env(&both[0], "3.12"), marker_env(&both[1], "3.12"));
        assert_eq!((linux["sys_platform"].as_str(), linux["platform_machine"].as_str()), (Some("linux"), Some("x86_64")));
        assert_eq!((windows["sys_platform"].as_str(), windows["os_name"].as_str()), (Some("win32"), Some("nt")));
        assert_eq!(windows["python_full_version"], "3.12.0");
    }
}
