//! mvn / gradle 찾기와 실행 (Python 판 snk/common.py 의 find_tool, run_cmd, run_java_cmd, log_tail).

use std::ffi::OsStr;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Error, warning};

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
fn which(cmd: &str) -> Option<PathBuf> {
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

type Env<'a> = [(&'a str, &'a str)];

/// 실행하고 출력을 로그 파일 뒤에 붙인다.
fn run(program: &Path, args: &[String], logfile: &Path, env: &Env) -> Result<i32, Error> {
    let fail = |e: std::io::Error| Error::new(format!("{} 을(를) 실행하지 못했습니다: {e}", program.display()));
    if let Some(dir) = logfile.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(logfile).map_err(fail)?;
    let shown: Vec<String> =
        std::iter::once(program.display().to_string()).chain(args.iter().cloned()).map(|a| shell_quote(&a)).collect();
    writeln!(log, "$ {}", shown.join(" ")).map_err(fail)?;
    let status = command(program)
        .args(args)
        .envs(env.iter().copied())
        .stdout(log.try_clone().map_err(fail)?)
        .stderr(log)
        .status()
        .map_err(fail)?;
    Ok(exit_code(&status))
}

const WINDOWS_TRUST_ARG: &str = "-Djavax.net.ssl.trustStoreType=Windows-ROOT";
static USE_WINDOWS_TRUST: AtomicBool = AtomicBool::new(false); // 한 번 확인되면 이후 실행에서는 처음부터 넣는다

/// mvn / gradle 실행. Windows 에서 인증서 오류(PKIX)로 실패하면 Windows 인증서 저장소로 한 번 더 실행한다
/// (회사 SSL 검사가 있으면 Java 의 자체 cacerts 로는 실패한다). (종료 코드, 이번 실행의 로그)
pub fn run_java(program: &Path, args: &[String], logfile: &Path, env: &Env) -> Result<(i32, String), Error> {
    let start = logfile.metadata().map(|m| m.len()).unwrap_or(0);
    let trusted: Vec<String> = std::iter::once(WINDOWS_TRUST_ARG.to_string()).chain(args.iter().cloned()).collect();
    let trust = USE_WINDOWS_TRUST.load(Ordering::SeqCst);
    let rc = run(program, if trust { &trusted } else { args }, logfile, env)?;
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
    let start = logfile.metadata().map(|m| m.len()).unwrap_or(0);
    let rc = run(program, &trusted, logfile, env)?;
    Ok((rc, read_from(logfile, start)))
}

fn read_from(path: &Path, start: u64) -> String {
    let mut data = Vec::new();
    if let Ok(mut f) = std::fs::File::open(path)
        && f.seek(SeekFrom::Start(start)).is_ok()
    {
        let _ = f.read_to_end(&mut data);
    }
    String::from_utf8_lossy(&data).to_string()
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
    fn quote_like_shlex() {
        assert_eq!(shell_quote("-Da=http://x/y"), "-Da=http://x/y");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote(""), "''");
    }
}
