//! 어느 주소에 어느 HTTP 프록시를 쓸지 정한다. 규칙은 Python urllib 과 같다:
//! 환경 변수(http_proxy, https_proxy, no_proxy)가 있으면 그것을, 없으면 Windows 의 프록시 설정을 쓴다.

use crate::common::glob_match;

#[derive(Default, Debug)]
pub struct Proxies {
    http: Option<String>,
    https: Option<String>,
    bypass: Vec<String>,
    windows: bool, // bypass 가 Windows 설정의 형식(`*.corp`, `<local>`)인가
}

fn with_scheme(server: &str) -> String {
    if server.contains("://") { server.into() } else { format!("http://{server}") }
}

fn variable(name: &str) -> Option<String> {
    [name.to_string(), name.to_uppercase()].iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty())
}

impl Proxies {
    pub fn from_system() -> Proxies {
        let env = Proxies {
            http: variable("http_proxy").map(|p| with_scheme(p.trim())),
            https: variable("https_proxy").map(|p| with_scheme(p.trim())),
            bypass: variable("no_proxy").unwrap_or_default().split(',').map(|n| n.trim().to_lowercase()).collect(),
            windows: false,
        };
        if env.http.is_some() || env.https.is_some() { env } else { windows_settings() }
    }

    /// Windows 의 ProxyServer ("host:port" 또는 "http=host:port;https=host:port") 와 ProxyOverride
    fn from_windows(server: &str, bypass: &str) -> Proxies {
        let of = |scheme: &str| {
            let entries: Vec<&str> = server.split(';').map(str::trim).filter(|e| !e.is_empty()).collect();
            let named = entries.iter().find_map(|e| e.strip_prefix(scheme)?.strip_prefix('='));
            named.or(entries.iter().copied().find(|e| !e.contains('='))).map(with_scheme)
        };
        let bypass = bypass.split(';').map(|n| n.trim().to_lowercase()).collect();
        Proxies { http: of("http"), https: of("https"), bypass, windows: true }
    }

    pub fn urls(&self) -> Vec<String> {
        crate::common::unique(self.http.iter().chain(&self.https).cloned())
    }

    pub fn for_url(&self, url: &str) -> Option<&str> {
        let proxy = if url.starts_with("https:") { &self.https } else { &self.http }.as_deref()?;
        let host = url.split_once("://").map(|(_, r)| r).unwrap_or(url).split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit('@').next().unwrap_or(host).to_lowercase();
        (!self.bypassed(&host)).then_some(proxy)
    }

    fn bypassed(&self, host: &str) -> bool {
        let name = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).map(|(h, _)| h).unwrap_or(host);
        self.bypass.iter().filter(|b| !b.is_empty()).any(|b| {
            if self.windows {
                return (b == "<local>" && !name.contains('.')) || glob_match(b, name) || glob_match(b, host);
            }
            let b = b.trim_start_matches('.');
            b == "*" || [name, host].iter().any(|h| *h == b || h.strip_suffix(b).is_some_and(|rest| rest.ends_with('.')))
        })
    }
}

#[cfg(windows)]
fn windows_settings() -> Proxies {
    use windows_sys::Win32::System::Registry::*;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let read = |name: &str, kind: u32, data: &mut [u16]| -> bool {
        let mut size = std::mem::size_of_val(data) as u32;
        let (name, data) = (wide(name), data.as_mut_ptr().cast());
        // SAFETY: 문자열은 0 으로 끝나고, size 는 data 의 바이트 크기다
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, std::ptr::null_mut(), data, &mut size) == 0 }
    };
    let text = |name: &str| {
        let mut data = vec![0u16; 8192];
        let found = read(name, RRF_RT_REG_SZ, &mut data);
        let end = data.iter().position(|&c| c == 0).unwrap_or(0);
        if found { String::from_utf16_lossy(&data[..end]) } else { String::new() }
    };
    let mut enabled = [0u16; 2];
    if !read("ProxyEnable", RRF_RT_REG_DWORD, &mut enabled) || enabled == [0, 0] {
        return Proxies::default();
    }
    Proxies::from_windows(&text("ProxyServer"), &text("ProxyOverride"))
}

#[cfg(not(windows))]
fn windows_settings() -> Proxies {
    Proxies::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_rules() {
        let bypass = ["localhost", ".corp.com", "10.0.0.1:81"].map(String::from).to_vec();
        let p = Proxies { http: Some("http://p:1".into()), https: None, bypass, windows: false };
        assert_eq!(p.for_url("http://example.com/x"), Some("http://p:1"));
        assert_eq!(p.for_url("https://example.com/x"), None);
        for direct in ["http://localhost:8081/x", "http://nexus.corp.com", "http://10.0.0.1:81/"] {
            assert_eq!(p.for_url(direct), None, "{direct}");
        }
        assert!(p.for_url("http://notcorp.com/").is_some());
        let all = Proxies { bypass: vec!["*".into()], ..p };
        assert_eq!(all.for_url("http://example.com/x"), None);
    }

    #[test]
    fn windows_rules() {
        let p = Proxies::from_windows("proxy:8080", "*.corp;10.*;<local>");
        assert_eq!(p.for_url("https://example.com/x"), Some("http://proxy:8080"));
        for direct in ["http://nexus:8081/", "http://a.corp/", "http://10.1.2.3/"] {
            assert_eq!(p.for_url(direct), None, "{direct}");
        }
        let p = Proxies::from_windows("http=h:1;https=s:2;ftp=f:3", "");
        assert_eq!((p.for_url("http://a.b"), p.for_url("https://a.b")), (Some("http://h:1"), Some("http://s:2")));
    }
}
