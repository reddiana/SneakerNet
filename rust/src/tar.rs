//! tar 목록 읽기. 파일 내용은 읽지 않고 위치만 적는다 (Docker 이미지 tar 는 몇 GB 일 수 있다).
//! ustar 의 prefix, GNU 긴 이름('L'), pax 의 path 를 읽는다.

use std::io::{Read, Seek, SeekFrom};

pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

fn field(h: &[u8], a: usize, b: usize) -> String {
    let f = &h[a..b];
    let end = f.iter().position(|&c| c == 0).unwrap_or(f.len());
    String::from_utf8_lossy(&f[..end]).to_string()
}

/// 일반 파일의 (이름, 위치, 크기).
pub fn index<R: Read + Seek>(r: &mut R) -> Result<Vec<Entry>, String> {
    let total = r.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let mut pos = 0u64;
    let mut out = Vec::new();
    let mut long_name: Option<String> = None;
    let mut h = [0u8; 512];
    while pos + 512 <= total {
        r.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        r.read_exact(&mut h).map_err(|e| e.to_string())?;
        if h.iter().all(|&b| b == 0) {
            break;
        }
        if !checksum_ok(&h) {
            return Err(if pos == 0 { "file could not be opened successfully (not a tar file)".into() } else { "invalid header".into() });
        }
        let size = if h[124] & 0x80 != 0 {
            h[125..136].iter().fold(0u64, |n, &b| n << 8 | b as u64)
        } else {
            let s = field(&h, 124, 136);
            let s = s.trim_matches(|c: char| c == ' ' || c == '\0');
            if s.is_empty() { 0 } else { u64::from_str_radix(s, 8).map_err(|_| "invalid header".to_string())? }
        };
        let start = pos + 512;
        if start + size > total {
            return Err("unexpected end of data".into());
        }
        let mut name = field(&h, 0, 100);
        if &h[257..262] == b"ustar" {
            let prefix = field(&h, 345, 500);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        let read_body = |r: &mut R| -> Result<String, String> {
            let mut b = vec![0u8; size as usize];
            r.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&b).to_string())
        };
        match h[156] {
            b'L' => long_name = Some(read_body(r)?.trim_end_matches('\0').to_string()),
            b'x' => {
                for rec in read_body(r)?.split('\n') {
                    if let Some(p) = rec.split_once(' ').and_then(|(_, kv)| kv.strip_prefix("path=")) {
                        long_name = Some(p.to_string());
                    }
                }
            }
            b'0' | 0 | b'7' => {
                let name = long_name.take().unwrap_or(name).trim_end_matches('/').to_string();
                out.push(Entry { name, offset: start, size });
            }
            _ => long_name = None,
        }
        pos = start + size.div_ceil(512) * 512;
    }
    if pos == 0 && total > 0 {
        return Err("file could not be opened successfully (not a tar file)".into());
    }
    Ok(out)
}

fn checksum_ok(h: &[u8; 512]) -> bool {
    let stored = field(h, 148, 156);
    let stored = stored.trim_matches(|c: char| c == ' ' || c == '\0');
    let Ok(stored) = u32::from_str_radix(stored, 8) else { return false };
    let sum: u32 = h.iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u32 }).sum();
    sum == stored
}
