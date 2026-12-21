//! 버전은 Python 판과 같은 곳(snk/__init__.py 의 __version__)에서 읽고, 커밋은 빌드할 때 git 에게 묻는다
//! (zip 에는 .git 이 없어 실행할 때는 알 수 없다).
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../snk/__init__.py");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    println!("cargo:rerun-if-changed=../.git/index");
    let init = std::fs::read_to_string("../snk/__init__.py").unwrap_or_default();
    let version = init
        .lines()
        .find_map(|l| l.strip_prefix("__version__ = "))
        .map(|v| v.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| "0.0.0".into());
    println!("cargo:rustc-env=SNEAKERNET_VERSION={version}");

    let git = |args: &[&str]| {
        Command::new("git")
            .args(["-C", ".."])
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let build = match git(&["log", "-1", "--format=%h (%cs)"]) {
        Some(head) if !head.is_empty() => {
            let changed = git(&["status", "--porcelain", "--untracked-files=no"]).unwrap_or_default();
            if changed.is_empty() { head } else { format!("{head} + 커밋하지 않은 수정") }
        }
        _ => "알 수 없음".into(),
    };
    println!("cargo:rustc-env=SNEAKERNET_BUILD={build}");

    // 화면을 지금 Windows 의 모양(Common Controls 6)으로, 확대 배율(DPI)에 맞게 보이게 하는 manifest
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let manifest = embed_manifest::new_manifest("Sneakernet").dpi_awareness(embed_manifest::manifest::DpiAwareness::System);
        embed_manifest::embed_manifest(manifest).expect("manifest");
    }
}
