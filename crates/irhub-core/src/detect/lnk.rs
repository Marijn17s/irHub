//! Extract target path from a Windows shortcut (.lnk)

const HEADER_SIZE: u32 = 0x4C;

const HAS_ID_LIST: u32 = 0x1;
const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_RELATIVE_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;
const FORCE_NO_LINK_INFO: u32 = 0x100;

const VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 0x1;
const ENVIRONMENT_BLOCK: u32 = 0xA000_0001;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn ansi_at(b: &[u8], at: usize) -> Option<String> {
    let rest = b.get(at..)?;
    let bytes = &rest[..rest.iter().position(|&c| c == 0)?];
    Some(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes.iter().map(|&c| char::from(c)).collect(),
    })
}

fn wide_at(b: &[u8], at: usize, max: usize) -> Option<String> {
    let mut units = Vec::new();
    for i in 0..max {
        match u16_at(b, at + i * 2)? {
            0 => return Some(String::from_utf16_lossy(&units)),
            u => units.push(u),
        }
    }
    Some(String::from_utf16_lossy(&units))
}

/// The path a shortcut points to
pub fn target(b: &[u8]) -> Option<String> {
    if u32_at(b, 0)? != HEADER_SIZE {
        return None;
    }
    let flags = u32_at(b, 0x14)?;
    let mut pos = HEADER_SIZE as usize;
    if flags & HAS_ID_LIST != 0 {
        pos += 2 + usize::from(u16_at(b, pos)?);
    }
    if flags & HAS_LINK_INFO != 0 && flags & FORCE_NO_LINK_INFO == 0 {
        let size = u32_at(b, pos)? as usize;
        if let Some(path) = link_info_path(b.get(pos..pos + size)?) {
            return Some(path);
        }
        pos += size;
    }
    for flag in [
        HAS_NAME,
        HAS_RELATIVE_PATH,
        HAS_WORKING_DIR,
        HAS_ARGUMENTS,
        HAS_ICON_LOCATION,
    ] {
        if flags & flag != 0 {
            let chars = usize::from(u16_at(b, pos)?);
            pos += 2 + if flags & IS_UNICODE != 0 { chars * 2 } else { chars };
        }
    }
    loop {
        let size = u32_at(b, pos)? as usize;
        if size < 8 {
            return None;
        }
        if u32_at(b, pos + 4)? == ENVIRONMENT_BLOCK {
            let wide = wide_at(b, pos + 8 + 260, 260).filter(|s| !s.is_empty());
            return wide.or_else(|| ansi_at(b, pos + 8)).filter(|s| !s.is_empty());
        }
        pos += size;
    }
}

fn link_info_path(info: &[u8]) -> Option<String> {
    let header_size = u32_at(info, 4)?;
    if u32_at(info, 8)? & VOLUME_ID_AND_LOCAL_BASE_PATH == 0 {
        return None;
    }
    let (base, suffix) = if header_size >= 0x24 {
        let base = wide_at(info, u32_at(info, 28)? as usize, 32_768)?;
        let suffix = wide_at(info, u32_at(info, 32)? as usize, 32_768).unwrap_or_default();
        (base, suffix)
    } else {
        let base = ansi_at(info, u32_at(info, 16)? as usize)?;
        let suffix = ansi_at(info, u32_at(info, 24)? as usize).unwrap_or_default();
        (base, suffix)
    };
    if base.is_empty() {
        return None;
    }
    Some(base + &suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u32) -> Vec<u8> {
        let mut b = vec![0u8; HEADER_SIZE as usize];
        b[..4].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        b[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        b
    }

    fn ansi_link(path: &str) -> Vec<u8> {
        let mut b = header(HAS_ID_LIST | HAS_LINK_INFO | HAS_ARGUMENTS | IS_UNICODE);
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 4]); // item list, not parsed
        let base_offset = 0x1C + 0x10; // after the header and a 16 byte volume id
        let mut info = Vec::new();
        let path = path.as_bytes();
        let size = base_offset + path.len() + 1 + 1;
        for v in [size, 0x1C, 1, 0x1C, base_offset, 0, size - 1] {
            info.extend_from_slice(&(v as u32).to_le_bytes());
        }
        info.extend_from_slice(&[0u8; 0x10]);
        info.extend_from_slice(path);
        info.extend_from_slice(&[0, 0]); // terminator and the empty suffix
        b.extend_from_slice(&info);
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&[b'-', 0, b'x', 0]);
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    #[test]
    fn reads_the_ansi_link_info_path() {
        let link = ansi_link(r"C:\Program Files (x86)\SimHub\SimHubWPF.exe");
        assert_eq!(
            target(&link).as_deref(),
            Some(r"C:\Program Files (x86)\SimHub\SimHubWPF.exe")
        );
    }

    #[test]
    fn reads_the_unicode_link_info_path() {
        let mut b = header(HAS_LINK_INFO);
        let base: Vec<u8> = "C:\\Böx\\"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let suffix: Vec<u8> = "app.exe"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let header_size = 0x24usize;
        let size = header_size + base.len() + suffix.len();
        let fields = [
            size,
            header_size,
            1,
            0,
            0,
            0,
            0,
            header_size,
            header_size + base.len(),
        ];
        for v in fields {
            b.extend_from_slice(&(v as u32).to_le_bytes());
        }
        b.extend_from_slice(&base);
        b.extend_from_slice(&suffix);
        assert_eq!(target(&b).as_deref(), Some("C:\\Böx\\app.exe"));
    }

    #[test]
    fn falls_back_to_the_environment_target() {
        let mut b = header(HAS_NAME | IS_UNICODE);
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&[b'n', 0]);
        b.extend_from_slice(&0x314u32.to_le_bytes());
        b.extend_from_slice(&ENVIRONMENT_BLOCK.to_le_bytes());
        let mut ansi = [0u8; 260];
        let path = r"%LOCALAPPDATA%\Kapps\Kapps.exe";
        ansi[..path.len()].copy_from_slice(path.as_bytes());
        b.extend_from_slice(&ansi);
        let mut wide = [0u8; 520];
        for (i, u) in path.encode_utf16().enumerate() {
            wide[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        b.extend_from_slice(&wide);
        b.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(target(&b).as_deref(), Some(path));
    }

    #[test]
    fn rejects_garbage_and_truncated_files() {
        assert_eq!(target(b""), None);
        assert_eq!(target(b"not a shortcut at all, just some text"), None);
        let link = ansi_link(r"C:\a.exe");
        for len in 0..link.len() - 6 {
            let _ = target(&link[..len]); // must not panic
        }
        assert_eq!(target(&header(0)), None);
    }
}
