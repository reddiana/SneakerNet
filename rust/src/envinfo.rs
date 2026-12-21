//! 로그만 받아도 원인을 좁힐 수 있게 실행 환경을 남긴다 (Python 판 snk/envinfo.py).
//! 실행할 때 로그 앞부분에 찍고, 실패하면 끝에 한 번 더 모아 찍는다.

use std::path::Path;
use std::sync::Mutex;

use crate::http::HttpClient;
use crate::{BUILD, VERSION, info, proc};

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn note(text: String) {
    let mut lines = LINES.lock().unwrap();
    if !lines.contains(&text) {
        info!("{text}");
        lines.push(text);
    }
}

pub fn lines() -> Vec<String> {
    LINES.lock().unwrap().clone()
}

#[cfg(windows)]
fn os_version() -> String {
    proc::command("cmd")
        .args(["/c", "ver"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "Windows".into())
}

#[cfg(not(windows))]
fn os_version() -> String {
    std::env::consts::OS.to_string()
}

pub fn basic() {
    note(format!("sneakernet {VERSION}, 커밋 {BUILD}, Rust 판"));
    note(format!("OS: {} ({})", os_version(), std::env::consts::ARCH));
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    note(format!("실행 파일: {exe}"));
}

/// 터미널 색 코드를 뺀다 (Windows 의 Maven 은 섞어 찍을 수 있다).
fn strip_colors(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("\x1b[") {
        out += &rest[..i];
        let after = rest[i + 2..].trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        rest = after.strip_prefix('m').unwrap_or(after);
    }
    out + rest
}

/// mvn / gradle / npm / node / java / python 의 버전. 실행하지 못하면 그 이유가 단서이므로 그대로 남긴다.
/// how 는 어떻게 고른 것인지 (예: "PATH 에 있는 것").
pub fn tool(name: &str, path: &Path, how: &str) {
    let digit = |l: &str| l.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit());
    let starts = |l: &str, w: &[&str]| w.iter().any(|w| l.starts_with(w));
    let wanted = |l: &str| match name {
        "mvn" => starts(l, &["Apache Maven ", "Java version:"]),
        "gradle" => starts(l, &["Gradle ", "JVM:", "Launcher JVM:", "Daemon JVM:"]),
        "npm" | "node" => digit(l),
        _ => true,
    };
    let arg = if matches!(name, "mvn" | "java") { "-version" } else { "--version" };
    let shown = if how.is_empty() { path.display().to_string() } else { format!("{}, {how}", path.display()) };
    let out = match proc::command(path).arg(arg).output() {
        Ok(o) => o,
        Err(e) => return note(format!("{name}: 버전을 확인하지 못했습니다: {e} ({shown})")),
    };
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let text = strip_colors(&text);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // java 는 첫 두 줄(버전, 배포판), 나머지는 맞는 줄 모두
    let limit = if name == "java" { 2 } else { 4 };
    let found: Vec<&str> = lines.iter().copied().filter(|l| wanted(l)).take(limit).collect();
    if out.status.success() && !found.is_empty() {
        note(format!("{name}: {} ({shown})", found.join(" | ")));
    } else {
        let tail = lines[lines.len().saturating_sub(5)..].join(" | ");
        note(format!("{name}: 버전을 확인하지 못했습니다 (종료 코드 {}): {tail} ({shown})", proc::exit_code(&out.status)));
    }
}

/// npm 이 쓸 node: npm 과 같은 폴더의 것, 없으면 PATH 의 것.
pub fn node_for(npm: &Path) {
    let beside = npm.with_file_name(if cfg!(windows) { "node.exe" } else { "node" });
    match Some(beside).filter(|p| p.is_file()).or_else(|| proc::which("node")) {
        Some(node) => tool("node", &node, ""),
        None => note(format!("node: 찾지 못했습니다 (npm: {})", npm.display())),
    }
}

/// Nexus 는 Server 응답 헤더에 버전을 담는다 (앞에 프록시가 있으면 프록시 이름이 나온다).
pub fn nexus(client: &HttpClient, url: &str) {
    match client.get(&format!("{}/service/rest/v1/status", url.trim_end_matches('/'))) {
        Ok(r) => {
            let server = if r.server.is_empty() { "(Server 헤더 없음)".to_string() } else { r.server };
            note(format!("Nexus: 상태 확인 HTTP {}, 서버 {server} ({url})", r.status));
        }
        Err(e) => note(format!("Nexus: 상태를 확인하지 못했습니다: {}", e.message)),
    }
}
