//! 화면과 관계없는 일: 설정 저장, 폴더와 도구 찾기, 반입 zip 만들기.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sneakernet::common::{Config, glob_match, walk};
use sneakernet::{BUILD, VERSION, proc, zip};

/// CLI 실행 파일. dist / 반입 zip 에서는 화면 프로그램 옆의 sneakernet 폴더에, 빌드 폴더에서는 바로 옆에 있다.
pub fn cli_exe() -> PathBuf {
    let here = here();
    let nested = here.join("sneakernet").join("sneakernet.exe");
    if nested.is_file() { nested } else { here.join("sneakernet.exe") }
}

pub fn here() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// CLI 와 같은 설정: CLI 옆의 repos.json, 없으면 내장 설정
pub fn config() -> Config {
    let beside = cli_exe().with_file_name("repos.json");
    let given = beside.is_file().then(|| beside.display().to_string());
    Config::load(given.as_deref()).or_else(|_| Config::load(None)).expect("내장 설정")
}

/// 대상 플랫폼 이름과 기본 선택. Docker 는 이미지가 있는 플랫폼만, Ubuntu 는 apt_arch 가 있는 것만.
pub fn platforms(cfg: &Config, kind: &str) -> Vec<(String, bool)> {
    let needs = match kind {
        "docker" => "docker_platform",
        "apt" => "apt_arch",
        _ => "",
    };
    let names = cfg.platform_names().into_iter();
    let names: Vec<String> =
        names.filter(|n| needs.is_empty() || cfg.platform(n).is_some_and(|p| !p.get(needs).is_empty())).collect();
    let defaults = cfg.default_platforms();
    let any = names.iter().any(|n| defaults.contains(n));
    names.into_iter().enumerate().map(|(i, n)| (n.clone(), if any { defaults.contains(&n) } else { i == 0 })).collect()
}

/// "0.1.2 (build 33e0d92, 2026-12-01)". 같은 번호 안의 빌드는 커밋으로 구분한다.
pub fn version_text() -> String {
    let build = BUILD.replace(" + 커밋하지 않은 수정", " + local changes").replace("알 수 없음", "unknown");
    let build = match build.split_once(" (").and_then(|(id, rest)| Some((id, rest.split_once(')')?))) {
        Some((id, (date, more))) => format!("{id}, {date}{more}"),
        None => build,
    };
    format!("{VERSION} (build {build})")
}

// ------------------------------------------------------------------------------ 설정

fn settings_file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("sneakernet").join("settings.json")
}

pub fn load_settings() -> Map<String, Value> {
    let text = std::fs::read_to_string(settings_file()).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings(values: Map<String, Value>) {
    let path = settings_file();
    // 저장하지 못해도 동작에는 지장이 없다
    let _ = path.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(path, serde_json::to_string_pretty(&values).unwrap_or_default());
}

// ------------------------------------------------------------------------------ 찾기

fn folders(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    found.sort();
    found
}

/// 프로그램 위치 주변(반입 zip 을 푼 자리)에서 수집 결과 폴더를 찾는다.
pub fn find_bundle(here: &Path) -> Option<PathBuf> {
    folders(here).into_iter().find(|d| d.join("_artifacts.csv").is_file())
}

/// 다운로드 폴더에 들어 있는 종류 (반입 zip 을 열었을 때 그 종류의 탭을 보여 주려고).
pub fn bundle_kind(root: &Path) -> &'static str {
    let java = folders(root).iter().any(|d| !d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('_')));
    let kinds = [("npm", "_npm", ".tgz"), ("pypi", "_pypi", ""), ("apt", "_apt", ".deb"), ("docker", "_docker", ".tar")];
    let has = |sub: &str, end: &str| walk(&root.join(sub)).iter().any(|(rel, _)| rel.ends_with(end));
    kinds.iter().find(|(_, sub, end)| !java && has(sub, end)).map(|(kind, ..)| *kind).unwrap_or("maven")
}

/// `C:\Program Files\*maven*\bin` 같은 패턴에 맞는 폴더
fn glob(pattern: &str) -> Vec<PathBuf> {
    let mut parts = pattern.split('\\');
    let mut found = vec![PathBuf::from(format!("{}\\", parts.next().unwrap_or("")))];
    for part in parts {
        found = found
            .iter()
            .flat_map(|dir| {
                if !part.contains('*') {
                    return vec![dir.join(part)];
                }
                let wanted = part.to_lowercase();
                let name = |d: &PathBuf| d.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                folders(dir).into_iter().filter(|d| glob_match(&wanted, &name(d))).collect()
            })
            .collect();
    }
    found
}

/// PATH 에 없더라도 흔한 설치 위치에서 mvn / gradle 을 찾아 본다. 못 찾으면 빈 문자열.
pub fn find_tool(name: &str) -> String {
    if let Some(found) = proc::which(name) {
        return found.display().to_string();
    }
    let maven = name == "mvn";
    let exe = if maven { "mvn.cmd" } else { "gradle.bat" };
    let var = |name: &str, default: &str| std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or(default.into());
    let homes: &[&str] = if maven { &["MAVEN_HOME", "M2_HOME"] } else { &["GRADLE_HOME"] };
    let at_home = homes.iter().map(|h| var(h, "")).filter(|h| !h.is_empty()).map(|h| Path::new(&h).join("bin").join(exe));
    if let Some(found) = at_home.into_iter().find(|p| p.is_file()) {
        return found.display().to_string();
    }
    let (pf, drive, home) = (var("ProgramFiles", r"C:\Program Files"), var("SystemDrive", "C:"), var("USERPROFILE", "C:"));
    let word = if maven { "maven" } else { "gradle" };
    let mut patterns: Vec<String> =
        [&pf, &drive].iter().flat_map(|r| [format!(r"{r}\*{word}*\bin"), format!(r"{r}\*\*{word}*\bin")]).collect();
    if maven {
        patterns.push(format!(r"{pf}\JetBrains\*\plugins\maven\lib\maven3\bin"));
        patterns.push(format!(r"{home}\.m2\wrapper\dists\*\*\*\bin"));
        patterns.push(format!(r"{drive}\ProgramData\chocolatey\lib\maven\*\bin"));
    } else {
        patterns.push(format!(r"{home}\.gradle\wrapper\dists\*\*\*\bin"));
        patterns.push(format!(r"{drive}\ProgramData\chocolatey\lib\gradle\tools\*\bin"));
    }
    let hit = |p: &String| glob(p).into_iter().map(|d| d.join(exe)).rfind(|p| p.is_file());
    patterns.iter().find_map(hit).map(|p| p.display().to_string()).unwrap_or_default()
}

// ------------------------------------------------------------------------------ 반입 zip

const README: &str = "\
sneakernet transfer package
===========================

1. Extract this zip anywhere on a PC inside the air-gapped network (64-bit Windows; nothing needs to be installed).
2. Double-click \"Start sneakernet.exe\".
   It opens \"Step 2: Upload to Nexus\" in the tab of what this zip contains
   (Maven / Gradle, npm, Python, Ubuntu packages or Docker images).
3. Check that \"Downloaded folder\" is the \"bundle\" folder next to this file, fill in Nexus, press Start upload.
4. Maven / Gradle only, optional: \"Step 3: Check\" proves that Maven / Gradle can build using only Nexus.

  sneakernet\\    the program that does the work (it can also be used from a command prompt)
  bundle\\        the downloaded libraries, packages and Docker images
";

/// 이미 압축된 파일은 다시 압축하지 않는다
fn is_packed(name: &str) -> bool {
    let packed = [".jar", ".aar", ".war", ".zip", ".exe.gz", ".tgz", ".gz", ".whl", ".deb"];
    packed.iter().any(|end| name.ends_with(end)) || name.contains("/_docker/")
}

/// 프로그램과 수집 결과(bundle/)를 zip 하나로 묶는다. 넣은 파일 수를 돌려준다. 멈추면 Err("stopped").
pub fn write_transfer_zip(
    gui: &Path, cli: &Path, bundle: &Path, dest: &Path, time: (u16, u16), progress: impl Fn(String), cancelled: impl Fn() -> bool,
) -> Result<usize, String> {
    let err = |e: std::io::Error| e.to_string();
    let mut files = vec![(gui.to_path_buf(), "Start sneakernet.exe".to_string()), (cli.to_path_buf(), "sneakernet/sneakernet.exe".into())];
    let repos = cli.with_file_name("repos.json"); // 고쳐 쓰는 PC 가 있으면 폐쇄망에서도 같은 설정으로
    if repos.is_file() {
        files.push((repos, "sneakernet/repos.json".into()));
    }
    files.extend(walk(bundle).into_iter().map(|(rel, path)| (path, format!("bundle/{rel}"))));
    let mut out = zip::Writer::create(dest, time).map_err(err)?;
    out.add("READ ME FIRST.txt", &mut README.replace('\n', "\r\n").as_bytes(), true).map_err(err)?;
    for (i, (path, name)) in files.iter().enumerate() {
        if cancelled() {
            return Err("stopped".into());
        }
        let mut data = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        out.add(name, &mut data, !is_packed(name)).map_err(err)?;
        if (i + 1) % 200 == 0 {
            progress(format!("  {} / {} files\n", i + 1, files.len()));
        }
    }
    out.finish().map_err(err)?;
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sneakernet::common::TempDir;

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn transfer_zip_has_program_and_bundle() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let (gui, cli, bundle) = (tmp.0.join("g.exe"), tmp.0.join("p").join("c.exe"), tmp.0.join("down"));
        put(&tmp.0, "g.exe", "gui");
        put(&tmp.0, "p/c.exe", "cli");
        put(&bundle, "_artifacts.csv", "x");
        put(&bundle, "a/b/1/b-1.jar", "jar");
        let dest = tmp.0.join("t.zip");
        assert_eq!(write_transfer_zip(&gui, &cli, &bundle, &dest, (0, 0), |_| (), || false).unwrap(), 4);
        let out = tmp.0.join("x");
        zip::extract(&dest, &out).unwrap();
        for name in ["READ ME FIRST.txt", "Start sneakernet.exe", "sneakernet/sneakernet.exe", "bundle/a/b/1/b-1.jar"] {
            assert!(out.join(name).is_file(), "{name}");
        }
        assert_eq!(find_bundle(&out), Some(out.join("bundle")));
        assert!(write_transfer_zip(&gui, &cli, &bundle, &dest, (0, 0), |_| (), || true).is_err());
    }

    #[test]
    fn kind_of_a_bundle() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        for (rel, kind) in [("_npm/a/a-1.tgz", "npm"), ("_pypi/a.whl", "pypi"), ("_apt/a.deb", "apt"), ("_docker/a.tar", "docker")] {
            let root = tmp.0.join(kind);
            put(&root, rel, "");
            put(&root, "_samples/x", "");
            assert_eq!(bundle_kind(&root), kind);
        }
        put(&tmp.0.join("npm"), "org/x/1/x-1.jar", "");
        assert_eq!(bundle_kind(&tmp.0.join("npm")), "maven");
        assert_eq!(bundle_kind(&tmp.0.join("none")), "maven");
    }

    #[test]
    fn folders_by_pattern() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        put(&tmp.0, "tools/Apache-Maven-3.9/bin/mvn.cmd", "");
        put(&tmp.0, "tools/other/bin/x", "");
        let found = glob(&format!(r"{}\*\*maven*\bin", tmp.0.display()));
        assert_eq!(found, [tmp.0.join("tools").join("Apache-Maven-3.9").join("bin")]);
    }

    #[test]
    fn target_systems() {
        let cfg = Config::load(None).unwrap();
        let on = |kind: &str| -> Vec<String> { platforms(&cfg, kind).into_iter().filter(|p| p.1).map(|p| p.0).collect() };
        assert_eq!(on("maven"), ["linux-x86_64", "windows-x86_64"]);
        assert_eq!(on("docker"), ["linux-x86_64"]);
        assert_eq!(on("apt"), ["linux-x86_64"]);
        assert!(version_text().starts_with(VERSION));
    }
}
