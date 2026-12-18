//! 로그만 받아도 원인을 좁힐 수 있게 실행 환경을 남긴다 (Python 판 snk/envinfo.py).
//! 실행할 때 로그 앞부분에 찍고, 실패하면 끝에 한 번 더 모아 찍는다.

use std::sync::Mutex;

use crate::http::HttpClient;
use crate::{BUILD, VERSION, info};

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
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd")
        .args(["/c", "ver"])
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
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
