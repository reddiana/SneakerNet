//! Gradle 수집: init script 로 모든 resolvable configuration 을 강제 해석한다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::common::{Gav, Platform, Repo, make_dir, read_text, remove_dir, write};
use crate::proc::{self, Progress, log_tail};
use crate::verify::INIT_SCRIPTS;
use crate::{Error, info, re, warning};

pub struct Gradle<'a> {
    pub program: &'a Path,
    pub work: &'a Path,
    pub logs: &'a Path,
    pub repos: &'a [Repo],
    pub host: &'a str,
    /// 다운로드 캐시 프록시 주소. init script 가 빌드에 적힌 저장소도 이 주소를 거치게 바꾼다.
    pub proxy: Option<&'a str>,
    /// Gradle 이 지금 JDK 를 지원하지 않을 때 쓸 JDK
    pub fallback: &'a dyn Fn() -> Result<Option<PathBuf>, Error>,
}

#[derive(Default)]
pub struct Resolved {
    pub requested: BTreeSet<Gav>,
    pub direct: BTreeSet<Gav>,
    pub selected: BTreeSet<Gav>,
    pub unresolved: Vec<String>,
}

const JVM_RUNTIME: &str = "// 자동 생성: 좌표 목록 해석용
apply plugin: 'java-base'
def jvmRuntime = { Configuration c ->
    c.attributes {
        attribute(Usage.USAGE_ATTRIBUTE, objects.named(Usage, Usage.JAVA_RUNTIME))
        attribute(Category.CATEGORY_ATTRIBUTE, objects.named(Category, Category.LIBRARY))
        attribute(LibraryElements.LIBRARY_ELEMENTS_ATTRIBUTE, objects.named(LibraryElements, LibraryElements.JAR))
        attribute(Bundling.BUNDLING_ATTRIBUTE, objects.named(Bundling, Bundling.EXTERNAL))
        attribute(TargetJvmEnvironment.TARGET_JVM_ENVIRONMENT_ATTRIBUTE,
                  objects.named(TargetJvmEnvironment, TargetJvmEnvironment.STANDARD_JVM))
    }
}
configurations {
";

/// 좌표 하나당 configuration 하나 (서로 독립적으로 해석).
///
/// configuration 에 java 런타임 클래스패스와 같은 속성을 준다. 속성이 없으면 Gradle 모듈 메타데이터에
/// 변형이 여럿인 라이브러리(guava 의 jre / android 등)에서 변형을 고르지 못해 해석이 실패한다.
/// java-base 는 그 속성들의 호환/우선순위 규칙을 등록할 뿐 configuration 을 만들지 않는다.
/// jar 가 없는 좌표(parent / BOM, pom_only)는 platform() 으로 넣는다. junit-bom 처럼 .module 에 platform 변형만
/// 있는 BOM 은 library 속성으로는 고를 변형이 없어 실패한다.
fn synthetic_build(gavs: &[Gav], pom_only: &BTreeSet<Gav>) -> String {
    let mut s = String::from(JVM_RUNTIME);
    for i in 0..gavs.len() {
        s += &format!("    create('c{i}') {{ jvmRuntime(it) }}\n");
    }
    s += "}\ndependencies {\n";
    for (i, g) in gavs.iter().enumerate() {
        let dep = if pom_only.contains(g) { format!("platform('{g}')") } else { format!("'{g}'") };
        s += &format!("    add('c{i}', {dep})\n");
    }
    s + "}\n"
}

/// 좌표 목록 샘플(검증용) build.gradle.
pub fn sample_build(gavs: &[Gav]) -> String {
    let deps: String = gavs.iter().map(|g| format!("    implementation '{g}'\n")).collect();
    format!("plugins {{ id 'java-library' }}\nrepositories {{ mavenCentral() }}\ndependencies {{\n{deps}}}\n")
}

/// 해석 결과의 unresolved 줄('... (::c<번호>) : 메시지')을 좌표별 첫 메시지로 바꾼다.
fn failed_coordinates(unresolved: &[String], gavs: &[Gav]) -> BTreeMap<Gav, String> {
    let mut failed = BTreeMap::new();
    for line in unresolved {
        if let Some(c) = re!(r"\(:*c(\d+)\) : (.*)$").captures(line)
            && let Some(gav) = c[1].parse::<usize>().ok().and_then(|i| gavs.get(i))
        {
            failed.entry(gav.clone()).or_insert(c[2].trim().to_string());
        }
    }
    failed
}

impl Gradle<'_> {
    fn run(&self, project: &Path, platform: Option<&Platform>, tag: &str, names: Vec<String>) -> Result<Resolved, Error> {
        let home = self.work.join("gradle-home");
        let out = self.work.join("gradle-out").join(tag);
        make_dir(&home)?;
        remove_dir(&out)?;
        make_dir(&out)?;
        let (name, script) = INIT_SCRIPTS[0];
        let init = self.work.join(name);
        write(&init, script)?;
        let mut args: Vec<String> = vec!["-p".into(), project.display().to_string(), "-I".into(), init.display().to_string()];
        args.extend(["--gradle-user-home".into(), home.display().to_string()]);
        args.extend(["--console=plain", "--no-daemon", "--continue"].map(String::from));
        args.push(format!("-Dbundler.out={}", out.display()));
        args.extend(self.repos.iter().enumerate().map(|(i, r)| format!("-Dbundler.repo.{i}={}", r.url)));
        let extra = self.repos.iter().filter(|r| r.extra).enumerate();
        args.extend(extra.map(|(i, r)| format!("-Dbundler.extra.{i}={}", r.url)));
        args.extend(self.proxy.map(|p| format!("-Dbundler.proxy={p}")));
        if let Some(p) = platform.filter(|p| p.key != self.host) {
            args.extend([format!("-Dos.name={}", p.get("os_name")), format!("-Dos.arch={}", p.get("os_arch"))]);
        }
        args.push("bundlerResolveAll".into());

        let log = self.log(tag);
        info!("Gradle 해석 [{tag}]: {}", project.display());
        // init script 가 configuration 마다 "[bundler] resolving <경로>:<이름>" 을 찍는다 (좌표 모드는 c<번호>)
        let item = |line: &str| {
            let name = line.trim_end().split_once("[bundler] resolving ")?.1;
            name.trim_start_matches(':').strip_prefix('c')?.parse().ok()
        };
        let caches = home.join("caches").join("modules-2");
        let mut progress = Progress::new(format!("Gradle [{tag}]"), caches, item, names);
        let rc = proc::run_gradle(self.program, &args, &log, &Vec::new(), Some(&mut progress), self.fallback)?;
        if rc != 0 {
            return Err(Error::new(format!(
                "gradle 실행 실패 (종료 코드 {rc}). 로그: {}\n{}",
                log.display(),
                log_tail(&log, 25)
            )));
        }
        let lines = |name: &str| -> Vec<String> {
            read_text(&out.join(format!("gradle-{name}.txt"))).lines().map(str::to_string).collect()
        };
        let gavs = |name: &str| lines(name).iter().filter_map(|l| Gav::parse(l)).collect();
        for f in lines("failures") {
            warning!("Gradle configuration 해석 경고: {f}");
        }
        Ok(Resolved {
            requested: gavs("requested"),
            direct: gavs("direct"),
            selected: gavs("selected"),
            unresolved: lines("unresolved"),
        })
    }

    pub fn log(&self, tag: &str) -> PathBuf {
        self.logs.join(format!("gradle-{tag}.log"))
    }

    pub fn project(&self, project: &Path, platform: &Platform) -> Result<Resolved, Error> {
        let result = self.run(project, Some(platform), &format!("project-{}", platform.key), Vec::new())?;
        // configuration 마다 같은 실패가 반복되므로 메시지 기준으로 합친다
        let mut shown: Vec<(&str, &str)> = Vec::new();
        for line in &result.unresolved {
            let why = line.rsplit(" : ").next().unwrap_or(line);
            if !shown.iter().any(|(w, _)| *w == why) {
                shown.push((why, line));
            }
        }
        if !shown.is_empty() {
            let lines: Vec<&str> = shown.iter().map(|(_, l)| *l).collect();
            return Err(Error::new(format!("Gradle 이 해석하지 못한 의존성이 있습니다:\n  {}", lines.join("\n  "))));
        }
        Ok(result)
    }

    /// 좌표 목록을 해석하고 실패한 좌표와 이유를 돌려준다. strict 가 아니면 실패해도 경고만 남긴다(교차 해석 단계).
    pub fn coordinates(
        &self, gavs: &BTreeSet<Gav>, platform: Option<&Platform>, tag: &str, pom_only: &BTreeSet<Gav>, strict: bool,
    ) -> Result<BTreeMap<Gav, String>, Error> {
        if gavs.is_empty() {
            return Ok(BTreeMap::new());
        }
        let gavs: Vec<Gav> = gavs.iter().filter(|g| g.is_safe()).cloned().collect();
        let project = self.work.join(format!("gradle-coords-{tag}"));
        remove_dir(&project)?;
        make_dir(&project)?;
        write(&project.join("settings.gradle"), "rootProject.name = 'bundler-coords'\n")?;
        write(&project.join("build.gradle"), synthetic_build(&gavs, pom_only))?;
        match self.run(&project, platform, tag, gavs.iter().map(Gav::to_string).collect()) {
            Err(e) if strict => Err(e),
            Err(e) => {
                warning!("Gradle 좌표 해석 실패 [{tag}]: {}", e.message);
                Ok(BTreeMap::new())
            }
            Ok(result) => {
                if !strict {
                    for line in result.unresolved.iter().take(10) {
                        warning!("Gradle 해석 실패(교차 해석): {line}");
                    }
                }
                Ok(failed_coordinates(&result.unresolved, &gavs))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_build() {
        let gavs = [Gav::new("a", "b", "1"), Gav::new("org.junit", "junit-bom", "5.11.4")];
        let build = synthetic_build(&gavs, &BTreeSet::from([gavs[1].clone()]));
        assert!(build.contains("add('c0', 'a:b:1')"));
        assert!(build.contains("add('c1', platform('org.junit:junit-bom:5.11.4'))"));
        let failed = failed_coordinates(&["artifact (::c0) : Could not resolve q:z:3.".into()], &gavs);
        assert_eq!(failed[&gavs[0]], "Could not resolve q:z:3.");
    }
}
