//! Maven 수집: 빈 로컬 저장소에서 mvn 을 실제로 실행해 의존성/플러그인을 모두 내려받는다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::common::{DEPENDENCY_PLUGIN, Gav, Platform, Repo, make_dir, read_text, split_command, write};
use crate::proc::{self, Progress, log_tail};
use crate::upload::repr;
use crate::verify::escape;
use crate::{Error, info, re, warning};

pub struct Maven<'a> {
    pub program: &'a Path,
    pub work: &'a Path,
    pub logs: &'a Path,
    pub repos: &'a [Repo],
    pub host: &'a str,
}

/// 'g:a:type:version:scope' 또는 'g:a:type:classifier:version:scope'
fn tree_gav(text: &str) -> Option<Gav> {
    let p: Vec<&str> = text.split(':').collect();
    matches!(p.len(), 5 | 6).then(|| Gav::new(p[0], p[1], p[p.len() - 2]))
}

/// dependency:tree -Dverbose 출력에서 (직접 의존성, 충돌/중복으로 탈락한 것) 를 뽑는다.
fn parse_tree(text: &str) -> (BTreeSet<Gav>, BTreeSet<Gav>) {
    let find = |rx: &regex_lite::Regex| rx.captures_iter(text).filter_map(|c| tree_gav(&c[1])).collect();
    (find(re!(r"(?m)^[+\\]- ([^\s()]+)")), find(re!(r"\(([^\s()]+) - [^)]*omitted for (?:conflict|duplicate)")))
}

/// -fae 리액터 로그에서 실패한 모듈(m<번호>)을 그 모듈의 좌표와 첫 오류 문장으로 바꾼다.
fn failed_modules(log: &str, gavs: &[Gav]) -> BTreeMap<Gav, String> {
    let mut failed = BTreeMap::new();
    for c in re!(r"\[ERROR\] Failed to execute goal .*? on project m(\d+): (.+)").captures_iter(log) {
        if let Some(gav) = c[1].parse::<usize>().ok().and_then(|i| gavs.get(i)) {
            let why = c[2].split(" -> [Help").next().unwrap_or("").trim().to_string();
            failed.entry(gav.clone()).or_insert(why);
        }
    }
    failed
}

fn dependency_xml(gav: &Gav, pom_only: bool) -> String {
    format!(
        "<dependency><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version>{}</dependency>",
        escape(&gav.group),
        escape(&gav.artifact),
        escape(&gav.version),
        if pom_only { "<type>pom</type>" } else { "" }
    )
}

const PROJECT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n  <modelVersion>4.0.0</modelVersion>\n";

/// 주어진 좌표들을 직접 의존성으로 갖는 단일 pom.xml (샘플/검증용).
pub fn synthetic_pom(gavs: &[Gav]) -> String {
    let deps: Vec<String> = gavs.iter().map(|g| dependency_xml(g, false)).collect();
    format!(
        "{PROJECT}  <groupId>bundler.tmp</groupId><artifactId>coordinates</artifactId><version>1</version>\n  \
         <dependencies>\n    {}\n  </dependencies>\n</project>\n",
        deps.join("\n    ")
    )
}

/// 좌표 하나당 모듈 하나인 리액터를 만든다. 각 좌표는 서로 독립적으로(버전 충돌 없이) 해석된다.
/// jar 가 없는 좌표(parent / BOM, pom_only)는 <type>pom</type> 으로 넣는다.
fn write_reactor(dir: &Path, gavs: &[Gav], pom_only: &BTreeSet<Gav>) -> Result<PathBuf, Error> {
    let mut modules = String::new();
    for (i, gav) in gavs.iter().enumerate() {
        modules += &format!("<module>m{i}</module>");
        let module = dir.join(format!("m{i}"));
        make_dir(&module)?;
        write(
            &module.join("pom.xml"),
            format!(
                "{PROJECT}  <groupId>bundler.tmp</groupId><artifactId>m{i}</artifactId><version>1</version>\n  \
                 <dependencies>{}</dependencies>\n</project>\n",
                dependency_xml(gav, pom_only.contains(gav))
            ),
        )?;
    }
    let pom = dir.join("pom.xml");
    write(
        &pom,
        format!(
            "{PROJECT}  <groupId>bundler.tmp</groupId><artifactId>reactor</artifactId><version>1</version>\
             <packaging>pom</packaging>\n  <modules>{modules}</modules>\n</project>\n"
        ),
    )?;
    Ok(pom)
}

static OS_OVERRIDE_BROKEN: AtomicBool = AtomicBool::new(false); // 한 번 확인되면 처음부터 os.name / os.arch 를 뺀다

impl Maven<'_> {
    /// 저장소, 로컬 저장소, 대상 플랫폼 인자. 사용자 ~/.m2/settings.xml 의 영향을 받지 않도록 전용 settings 를 쓴다.
    fn base_args(&self, platform: Option<&Platform>) -> Result<Vec<String>, Error> {
        let dir = self.work.join("maven-settings");
        make_dir(&dir)?;
        let repos = |tag: &str| -> String {
            let one = |r: &Repo| {
                format!(
                    "<{tag}><id>{}</id><url>{}</url><releases><enabled>true</enabled></releases>\
                     <snapshots><enabled>false</enabled></snapshots></{tag}>",
                    escape(&r.id),
                    escape(&r.url)
                )
            };
            self.repos.iter().map(one).collect()
        };
        let settings = dir.join("settings.xml");
        write(
            &settings,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<settings>\n  <profiles><profile><id>bundler</id>\n    \
                 <repositories>{}</repositories>\n    <pluginRepositories>{}</pluginRepositories>\n  </profile></profiles>\n  \
                 <activeProfiles><activeProfile>bundler</activeProfile></activeProfiles>\n</settings>\n",
                repos("repository"),
                repos("pluginRepository")
            ),
        )?;
        // 전역 settings 는 비워서 Maven 3.8+ 의 기본 http 차단 미러 등의 영향을 없앤다
        let global = dir.join("global-settings.xml");
        write(&global, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<settings/>\n")?;
        make_dir(&self.m2())?;
        let mut args: Vec<String> = ["-B", "-ntp", "-s"].map(String::from).to_vec();
        args.extend([settings.display().to_string(), "-gs".into(), global.display().to_string()]);
        args.push(format!("-Dmaven.repo.local={}", self.m2().display()));
        if let Some(p) = platform.filter(|p| p.key != self.host) {
            // 다른 플랫폼 기준으로 해석되도록 os 속성을 덮어쓴다 (프로필 활성화, os-maven-plugin 용)
            for (name, key) in [
                ("os.name", "os_name"),
                ("os.arch", "os_arch"),
                ("os.detected.name", "detected_name"),
                ("os.detected.arch", "detected_arch"),
                ("os.detected.classifier", "detected_classifier"),
            ] {
                args.push(format!("-D{name}={}", p.get(key)));
            }
        }
        Ok(args)
    }

    fn m2(&self) -> PathBuf {
        self.work.join("m2")
    }

    fn run(&self, args: &[String], log: &Path, mut progress: Option<&mut Progress>) -> Result<i32, Error> {
        let without: Vec<String> =
            args.iter().filter(|a| !a.starts_with("-Dos.name=") && !a.starts_with("-Dos.arch=")).cloned().collect();
        let env = Vec::new();
        if OS_OVERRIDE_BROKEN.load(Ordering::SeqCst) {
            return Ok(proc::run_java(self.program, &without, log, &env, progress)?.0);
        }
        let (rc, _) = proc::run_java(self.program, args, log, &env, progress.as_deref_mut())?;
        if rc == 0 || without.len() == args.len() || !log_tail(log, 80).contains("SocketOptions") {
            return Ok(rc);
        }
        // JDK 12+ 는 os.name 으로 소켓 구현 클래스를 고르므로 다른 OS 이름을 주면 첫 HTTP 연결에서 죽는다
        warning!(
            "이 JDK 에서는 os.name 덮어쓰기가 동작하지 않아 os.detected.* 만으로 다시 실행합니다 \
             (<os> 프로필 활성화는 호스트 기준, 네이티브 파일은 native_hints 보강에 의존)."
        );
        OS_OVERRIDE_BROKEN.store(true, Ordering::SeqCst);
        if let Some(p) = progress.as_deref_mut() {
            p.restart();
        }
        Ok(proc::run_java(self.program, &without, log, &env, progress)?.0)
    }

    pub fn project_log(&self, platform: &Platform) -> PathBuf {
        self.logs.join(format!("maven-{}.log", platform.key))
    }

    /// pom 하나를 해석한다. (직접 의존성, 탈락한 버전)
    pub fn project(
        &self, pom: &Path, platform: &Platform, goals: Option<&str>,
    ) -> Result<(BTreeSet<Gav>, BTreeSet<Gav>), Error> {
        let key = &platform.key;
        let log = self.project_log(platform);
        let mut base = self.base_args(Some(platform))?;
        base.extend(["-f".into(), pom.display().to_string()]);
        let with = |more: Vec<String>| -> Vec<String> { base.iter().cloned().chain(more).collect() };

        info!("Maven 해석 [{key}]: {}", pom.display());
        let mut progress = Progress::new(format!("Maven [{key}]"), self.m2(), |_| None, Vec::new());
        let rc = self.run(&with(vec![format!("{DEPENDENCY_PLUGIN}:go-offline")]), &log, Some(&mut progress))?;
        if rc != 0 {
            return Err(Error::new(format!(
                "mvn dependency:go-offline 실패 (종료 코드 {rc}). 로그: {}\n{}",
                log.display(),
                log_tail(&log, 25)
            )));
        }
        let tree = self.work.join(format!("maven-tree-{key}.txt"));
        let args = [
            format!("{DEPENDENCY_PLUGIN}:tree"),
            "-Dverbose".into(),
            "-DoutputType=text".into(),
            format!("-DoutputFile={}", tree.display()),
        ];
        let found = if self.run(&with(args.to_vec()), &log, None)? == 0 && tree.exists() {
            parse_tree(&read_text(&tree))
        } else {
            warning!("dependency:tree 실패 - 탈락 버전 수집이 건너뛰어집니다 (로그: {})", log.display());
            Default::default()
        };
        if let Some(goals) = goals.filter(|g| !g.trim().is_empty()) {
            let rc = self.run(&with(split_command(goals)), &log, None)?;
            if rc != 0 {
                return Err(Error::new(format!(
                    "추가 Maven 목표 실패 ({}, 종료 코드 {rc}). 로그: {}\n{}",
                    repr(goals),
                    log.display(),
                    log_tail(&log, 25)
                )));
            }
        }
        Ok(found)
    }

    pub fn coordinates_log(&self, tag: &str) -> PathBuf {
        self.logs.join(format!("maven-{tag}.log"))
    }

    /// 좌표 목록을 해석한다. 일부가 실패해도 계속하고(-fae), 실패한 좌표와 이유를 돌려준다.
    /// strict 이면 어느 좌표가 실패했는지 알 수 없는 실패(mvn 자체가 실행되지 않음 등)만 오류로 올린다.
    pub fn coordinates(
        &self, gavs: &BTreeSet<Gav>, platform: Option<&Platform>, tag: &str, pom_only: &BTreeSet<Gav>, strict: bool,
    ) -> Result<BTreeMap<Gav, String>, Error> {
        if gavs.is_empty() {
            return Ok(BTreeMap::new());
        }
        let gavs: Vec<Gav> = gavs.iter().cloned().collect();
        let mut args = self.base_args(platform)?;
        let pom = write_reactor(&self.work.join(format!("maven-reactor-{tag}")), &gavs, pom_only)?;
        let log = self.coordinates_log(tag);
        info!("Maven 해석 [{tag}]: 좌표 {}개", gavs.len());
        args.extend(["-fae".into(), "-f".into(), pom.display().to_string(), format!("{DEPENDENCY_PLUGIN}:go-offline")]);
        // 리액터는 모듈(m<번호>)마다 "Building m<번호> 1 ... [k/N]" 을 찍는다
        let item = |line: &str| line.split_once("Building m")?.1.split_once(' ')?.0.parse().ok();
        let names = gavs.iter().map(Gav::to_string).collect();
        let mut progress = Progress::new(format!("Maven [{tag}]"), self.m2(), item, names);
        let rc = self.run(&args, &log, Some(&mut progress))?;
        if rc == 0 {
            return Ok(BTreeMap::new());
        }
        let failed = failed_modules(&read_text(&log), &gavs);
        if strict && failed.is_empty() {
            return Err(Error::new(format!(
                "Maven 좌표 해석 실패 (종료 코드 {rc}). 로그: {}\n{}",
                log.display(),
                log_tail(&log, 25)
            )));
        }
        warning!("Maven 좌표 해석 중 일부 실패 [{tag}]: {}개 (로그: {})", failed.len(), log.display());
        Ok(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_tree() {
        let tree = "app:input:jar:1\n+- com.example:lib-a:jar:1.0:compile\n|  \\- com.example:lib-b:jar:1.0:compile\n\
                    +- (com.example:lib-b:jar:2.0:compile - omitted for conflict with 1.0)\n\
                    |  \\- (com.example:lib-b:jar:1.0:compile - version managed from 0.9; omitted for duplicate)\n\
                    \\- com.example:lib-c:jar:linux-x86_64:1.0:runtime\n";
        let (direct, losers) = parse_tree(tree);
        let gav = |a: &str, v: &str| Gav::new("com.example", a, v);
        assert_eq!(direct, BTreeSet::from([gav("lib-a", "1.0"), gav("lib-c", "1.0")]));
        assert_eq!(losers, BTreeSet::from([gav("lib-b", "1.0"), gav("lib-b", "2.0")]));
    }

    #[test]
    fn failed_module_names() {
        let gavs = [Gav::new("a", "x", "1"), Gav::new("b", "y", "2")];
        let log = "[ERROR] Failed to execute goal org.x:p:3.8.1:go-offline (default-cli) on project m1: Could not \
                   resolve dependencies for project bundler.tmp:m1:jar:1 -> [Help 1]\n";
        let failed = failed_modules(log, &gavs);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[&gavs[1]], "Could not resolve dependencies for project bundler.tmp:m1:jar:1");
    }
}
