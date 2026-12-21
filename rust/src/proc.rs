//! mvn / gradle 찾기와 실행 (Python 판 snk/common.py 의 find_tool, run_cmd, run_java_cmd, log_tail).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{Error, info, warning};

/// 자식은 창 없는 콘솔에서, 표준 입력 없이 띄운다. 그냥 띄우면 GUI 에서 실행마다 콘솔 창이 열리고,
/// 그 창이 닫히면 자식이 0xC000013A 로 죽는다 (2026-12-16).
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

pub fn exit_code(status: &ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// shutil.which: Windows 에서는 PATHEXT 의 확장자가 붙은 것만 (mvn 옆의 확장자 없는 셸 스크립트는 건너뛴다).
pub fn which(cmd: &str) -> Option<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let exts: Vec<&str> = exts.split(';').filter(|e| !e.is_empty()).collect();
        let has_ext = exts.iter().any(|e| cmd.to_lowercase().ends_with(&e.to_lowercase()));
        let with_ext = exts.iter().map(|e| format!("{cmd}{}", e.to_lowercase()));
        if has_ext { std::iter::once(cmd.to_string()).chain(with_ext).collect() } else { with_ext.collect() }
    } else {
        vec![cmd.to_string()]
    };
    if cmd.contains(['/', '\\']) {
        return names.iter().map(PathBuf::from).find(|p| p.is_file());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>()).find(|p| p.is_file())
}

pub fn find_tool(name: &str, given: Option<&str>) -> Result<PathBuf, Error> {
    let cmd = given.filter(|g| !g.is_empty()).unwrap_or(name);
    which(cmd).ok_or_else(|| {
        Error::new(format!("실행 파일 '{cmd}' 을(를) PATH 에서 찾을 수 없습니다. 설치하거나 --{name}-cmd 로 경로를 지정하세요."))
    })
}

/// 로그 첫 줄에 남기는 명령. 빈칸 등이 있으면 작은따옴표로 싼다 (shlex.quote).
fn shell_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

pub type Env = Vec<(String, String)>;

/// mvn / gradle 이 도는 동안 로그와 받은 파일 크기를 보고 진행 상황을 알려 준다.
/// item 은 로그 한 줄에서 지금 해석 중인 항목의 번호(names 의 순번)를 찾는다.
pub struct Progress {
    label: String,
    dir: PathBuf,
    item: fn(&str) -> Option<usize>,
    names: Vec<String>,
    seen: HashSet<usize>,
    current: Option<usize>,
    start: Instant,
    base: u64,
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

impl Progress {
    pub fn new(label: String, dir: PathBuf, item: fn(&str) -> Option<usize>, names: Vec<String>) -> Progress {
        let base = dir_size(&dir); // 이전 단계에서 이미 받은 것은 빼고 센다
        Progress { label, dir, item, names, seen: HashSet::new(), current: None, start: Instant::now(), base }
    }

    fn size(&self) -> f64 {
        crate::common::mib(dir_size(&self.dir).saturating_sub(self.base))
    }

    /// 새로 늘어난 로그를 읽는다. 해석 중인 항목이 바뀌었으면 true.
    fn feed(&mut self, text: &str) -> bool {
        let before = self.current;
        for i in text.lines().filter_map(self.item) {
            self.current = Some(i);
            self.seen.insert(i);
        }
        self.current != before
    }

    fn message(&self) -> String {
        let tail = format!("받은 크기 {:.1} MiB, {}", self.size(), crate::common::elapsed(self.start));
        match self.current {
            Some(i) if !self.names.is_empty() => {
                let name = self.names.get(i).cloned().unwrap_or(format!("#{i}"));
                let done = self.seen.len().saturating_sub(1);
                format!("{} 좌표 {done}/{} 완료, 지금: {name} ({tail})", self.label, self.names.len())
            }
            _ => format!("{} 진행 중 ({tail})", self.label),
        }
    }

    /// 같은 명령을 다시 돌릴 때 (받은 크기는 이어서 센다).
    pub fn restart(&mut self) {
        self.seen.clear();
        self.current = None;
    }

    fn finish(&self, rc: i32) {
        if rc == 0 {
            info!("{} 끝 (받은 크기 {:.1} MiB)", self.label, self.size());
        } else {
            info!("{} 끝, 일부 실패 (종료 코드 {rc}, 받은 크기 {:.1} MiB)", self.label, self.size());
        }
    }
}

/// 실행하고 출력을 로그 파일 뒤에 붙인다.
pub fn run(program: &Path, args: &[String], logfile: &Path, env: &Env, cwd: Option<&Path>, progress: Option<&mut Progress>) -> Result<i32, Error> {
    let fail = |e: std::io::Error| Error::new(format!("{} 을(를) 실행하지 못했습니다: {e}", program.display()));
    if let Some(dir) = logfile.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(logfile).map_err(fail)?;
    let shown: Vec<String> =
        std::iter::once(program.display().to_string()).chain(args.iter().cloned()).map(|a| shell_quote(&a)).collect();
    writeln!(log, "$ {}", shown.join(" ")).map_err(fail)?;
    let mut pos = logfile.metadata().map(|m| m.len()).unwrap_or(0);
    let mut cmd = command(program);
    cmd.args(args).envs(env.iter().map(|(k, v)| (k, v))).stdout(log.try_clone().map_err(fail)?).stderr(log);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().map_err(fail)?;
    drop(cmd); // 로그 파일을 놓는다
    let Some(progress) = progress else {
        return child.wait().map(|s| exit_code(&s)).map_err(fail);
    };
    let (mut looked, mut told) = (Instant::now(), Instant::now());
    loop {
        let done = child.try_wait().map_err(fail)?;
        if done.is_some() || looked.elapsed() >= Duration::from_secs(3) {
            looked = Instant::now();
            // 끝나지 않은 줄은 다음에 읽는다
            let text = read_bytes(logfile, pos);
            let whole = text.iter().rposition(|&b| b == b'\n').map(|i| i + 1).unwrap_or(0);
            pos += whole as u64;
            let changed = progress.feed(&String::from_utf8_lossy(&text[..whole]));
            if let Some(status) = done {
                let rc = exit_code(&status);
                progress.finish(rc);
                return Ok(rc);
            }
            if changed || told.elapsed() >= Duration::from_secs(15) {
                info!("{}", progress.message());
                told = Instant::now();
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

const WINDOWS_TRUST_ARG: &str = "-Djavax.net.ssl.trustStoreType=Windows-ROOT";
static USE_WINDOWS_TRUST: AtomicBool = AtomicBool::new(false); // 한 번 확인되면 이후 실행에서는 처음부터 넣는다

/// mvn / gradle 실행. Windows 에서 인증서 오류(PKIX)로 실패하면 Windows 인증서 저장소로 한 번 더 실행한다
/// (회사 SSL 검사가 있으면 Java 의 자체 cacerts 로는 실패한다). (종료 코드, 이번 실행의 로그)
pub fn run_java(program: &Path, args: &[String], logfile: &Path, env: &Env, mut progress: Option<&mut Progress>) -> Result<(i32, String), Error> {
    let size = || logfile.metadata().map(|m| m.len()).unwrap_or(0);
    let start = size();
    let trusted: Vec<String> = std::iter::once(WINDOWS_TRUST_ARG.to_string()).chain(args.iter().cloned()).collect();
    let trust = USE_WINDOWS_TRUST.load(Ordering::SeqCst);
    let rc = run(program, if trust { &trusted } else { args }, logfile, env, None, progress.as_deref_mut())?;
    let text = read_from(logfile, start);
    let untrusted = text.contains("PKIX path building failed") || text.contains("unable to find valid certification path");
    if rc == 0 || trust || !cfg!(windows) || !untrusted {
        return Ok((rc, text));
    }
    warning!(
        "Java 가 저장소의 HTTPS 인증서를 믿지 못했습니다 (회사 SSL 검사 인증서로 보입니다). \
         Windows 인증서 저장소를 쓰도록 해서 다시 실행합니다."
    );
    USE_WINDOWS_TRUST.store(true, Ordering::SeqCst);
    if let Some(p) = progress.as_deref_mut() {
        p.restart();
    }
    let start = size();
    let rc = run(program, &trusted, logfile, env, None, progress)?;
    Ok((rc, read_from(logfile, start)))
}

static JAVA_HOME: Mutex<Option<PathBuf>> = Mutex::new(None); // 한 번 바꾸면 이후 실행에는 처음부터 쓴다

fn java_env(home: &Path, env: &Env) -> Env {
    let path = std::env::var("PATH").unwrap_or_default();
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut env = env.clone();
    env.push(("JAVA_HOME".into(), home.display().to_string()));
    env.push(("PATH".into(), format!("{}{sep}{path}", home.join("bin").display())));
    env
}

/// gradle 실행. 지금 JDK 가 이 Gradle 에 너무 새 것이면 fallback 이 주는 JDK 로 한 번 더 실행한다.
/// 어느 Gradle 이 어느 JDK 까지 되는지는 판마다 달라 미리 따지지 않는다 (2026-12-14, Gradle 9.1 + JDK 27).
pub fn run_gradle(program: &Path, args: &[String], logfile: &Path, env: &Env, mut progress: Option<&mut Progress>,
                  fallback: &dyn Fn() -> Result<Option<PathBuf>, Error>) -> Result<i32, Error> {
    let chosen = JAVA_HOME.lock().unwrap().clone();
    let first = chosen.as_ref().map(|h| java_env(h, env)).unwrap_or_else(|| env.clone());
    let (rc, text) = run_java(program, args, logfile, &first, progress.as_deref_mut())?;
    if rc == 0 || chosen.is_some() {
        return Ok(rc);
    }
    let Some(java) = java_too_new(&text) else { return Ok(rc) };
    let now = std::env::var_os("JAVA_HOME").map(PathBuf::from);
    let Some(home) = fallback()?.filter(|h| Some(h) != now.as_ref()) else {
        warning!("이 Gradle 은 지금 JDK(Java {java})를 지원하지 않습니다. 더 새 Gradle 을 쓰거나 JDK 17 을 지정하세요.");
        return Ok(rc);
    };
    warning!("이 Gradle 은 지금 JDK(Java {java})를 지원하지 않아 {} 의 JDK 로 다시 실행합니다.", home.display());
    *JAVA_HOME.lock().unwrap() = Some(home.clone());
    if let Some(p) = progress.as_deref_mut() {
        p.restart();
    }
    Ok(run_java(program, args, logfile, &java_env(&home, env), progress)?.0)
}

/// Gradle 이 지원하는 것보다 새 JDK 로 돌면 build script 를 컴파일하다 이 오류로 죽는다. 그 JDK 의 버전.
fn java_too_new(log: &str) -> Option<u32> {
    let (_, rest) = log.split_once("Unsupported class file major version ")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u32>().ok()?.checked_sub(44)
}

fn read_bytes(path: &Path, start: u64) -> Vec<u8> {
    let mut data = Vec::new();
    if let Ok(mut f) = std::fs::File::open(path)
        && f.seek(SeekFrom::Start(start)).is_ok()
    {
        let _ = f.read_to_end(&mut data);
    }
    data
}

fn read_from(path: &Path, start: u64) -> String {
    String::from_utf8_lossy(&read_bytes(path, start)).to_string()
}

pub fn log_tail(path: &Path, count: usize) -> String {
    let text = read_from(path, 0);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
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
    fn progress_counts_coordinates() {
        let mut p = Progress::new("Maven".into(), PathBuf::from("none"), |l| l.strip_prefix("m")?.parse().ok(), vec!["a:b:1".into(), "c:d:2".into()]);
        assert!(p.message().starts_with("Maven 진행 중 (받은 크기 0.0 MiB, 0분"));
        assert!(p.feed("m0\nx\nm1\n"));
        assert!(!p.feed("m1\n"));
        assert!(p.message().starts_with("Maven 좌표 1/2 완료, 지금: c:d:2 ("));
    }

    #[test]
    fn quote_like_shlex() {
        assert_eq!(shell_quote("-Da=http://x/y"), "-Da=http://x/y");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote(""), "''");
    }
}
