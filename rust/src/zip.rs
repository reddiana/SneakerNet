//! zip 읽기(받은 도구 풀기)와 쓰기(반입 zip). 저장(0)과 deflate(8), zip64 만 다룬다.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

struct Entry {
    name: String,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64, // 로컬 헤더 위치
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

const BAD: &str = "zip 파일이 아니거나 깨졌습니다";

fn directory(f: &mut (impl Read + Seek)) -> Result<Vec<Entry>, String> {
    let err = |e: std::io::Error| e.to_string();
    let total = f.seek(SeekFrom::End(0)).map_err(err)?;
    let tail_len = total.min(65557 + 20);
    f.seek(SeekFrom::Start(total - tail_len)).map_err(err)?;
    let mut tail = vec![0; tail_len as usize];
    f.read_exact(&mut tail).map_err(err)?;
    let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..].starts_with(b"PK\x05\x06")).ok_or(BAD)?;
    let (mut size, mut start) = (u32_at(&tail, end + 12) as u64, u32_at(&tail, end + 16) as u64);
    if end >= 20 && tail[end - 20..].starts_with(b"PK\x06\x07") {
        f.seek(SeekFrom::Start(u64_at(&tail, end - 12))).map_err(err)?;
        let mut z = [0; 56];
        f.read_exact(&mut z).map_err(err)?;
        (size, start) = (u64_at(&z, 40), u64_at(&z, 48));
    }
    if start.checked_add(size).is_none_or(|e| e > total) {
        return Err(BAD.into());
    }
    f.seek(SeekFrom::Start(start)).map_err(err)?;
    let mut dir = vec![0; size as usize];
    f.read_exact(&mut dir).map_err(err)?;
    let mut out = Vec::new();
    let mut i = 0;
    while i + 46 <= dir.len() && dir[i..].starts_with(b"PK\x01\x02") {
        let h = &dir[i..];
        let (n, x, c) = (u16_at(h, 28) as usize, u16_at(h, 30) as usize, u16_at(h, 32) as usize);
        if h.len() < 46 + n + x + c {
            return Err(BAD.into());
        }
        let mut e = Entry {
            name: String::from_utf8_lossy(&h[46..46 + n]).replace('\\', "/"),
            method: u16_at(h, 10),
            crc: u32_at(h, 16),
            packed: u32_at(h, 20) as u64,
            size: u32_at(h, 24) as u64,
            offset: u32_at(h, 42) as u64,
        };
        let mut extra = &h[46 + n..46 + n + x];
        while extra.len() >= 4 {
            let len = (u16_at(extra, 2) as usize).min(extra.len() - 4);
            if u16_at(extra, 0) == 1 {
                let mut values = extra[4..4 + len].chunks_exact(8).map(|c| u64_at(c, 0));
                for field in [&mut e.size, &mut e.packed, &mut e.offset] {
                    if *field == u32::MAX as u64 {
                        *field = values.next().ok_or(BAD)?;
                    }
                }
            }
            extra = &extra[4 + len..];
        }
        out.push(e);
        i += 46 + n + x + c;
    }
    Ok(out)
}

/// 모두 dest 아래에 푼다. dest 밖을 가리키는 이름이 있으면 오류.
pub fn extract(archive: &Path, dest: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| e.to_string();
    let mut f = BufReader::new(File::open(archive).map_err(err)?);
    for e in directory(&mut f)? {
        let parts: Vec<&str> = e.name.split('/').filter(|p| !p.is_empty()).collect();
        if e.name.starts_with('/') || parts.iter().any(|p| *p == ".." || p.contains(':')) {
            return Err(format!("zip 안의 이름이 이상합니다: {}", e.name));
        }
        let target = parts.iter().fold(PathBuf::from(dest), |p, part| p.join(part));
        if e.name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(err)?;
            continue;
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        f.seek(SeekFrom::Start(e.offset)).map_err(err)?;
        let mut h = [0; 30];
        f.read_exact(&mut h).map_err(err)?;
        if !h.starts_with(b"PK\x03\x04") {
            return Err(BAD.into());
        }
        f.seek_relative(u16_at(&h, 26) as i64 + u16_at(&h, 28) as i64).map_err(err)?;
        let packed = (&mut f).take(e.packed);
        let mut reader: Box<dyn Read> = match e.method {
            0 => Box::new(packed),
            8 => Box::new(flate2::read::DeflateDecoder::new(packed)),
            m => return Err(format!("지원하지 않는 압축 방식({m})입니다: {}", e.name)),
        };
        let mut out = flate2::CrcWriter::new(BufWriter::new(File::create(&target).map_err(err)?));
        let size = std::io::copy(&mut reader, &mut out).map_err(err)?;
        out.flush().map_err(err)?;
        if size != e.size || out.crc().sum() != e.crc {
            return Err(format!("압축이 깨졌습니다: {}", e.name));
        }
    }
    Ok(())
}

/// 반입 zip 쓰기. 다 쓴 뒤 finish 를 불러야 한다.
pub struct Writer {
    out: BufWriter<File>,
    pos: u64,
    entries: Vec<Entry>,
    time: (u16, u16), // DOS 시각, 날짜
}

/// (연, 월, 일, 시, 분, 초) → DOS 시각과 날짜
pub fn dos_time(t: (u16, u16, u16, u16, u16, u16)) -> (u16, u16) {
    (t.3 << 11 | t.4 << 5 | t.5 / 2, t.0.saturating_sub(1980) << 9 | t.1 << 5 | t.2)
}

const UTF8: u16 = 0x800;

impl Writer {
    pub fn create(path: &Path, time: (u16, u16)) -> std::io::Result<Writer> {
        Ok(Writer { out: BufWriter::with_capacity(1 << 20, File::create(path)?), pos: 0, entries: Vec::new(), time })
    }

    fn local_header(&self, e: &Entry) -> Vec<u8> {
        // 크기는 늘 zip64 extra 에 적는다 (쓰기 전에는 4 GiB 를 넘을지 모른다)
        let mut h = b"PK\x03\x04".to_vec();
        for v in [45, UTF8, e.method, self.time.0, self.time.1] {
            h.extend(v.to_le_bytes());
        }
        for v in [e.crc, u32::MAX, u32::MAX] {
            h.extend(v.to_le_bytes());
        }
        h.extend((e.name.len() as u16).to_le_bytes());
        h.extend(20u16.to_le_bytes());
        h.extend(e.name.as_bytes());
        h.extend([1, 0, 16, 0]);
        h.extend(e.size.to_le_bytes());
        h.extend(e.packed.to_le_bytes());
        h
    }

    /// data 의 내용을 name 으로 넣는다. compress 가 아니면 압축하지 않고 저장한다.
    pub fn add(&mut self, name: &str, data: &mut dyn Read, compress: bool) -> std::io::Result<()> {
        let method = if compress { 8 } else { 0 };
        let mut e = Entry { name: name.into(), method, crc: 0, packed: 0, size: 0, offset: self.pos };
        self.out.write_all(&self.local_header(&e))?;
        let body = self.pos + self.local_header(&e).len() as u64;
        let mut input = flate2::CrcReader::new(data);
        if compress {
            let mut z = flate2::write::DeflateEncoder::new(&mut self.out, flate2::Compression::default());
            e.size = std::io::copy(&mut input, &mut z)?;
            z.try_finish()?;
            e.packed = z.total_out();
        } else {
            e.size = std::io::copy(&mut input, &mut self.out)?;
            e.packed = e.size;
        }
        e.crc = input.crc().sum();
        self.pos = body + e.packed;
        // 크기와 CRC 를 안 뒤 앞의 헤더를 고쳐 쓴다
        self.out.seek(SeekFrom::Start(e.offset))?;
        self.out.write_all(&self.local_header(&e))?;
        self.out.seek(SeekFrom::Start(self.pos))?;
        self.entries.push(e);
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<()> {
        let start = self.pos;
        let mut dir = Vec::new();
        for e in &self.entries {
            dir.extend(b"PK\x01\x02");
            for v in [45, 45, UTF8, e.method, self.time.0, self.time.1] {
                dir.extend(v.to_le_bytes());
            }
            for v in [e.crc, u32::MAX, u32::MAX] {
                dir.extend(v.to_le_bytes());
            }
            dir.extend((e.name.len() as u16).to_le_bytes());
            dir.extend(28u16.to_le_bytes());
            dir.extend([0; 10]); // 주석 길이, 디스크 번호, 속성
            dir.extend(u32::MAX.to_le_bytes());
            dir.extend(e.name.as_bytes());
            dir.extend([1, 0, 24, 0]);
            for v in [e.size, e.packed, e.offset] {
                dir.extend(v.to_le_bytes());
            }
        }
        let (count, size) = (self.entries.len() as u64, dir.len() as u64);
        dir.extend(b"PK\x06\x06");
        dir.extend(44u64.to_le_bytes());
        dir.extend([45, 0, 45, 0]);
        dir.extend([0; 8]);
        for v in [count, count, size, start] {
            dir.extend(v.to_le_bytes());
        }
        dir.extend(b"PK\x06\x07");
        dir.extend([0; 4]);
        dir.extend((start + size).to_le_bytes());
        dir.extend(1u32.to_le_bytes());
        dir.extend(b"PK\x05\x06");
        dir.extend([0; 4]);
        dir.extend([0xff; 12]); // 개수 둘, 크기, 위치: zip64 쪽을 본다
        dir.extend([0; 2]);
        self.out.write_all(&dir)?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::TempDir;

    #[test]
    fn written_zip_can_be_read() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let path = tmp.0.join("t.zip");
        let mut z = Writer::create(&path, dos_time((2026, 12, 21, 1, 2, 3))).unwrap();
        let big = "가나다 abc ".repeat(5000);
        z.add("폴더/글.txt", &mut big.as_bytes(), true).unwrap();
        z.add("a.jar", &mut &b"jar"[..], false).unwrap();
        z.finish().unwrap();
        assert!(path.metadata().unwrap().len() < 5000);
        let out = tmp.0.join("x");
        extract(&path, &out).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("폴더").join("글.txt")).unwrap(), big);
        assert_eq!(std::fs::read(out.join("a.jar")).unwrap(), b"jar");
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(extract(&path, &out).is_err());
    }

    #[test]
    fn names_outside_the_folder_are_refused() {
        let tmp = TempDir::new(&std::env::temp_dir(), "snk-test-").unwrap();
        let path = tmp.0.join("t.zip");
        let mut z = Writer::create(&path, (0, 0)).unwrap();
        z.add("../evil.txt", &mut &b"x"[..], false).unwrap();
        z.finish().unwrap();
        assert!(extract(&path, &tmp.0.join("x")).is_err());
        assert!(!tmp.0.join("evil.txt").exists());
    }
}
