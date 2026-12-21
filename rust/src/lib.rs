//! sneakernet: 종속성과 패키지를 모아(collect) 폐쇄망 Nexus 에 올리고(upload) 확인한다(verify).
//! 실행 파일은 gui/main.rs 하나다. 인자가 있으면 여기의 `cli_main` 을 부른다 (docs/architecture.md).

mod apt;
mod cache;
mod cli;
mod collect;
pub mod common;
mod docker;
mod docker_pull;
mod enrich;
mod entities;
mod envinfo;
mod gradle;
mod http;
mod maven;
mod npm;
mod npm_fetch;
mod pom;
pub mod proc;
mod proxy;
mod pypi;
mod stage;
mod tar;
mod tools;
mod upload;
mod verify;
pub mod zip;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const BUILD: &str = env!("SNEAKERNET_BUILD");

/// 사용자에게 보여 줄 오류. fatal 은 업로드를 더 진행해도 의미가 없는 오류 (FatalUploadError).
#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub fatal: bool,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Error {
        Error { message: message.into(), fatal: false }
    }
    pub fn fatal(message: impl Into<String>) -> Error {
        Error { message: message.into(), fatal: true }
    }
}

// Python logging 의 "%(levelname)s %(message)s" (표준 오류)
#[macro_export]
macro_rules! info { ($($t:tt)*) => { eprintln!("INFO {}", format!($($t)*)) } }
#[macro_export]
macro_rules! warning { ($($t:tt)*) => { eprintln!("WARNING {}", format!($($t)*)) } }
#[macro_export]
macro_rules! error { ($($t:tt)*) => { eprintln!("ERROR {}", format!($($t)*)) } }

/// --verbose 일 때만
#[macro_export]
macro_rules! debug { ($($t:tt)*) => { if $crate::verbose() { eprintln!("DEBUG {}", format!($($t)*)) } } }

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

const ARGS_FILE: &str = "--args-file";

/// `--args-file 파일` 을 그 파일의 줄(한 줄에 인자 하나)로 바꾼다 (Windows 명령줄 길이 한도 때문, GUI 가 쓴다).
fn expand_args_file(argv: Vec<String>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut it = argv.into_iter();
    while let Some(token) = it.next() {
        if token != ARGS_FILE {
            out.push(token);
            continue;
        }
        let path = it.next().ok_or(format!("오류: {ARGS_FILE} 뒤에 파일 경로가 필요합니다."))?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("오류: 인자 파일을 읽지 못했습니다: {path}: {e}"))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        out.extend(text.lines().map(str::to_string));
    }
    Ok(out)
}

/// 로그를 남에게 보내도 되도록 비밀번호를 가린 명령줄.
fn command_line(argv: &[String]) -> String {
    let mut shown = Vec::new();
    let mut hide = false;
    for token in argv {
        let name = token.split('=').next().unwrap_or("");
        let has_eq = token.contains('=');
        let mut token = token.clone();
        if hide {
            token = "****".into();
            hide = false;
        } else if name.len() >= 4 && "--password".starts_with(name) {
            if has_eq {
                token = format!("{name}=****");
            } else {
                hide = true;
            }
        } else if token.starts_with("-p") {
            if token.len() > 2 {
                token = "-p****".into();
            } else {
                hide = true;
            }
        }
        shown.push(mask_url_user(&token));
    }
    shown.join(" ")
}

/// `://계정@` → `://****@`
fn mask_url_user(token: &str) -> String {
    let mut out = String::new();
    let mut rest = token;
    while let Some(i) = rest.find("://") {
        out += &rest[..i + 3];
        rest = &rest[i + 3..];
        let end = rest.find(|c: char| c == '/' || c == '@' || c.is_whitespace()).unwrap_or(rest.len());
        if end > 0 && rest[end..].starts_with('@') {
            out += "****";
            rest = &rest[end..];
        }
    }
    out + rest
}

fn print_environment(argv: &[String]) {
    eprintln!("\n---- 실행 환경 (문제를 알릴 때는 여기까지 함께 복사해 주세요) ----");
    for line in envinfo::lines() {
        eprintln!("  {line}");
    }
    let mut argv = argv.to_vec();
    if argv.len() > 60 {
        let more = argv.len() - 40;
        argv.truncate(40);
        argv.push(format!("... (인자 {more}개 더)"));
    }
    eprintln!("  명령: sneakernet {}", command_line(&argv));
}

const USAGE: &str = "usage: sneakernet [-h] [--version] [-v] {collect,upload,verify} ...";

/// 명령줄로 쓸 때 (인자가 있을 때)
pub fn cli_main() -> ExitCode {
    let argv = match expand_args_file(std::env::args().skip(1).collect()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    ExitCode::from(run(&argv) as u8)
}

fn run(argv: &[String]) -> i32 {
    let mut i = 0;
    while i < argv.len() && argv[i].starts_with('-') {
        match argv[i].as_str() {
            "--version" => {
                println!("sneakernet {VERSION}");
                return 0;
            }
            "-v" | "--verbose" => VERBOSE.store(true, Ordering::Relaxed),
            "-h" | "--help" => {
                println!("{USAGE}\n\n  collect : 종속성, npm / PyPI / Ubuntu(apt) 패키지, Docker 이미지를 하나의 디렉토리로 수집 (인터넷 되는 PC)\n  upload  : 수집된 디렉토리를 Nexus 3 의 hosted 저장소에 업로드 (폐쇄망)\n  verify  : 업로드된 Nexus 만으로 Maven/Gradle 이 해석되는지 확인 (폐쇄망)");
                return 0;
            }
            other => {
                eprintln!("{USAGE}\nsneakernet: error: unrecognized arguments: {other}");
                return 2;
            }
        }
        i += 1;
    }
    let Some(command) = argv.get(i) else {
        eprintln!("{USAGE}\nsneakernet: error: the following arguments are required: command");
        return 2;
    };
    let rest = &argv[i + 1..];
    let (options, required) = match command.as_str() {
        "collect" => (collect::OPTIONS, "--out OUT"),
        "upload" => (upload::OPTIONS, "--dir DIR --url URL"),
        "verify" => (verify::OPTIONS, "--url URL --repo REPO --samples PATH [PATH ...]"),
        _ => {
            eprintln!("{USAGE}\nsneakernet: error: argument command: invalid choice: '{command}' (choose from collect, upload, verify)");
            return 2;
        }
    };
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        print!("{}", cli::help(&format!("sneakernet {command}"), options));
        return 0;
    }
    let result = cli::parse(options, rest).and_then(|p| match command.as_str() {
        "collect" => collect::Args::from(p).map(|a| start(|| collect::run(&a))),
        "upload" => upload::Args::from(p).map(|a| start(|| upload::run(&a))),
        _ => verify::Args::from(p).map(|a| start(|| verify::run(&a))),
    });
    let rc = match result {
        Ok(rc) => rc,
        Err(cli::UsageError(msg)) => {
            eprintln!("usage: sneakernet {command} [-h] {required} ...\nsneakernet {command}: error: {msg}");
            return 2;
        }
    };
    if rc != 0 {
        print_environment(argv);
    }
    rc
}

fn start(command: impl FnOnce() -> Result<i32, Error>) -> i32 {
    envinfo::basic();
    command().unwrap_or_else(|e| {
        eprintln!("오류: {}", e.message);
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn passwords_are_hidden() {
        assert_eq!(command_line(&s(&["upload", "--password", "pw", "-u", "a"])), "upload --password **** -u a");
        assert_eq!(command_line(&s(&["--pass=pw", "-ppw", "-p", "x"])), "--pass=**** -p**** -p ****");
        assert_eq!(command_line(&s(&["--url", "http://me:pw@nexus/x"])), "--url http://****@nexus/x");
        assert_eq!(command_line(&s(&["--url", "http://nexus/a@b"])), "--url http://nexus/a@b");
    }
}
